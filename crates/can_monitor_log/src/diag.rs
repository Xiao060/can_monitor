use std::collections::HashMap;

use crate::blf::{ColumnarFrames, DiagRow, F_EXT, F_FD, F_RX, TpKind, TpRow, UdsType};
use crate::cdd::CddDb;

/// Cap reassembled ISO-TP payloads at 16 MiB to avoid corrupt 32-bit FF_DL memory bombs.
const MAX_TP_PAYLOAD: usize = 16 * 1024 * 1024;

struct Stream {
    chunks: Vec<Vec<u8>>,
    received: usize,
    target: usize,
    active: bool,
    expected_sn: u8,
}

impl Default for Stream {
    fn default() -> Self {
        Self {
            chunks: Vec::new(),
            received: 0,
            target: 0,
            active: false,
            expected_sn: 1,
        }
    }
}

struct FrameInfo {
    kind: TpKind,
    pci_len: u8,
    payload_len: u8,
    completed: Option<Vec<u8>>,
}

fn process(stream: &mut Stream, data: &[u8], is_fd: bool) -> FrameInfo {
    let none = FrameInfo {
        kind: TpKind::Tp,
        pci_len: 0,
        payload_len: 0,
        completed: None,
    };
    if data.is_empty() {
        return none;
    }
    match (data[0] >> 4) & 0x0F {
        0 => {
            stream.active = false;
            let mut len = (data[0] & 0x0F) as usize;
            let mut pci = 1usize;
            if len == 0 && (is_fd || data.len() > 8) && data.len() >= 2 {
                len = data[1] as usize;
                pci = 2;
            }
            let end = (pci + len).min(data.len());
            let payload = &data[pci.min(end)..end];
            FrameInfo {
                kind: TpKind::Sf,
                pci_len: pci.min(255) as u8,
                payload_len: payload.len().min(255) as u8,
                completed: if payload.is_empty() {
                    None
                } else {
                    Some(payload.to_vec())
                },
            }
        }
        1 => {
            if data.len() < 2 {
                return none;
            }
            let mut len = (((data[0] & 0x0F) as usize) << 8) | data[1] as usize;
            let mut pci = 2usize;
            if len == 0 && data.len() >= 6 {
                len = u32::from_be_bytes([data[2], data[3], data[4], data[5]]) as usize;
                pci = 6;
            }
            if len > MAX_TP_PAYLOAD {
                stream.active = false;
                stream.chunks.clear();
                stream.received = 0;
                stream.target = 0;
                return FrameInfo {
                    kind: TpKind::Ff,
                    pci_len: pci.min(255) as u8,
                    payload_len: data.len().saturating_sub(pci).min(255) as u8,
                    completed: None,
                };
            }
            let payload = &data[pci.min(data.len())..];
            stream.chunks = vec![payload.to_vec()];
            stream.received = payload.len();
            stream.target = len;
            stream.active = true;
            stream.expected_sn = 1;
            FrameInfo {
                kind: TpKind::Ff,
                pci_len: pci.min(255) as u8,
                payload_len: payload.len().min(255) as u8,
                completed: None,
            }
        }
        2 => {
            let sn = data[0] & 0x0F;
            if !stream.active {
                return FrameInfo {
                    kind: TpKind::Cf,
                    pci_len: 1,
                    payload_len: data.len().saturating_sub(1).min(255) as u8,
                    completed: None,
                };
            }
            if sn != stream.expected_sn {
                stream.active = false;
                stream.chunks.clear();
                stream.received = 0;
                stream.target = 0;
                return FrameInfo {
                    kind: TpKind::Cf,
                    pci_len: 1,
                    payload_len: data.len().saturating_sub(1).min(255) as u8,
                    completed: None,
                };
            }
            let remaining = stream.target.saturating_sub(stream.received);
            let real_len = data.len().saturating_sub(1).min(remaining);
            stream.chunks.push(data[1.min(data.len())..].to_vec());
            stream.received += data.len().saturating_sub(1);
            stream.expected_sn = (stream.expected_sn + 1) & 0x0F;
            if stream.received >= stream.target {
                let mut payload = Vec::with_capacity(stream.target);
                for chunk in &stream.chunks {
                    payload.extend_from_slice(chunk);
                }
                payload.truncate(stream.target);
                stream.active = false;
                stream.chunks.clear();
                stream.received = 0;
                stream.target = 0;
                FrameInfo {
                    kind: TpKind::Cf,
                    pci_len: 1,
                    payload_len: real_len.min(255) as u8,
                    completed: Some(payload),
                }
            } else {
                FrameInfo {
                    kind: TpKind::Cf,
                    pci_len: 1,
                    payload_len: real_len.min(255) as u8,
                    completed: None,
                }
            }
        }
        3 => {
            let fs = data[0] & 0x0F;
            let kind = match fs {
                1 => TpKind::FcWt,
                2 => TpKind::FcOvflw,
                _ => TpKind::FcCts,
            };
            FrameInfo {
                kind,
                pci_len: data.len().min(3) as u8,
                payload_len: 0,
                completed: None,
            }
        }
        _ => none,
    }
}

fn can_id_hex(id: u32) -> String {
    if id > 0x7FF {
        format!("{id:08X}")
    } else {
        format!("{id:03X}")
    }
}

fn copy_row(out: &mut ColumnarFrames, base: &ColumnarFrames, i: usize, tp: u32, diag: u32) {
    out.ts_ns.push(base.ts_ns[i]);
    out.gaps_ns.push(base.gaps_ns[i]);
    out.ids.push(base.ids[i]);
    out.channels.push(base.channels[i]);
    out.dlcs.push(base.dlcs[i]);
    out.lens.push(base.lens[i]);
    out.flags.push(base.flags[i]);
    out.data_off.push(out.data.len() as u32);
    out.data.extend_from_slice(base.data_of(i));
    out.tp_idx.push(tp);
    out.diag_idx.push(diag);
}

/// Rebuilds a `ColumnarFrames` store with ISO-TP annotations (`SF`/`FF`/`CF`/`FC.*`) and
/// synthetic reassembled UDS (`req`/`pos`/`neg`) rows inserted directly after each completing frame.
pub fn rebuild_with_cdd(base: &ColumnarFrames, cdd: &CddDb) -> Result<ColumnarFrames, String> {
    let req = cdd
        .request_can_id
        .ok_or_else(|| "CDD 未定义 Request CAN-ID，请手动指定请求/响应 CAN ID".to_string())?;
    let res = cdd
        .response_can_id
        .ok_or_else(|| "CDD 未定义 Response CAN-ID，请手动指定请求/响应 CAN ID".to_string())?;

    let n = if base.orig_len == 0 {
        base.len()
    } else {
        base.orig_len.min(base.len())
    };
    let mut out = ColumnarFrames {
        header: base.header,
        has_utc: base.has_utc,
        file_name: base.file_name.clone(),
        ..Default::default()
    };
    let cap = n + n / 64;
    out.ts_ns.reserve(cap);
    out.gaps_ns.reserve(cap);
    out.ids.reserve(cap);
    out.channels.reserve(cap);
    out.dlcs.reserve(cap);
    out.lens.reserve(cap);
    out.flags.reserve(cap);
    out.data_off.reserve(cap);
    out.data.reserve(base.data.len() + base.data.len() / 64 + 4096);
    out.tp_idx.reserve(cap);
    out.diag_idx.reserve(cap);

    let req_hex = can_id_hex(req);
    let res_hex = can_id_hex(res);
    let mut streams: HashMap<(u8, bool), Stream> = HashMap::new();
    let mut conns: HashMap<u8, u32> = HashMap::new();
    let mut conn_counter = 1u32;

    for i in 0..n {
        let id = base.ids[i];
        let is_req = id == req;
        let is_res = id == res;
        if !is_req && !is_res {
            copy_row(&mut out, base, i, u32::MAX, u32::MAX);
            continue;
        }

        let ch = base.channels[i];
        let conn = match conns.get(&ch) {
            Some(&c) => c,
            None => {
                let c = conn_counter;
                conn_counter += 1;
                conns.insert(ch, c);
                c
            }
        };
        let src = if is_res { &res_hex } else { &req_hex };
        let dst = if is_res { &req_hex } else { &res_hex };

        let data = base.data_of(i);
        let is_fd = base.flags[i] & F_FD != 0;
        let stream = streams.entry((ch, is_req)).or_default();
        let info = process(stream, data, is_fd);

        let tp_idx = out.tp_rows.len() as u32;
        out.tp_rows.push(TpRow {
            kind: info.kind,
            pci_len: info.pci_len,
            payload_len: info.payload_len,
            src: src.clone(),
            dst: dst.clone(),
            conn,
        });
        copy_row(&mut out, base, i, tp_idx, u32::MAX);

        if let Some(payload) = info.completed {
            let uds_type = if is_req {
                UdsType::Req
            } else if payload.first() == Some(&0x7F) {
                UdsType::Neg
            } else {
                UdsType::Pos
            };
            let (name, service, diag_id) = cdd.annotate(uds_type, &payload);
            let flags = base.flags[i] & (F_RX | F_EXT);
            let diag_idx = out.diag_rows.len() as u32;
            out.diag_rows.push(DiagRow {
                uds_type,
                name,
                service,
                diag_id,
                src: src.clone(),
                dst: dst.clone(),
                conn,
            });
            out.push_diag(base.ts_ns[i], id, ch, flags, &payload, diag_idx);

            conns.insert(ch, conn_counter);
            conn_counter += 1;
        }
    }

    out.orig_len = n;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blf::F_RX;

    fn store_with(frames: &[(u32, &[u8])]) -> ColumnarFrames {
        let mut s = ColumnarFrames::default();
        for (id, data) in frames {
            s.push(0, *id, 0, data.len() as u8, data.len() as u8, F_RX, data);
        }
        s.orig_len = s.len();
        s
    }

    #[test]
    fn reassembles_single_multi_frame_and_negative_response() {
        let base = store_with(&[
            (0x100, &[1, 2, 3]),
            (0x7E0, &[0x02, 0x10, 0x01, 0x55, 0x55, 0x55, 0x55, 0x55]),
            (0x7E8, &[0x10, 0x0A, 0x62, 0xF1, 0x90, 0x31, 0x32, 0x33]),
            (0x7E0, &[0x30, 0x00, 0x00]),
            (0x7E8, &[0x21, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x00]),
            (0x7E8, &[0x03, 0x7F, 0x22, 0x31, 0x00, 0x00, 0x00, 0x00]),
        ]);
        let cdd = CddDb::manual_pair(0x7E0, 0x7E8);
        let out = rebuild_with_cdd(&base, &cdd).unwrap();
        assert_eq!(out.orig_len, 6);
        assert_eq!(out.len(), 6 + 3); // 3 synthetic UDS rows (req, pos, neg)
        assert_eq!(out.tp(1).unwrap().kind, TpKind::Sf);
        assert_eq!(
            out.tp_formatted(1).as_deref(),
            Some("[02] 10 01 [55 55 55 55 55]")
        );
        assert_eq!(out.diag(2).unwrap().uds_type, UdsType::Req);
        assert_eq!(out.diag(2).unwrap().service, "DiagnosticSessionControl");

        let pos_idx = 6;
        assert_eq!(out.diag(pos_idx).unwrap().uds_type, UdsType::Pos);
        assert_eq!(
            out.data_of(pos_idx),
            &[0x62, 0xF1, 0x90, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37]
        );
        assert_eq!(out.diag(pos_idx).unwrap().diag_id, "62 F1 90");

        let neg_idx = out.len() - 1;
        assert_eq!(out.diag(neg_idx).unwrap().uds_type, UdsType::Neg);
        assert!(out.diag(neg_idx).unwrap().name.contains("requestOutOfRange"));
    }

    #[test]
    fn sequence_break_aborts_reassembly() {
        let base = store_with(&[
            (0x7E8, &[0x10, 0x0A, 0x62, 0xF1, 0x90, 0x31, 0x32, 0x33]),
            (0x7E8, &[0x22, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x00]),
        ]);
        let out = rebuild_with_cdd(&base, &CddDb::manual_pair(0x7E0, 0x7E8)).unwrap();
        assert_eq!(out.len(), 2);
        assert!(out.is_tp(0) && out.is_tp(1));
        assert!(out.diag_rows.is_empty());
    }
}
