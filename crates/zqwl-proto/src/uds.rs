use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zqwl_core::{CanFrame, FrameDirection};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsoTpConfig {
    pub channel: u8,
    pub tx_id: u32,
    pub rx_id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    /// Maximum CAN data length (8 for Classic CAN; 12..64 for CAN-FD).
    pub tx_dl: u8,
    pub pad_enabled: bool,
    pub pad_byte: u8,
    pub block_size: u8,
    pub st_min: u8,
    /// Initial ECU response timeout (P2Client, ms).
    pub p2_ms: u32,
    /// Extended timeout after NRC 0x78 ResponsePending (P2*Client, ms).
    pub p2_star_ms: u32,
    /// Consecutive frame timeout (N_Cr, ms).
    pub n_cr_ms: u32,
}

impl Default for IsoTpConfig {
    fn default() -> Self {
        Self {
            channel: 0,
            tx_id: 0x7E0,
            rx_id: 0x7E8,
            is_extended: false,
            is_fd: false,
            is_brs: false,
            tx_dl: 8,
            pad_enabled: true,
            pad_byte: 0x55,
            block_size: 0,
            st_min: 0,
            p2_ms: 500,
            p2_star_ms: 5000,
            n_cr_ms: 1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SecurityAlgo {
    XorMask,
    AddMask,
    BitNotXor,
    SwapXor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DtcItemDto {
    pub code: String,
    pub raw_hex: String,
    pub status_byte: u8,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsExchangeResultDto {
    pub ok: bool,
    pub is_positive: bool,
    pub req_sid: u8,
    pub req_sid_name: String,
    pub req_data: Vec<u8>,
    pub resp_data: Vec<u8>,
    pub nrc: Option<u8>,
    pub nrc_name: Option<String>,
    pub nrc_desc: Option<String>,
    pub summary: String,
    pub ascii_preview: Option<String>,
    pub dtcs: Vec<DtcItemDto>,
    pub elapsed_ms: f64,
    pub tx_frames: usize,
    pub rx_frames: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsStepDto {
    pub name: String,
    pub payload: Vec<u8>,
    pub delay_after_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsStepResultDto {
    pub name: String,
    pub result: UdsExchangeResultDto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsoTpPdu {
    SingleFrame { data: Vec<u8> },
    FirstFrame { total_len: usize, data: Vec<u8> },
    ConsecutiveFrame { sn: u8, data: Vec<u8> },
    FlowControl { status: u8, block_size: u8, st_min: u8 },
}

pub fn valid_can_dl(len: usize, is_fd: bool, pad_enabled: bool) -> usize {
    if !is_fd {
        return if pad_enabled { 8 } else { len.min(8) };
    }
    if len <= 8 {
        return if pad_enabled { 8 } else { len };
    }
    for &dl in &[12usize, 16, 20, 24, 32, 48, 64] {
        if len <= dl {
            return dl;
        }
    }
    64
}

pub fn normalize_tx_dl(tx_dl: u8, is_fd: bool) -> usize {
    if !is_fd {
        return 8;
    }
    match tx_dl {
        0..=8 => 8,
        9..=12 => 12,
        13..=16 => 16,
        17..=20 => 20,
        21..=24 => 24,
        25..=32 => 32,
        33..=48 => 48,
        _ => 64,
    }
}

pub fn st_min_to_duration(st_min: u8) -> Duration {
    match st_min {
        0x00..=0x7F => Duration::from_millis(st_min as u64),
        0xF1..=0xF9 => Duration::from_micros(((st_min - 0xF0) as u64) * 100),
        _ => Duration::from_millis(127),
    }
}

pub fn decode_pdu(raw: &[u8]) -> Option<IsoTpPdu> {
    if raw.is_empty() {
        return None;
    }
    let pci_type = raw[0] >> 4;
    match pci_type {
        0 => {
            let low = (raw[0] & 0x0F) as usize;
            if low > 0 {
                if 1 + low > raw.len() {
                    return None;
                }
                Some(IsoTpPdu::SingleFrame {
                    data: raw[1..1 + low].to_vec(),
                })
            } else {
                // ISO 15765-2:2016 CAN-FD escape Single Frame (2-byte PCI: 0x00, DL)
                if raw.len() < 2 {
                    return None;
                }
                let fd_len = raw[1] as usize;
                if fd_len == 0 || 2 + fd_len > raw.len() {
                    return None;
                }
                Some(IsoTpPdu::SingleFrame {
                    data: raw[2..2 + fd_len].to_vec(),
                })
            }
        }
        1 => {
            if raw.len() < 2 {
                return None;
            }
            let len12 = (((raw[0] & 0x0F) as usize) << 8) | (raw[1] as usize);
            if len12 > 0 {
                Some(IsoTpPdu::FirstFrame {
                    total_len: len12,
                    data: raw[2..].to_vec(),
                })
            } else {
                // 32-bit extended length (>4095 bytes)
                if raw.len() < 6 {
                    return None;
                }
                let len32 = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]) as usize;
                Some(IsoTpPdu::FirstFrame {
                    total_len: len32,
                    data: raw[6..].to_vec(),
                })
            }
        }
        2 => {
            let sn = raw[0] & 0x0F;
            Some(IsoTpPdu::ConsecutiveFrame {
                sn,
                data: raw[1..].to_vec(),
            })
        }
        3 => {
            if raw.len() < 3 {
                return None;
            }
            Some(IsoTpPdu::FlowControl {
                status: raw[0] & 0x0F,
                block_size: raw[1],
                st_min: raw[2],
            })
        }
        _ => None,
    }
}

pub fn build_sf_bytes(payload: &[u8], is_fd: bool, tx_dl: u8, pad_enabled: bool, pad_byte: u8) -> Result<Vec<u8>, String> {
    let max_dl = normalize_tx_dl(tx_dl, is_fd);
    let mut out = if payload.len() <= 7 {
        let mut v = Vec::with_capacity(1 + payload.len());
        v.push(payload.len() as u8);
        v.extend_from_slice(payload);
        v
    } else if is_fd && payload.len() <= max_dl.saturating_sub(2) {
        let mut v = Vec::with_capacity(2 + payload.len());
        v.push(0x00);
        v.push(payload.len() as u8);
        v.extend_from_slice(payload);
        v
    } else {
        return Err(format!("payload ({}B) exceeds SingleFrame limit", payload.len()));
    };
    let target = valid_can_dl(out.len(), is_fd, pad_enabled);
    out.resize(target, pad_byte);
    Ok(out)
}

pub fn build_ff_and_cfs(
    payload: &[u8],
    is_fd: bool,
    tx_dl: u8,
    pad_enabled: bool,
    pad_byte: u8,
) -> (Vec<u8>, Vec<Vec<u8>>) {
    let max_dl = normalize_tx_dl(tx_dl, is_fd);
    let total = payload.len();
    let mut ff = Vec::with_capacity(max_dl);
    let first_cap = if total <= 4095 {
        ff.push(0x10 | (((total >> 8) & 0x0F) as u8));
        ff.push((total & 0xFF) as u8);
        max_dl - 2
    } else {
        ff.push(0x10);
        ff.push(0x00);
        ff.extend_from_slice(&(total as u32).to_be_bytes());
        max_dl - 6
    };
    let take_first = first_cap.min(total);
    ff.extend_from_slice(&payload[..take_first]);
    let ff_target = valid_can_dl(ff.len(), is_fd, true);
    ff.resize(ff_target, pad_byte);

    let mut cfs = Vec::new();
    let mut offset = take_first;
    let mut sn: u8 = 1;
    let cf_cap = max_dl - 1;
    while offset < total {
        let end = (offset + cf_cap).min(total);
        let mut cf = Vec::with_capacity(1 + (end - offset));
        cf.push(0x20 | (sn & 0x0F));
        cf.extend_from_slice(&payload[offset..end]);
        let target = valid_can_dl(cf.len(), is_fd, pad_enabled || end < total);
        cf.resize(target, pad_byte);
        cfs.push(cf);
        offset = end;
        sn = (sn + 1) & 0x0F;
    }
    (ff, cfs)
}

pub fn build_fc_bytes(status: u8, block_size: u8, st_min: u8, is_fd: bool, pad_enabled: bool, pad_byte: u8) -> Vec<u8> {
    let mut v = vec![0x30 | (status & 0x0F), block_size, st_min];
    let target = valid_can_dl(v.len(), is_fd, pad_enabled);
    v.resize(target, pad_byte);
    v
}

fn make_frame(cfg: &IsoTpConfig, id: u32, data: &[u8]) -> Result<CanFrame, String> {
    let mut f = CanFrame::new(cfg.channel, id, data).map_err(|e| e.to_string())?;
    f.is_extended = cfg.is_extended;
    f.is_fd = cfg.is_fd || data.len() > 8;
    f.is_brs = f.is_fd && cfg.is_brs;
    f.direction = FrameDirection::Tx;
    Ok(f)
}

/// Full blocking ISO-TP + UDS request/response transaction.
pub fn exchange_uds<F>(
    cfg: &IsoTpConfig,
    payload: &[u8],
    rx: &Receiver<CanFrame>,
    mut send_frame: F,
) -> UdsExchangeResultDto
where
    F: FnMut(CanFrame) -> Result<(), String>,
{
    let started = Instant::now();
    if payload.is_empty() {
        return UdsExchangeResultDto::err(0, payload, "UDS 请求载荷不能为空".into(), 0.0, 0, 0);
    }
    let req_sid = payload[0];
    let suppress_pos = matches!(req_sid, 0x10 | 0x11 | 0x28 | 0x3E | 0x85)
        && payload.len() >= 2
        && (payload[1] & 0x80) != 0;

    let max_dl = normalize_tx_dl(cfg.tx_dl, cfg.is_fd);
    let sf_max = if cfg.is_fd && max_dl > 8 {
        max_dl - 2
    } else {
        7
    };

    let mut tx_frames = 0usize;
    let mut rx_frames = 0usize;

    // 1) Transmit Request (SF or FF + wait FC + CFs)
    if payload.len() <= sf_max {
        let sf = match build_sf_bytes(payload, cfg.is_fd, cfg.tx_dl, cfg.pad_enabled, cfg.pad_byte) {
            Ok(b) => b,
            Err(e) => return UdsExchangeResultDto::err(req_sid, payload, e, 0.0, 0, 0),
        };
        let frame = match make_frame(cfg, cfg.tx_id, &sf) {
            Ok(f) => f,
            Err(e) => return UdsExchangeResultDto::err(req_sid, payload, e, 0.0, 0, 0),
        };
        if let Err(e) = send_frame(frame) {
            return UdsExchangeResultDto::err(req_sid, payload, e, started.elapsed().as_secs_f64() * 1000.0, 0, 0);
        }
        tx_frames += 1;
    } else {
        let (ff, cfs) = build_ff_and_cfs(payload, cfg.is_fd, cfg.tx_dl, cfg.pad_enabled, cfg.pad_byte);
        let ff_frame = match make_frame(cfg, cfg.tx_id, &ff) {
            Ok(f) => f,
            Err(e) => return UdsExchangeResultDto::err(req_sid, payload, e, 0.0, 0, 0),
        };
        if let Err(e) = send_frame(ff_frame) {
            return UdsExchangeResultDto::err(req_sid, payload, e, started.elapsed().as_secs_f64() * 1000.0, 0, 0);
        }
        tx_frames += 1;

        let mut cf_idx = 0usize;
        while cf_idx < cfs.len() {
            // Wait for FlowControl (CTS) from ECU
            let (bs, st_min) = match wait_for_fc(cfg, rx, &mut rx_frames) {
                Ok(v) => v,
                Err(e) => {
                    return UdsExchangeResultDto::err(
                        req_sid,
                        payload,
                        e,
                        started.elapsed().as_secs_f64() * 1000.0,
                        tx_frames,
                        rx_frames,
                    );
                }
            };
            let gap = st_min_to_duration(st_min);
            let block_limit = if bs == 0 { cfs.len() - cf_idx } else { bs as usize };
            for _ in 0..block_limit {
                if cf_idx >= cfs.len() {
                    break;
                }
                if !gap.is_zero() {
                    std::thread::sleep(gap);
                }
                let cf_frame = match make_frame(cfg, cfg.tx_id, &cfs[cf_idx]) {
                    Ok(f) => f,
                    Err(e) => {
                        return UdsExchangeResultDto::err(
                            req_sid,
                            payload,
                            e,
                            started.elapsed().as_secs_f64() * 1000.0,
                            tx_frames,
                            rx_frames,
                        );
                    }
                };
                if let Err(e) = send_frame(cf_frame) {
                    return UdsExchangeResultDto::err(
                        req_sid,
                        payload,
                        e,
                        started.elapsed().as_secs_f64() * 1000.0,
                        tx_frames,
                        rx_frames,
                    );
                }
                tx_frames += 1;
                cf_idx += 1;
            }
        }
    }

    if suppress_pos {
        return UdsExchangeResultDto {
            ok: true,
            is_positive: true,
            req_sid,
            req_sid_name: sid_name(req_sid).into(),
            req_data: payload.to_vec(),
            resp_data: Vec::new(),
            nrc: None,
            nrc_name: None,
            nrc_desc: None,
            summary: format!("{} (抑制正响应，已发送)", sid_name(req_sid)),
            ascii_preview: None,
            dtcs: Vec::new(),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            tx_frames,
            rx_frames,
            error: None,
        };
    }

    // 2) Receive Response (loop to transparently handle NRC 0x78 ResponsePending!)
    let mut wait_ms = cfg.p2_ms.max(50);
    for _pending_round in 0..16 {
        let resp_bytes = match recv_isotp_message(cfg, rx, wait_ms, &mut send_frame, &mut tx_frames, &mut rx_frames) {
            Ok(b) => b,
            Err(e) => {
                return UdsExchangeResultDto::err(
                    req_sid,
                    payload,
                    e,
                    started.elapsed().as_secs_f64() * 1000.0,
                    tx_frames,
                    rx_frames,
                );
            }
        };

        // Check NRC 0x78 (requestCorrectlyReceived-ResponsePending)
        if resp_bytes.len() >= 3 && resp_bytes[0] == 0x7F && resp_bytes[1] == req_sid && resp_bytes[2] == 0x78 {
            wait_ms = cfg.p2_star_ms.max(500);
            continue;
        }

        return decode_uds_response(
            payload,
            &resp_bytes,
            started.elapsed().as_secs_f64() * 1000.0,
            tx_frames,
            rx_frames,
        );
    }

    UdsExchangeResultDto::err(
        req_sid,
        payload,
        "连续收到过多 NRC 0x78 (ResponsePending)，等待超时".into(),
        started.elapsed().as_secs_f64() * 1000.0,
        tx_frames,
        rx_frames,
    )
}

fn wait_for_fc(
    cfg: &IsoTpConfig,
    rx: &Receiver<CanFrame>,
    rx_frames: &mut usize,
) -> Result<(u8, u8), String> {
    let deadline = Instant::now() + Duration::from_millis(cfg.n_cr_ms.max(100) as u64);
    let mut wait_count = 0u32;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err("等待 ECU 流控帧 (FC) 超时 (N_Bs)".into());
        }
        let frame = rx
            .recv_timeout(rem)
            .map_err(|_| "等待 ECU 流控帧 (FC) 超时 (N_Bs)".to_string())?;
        if frame.channel != cfg.channel || frame.id != cfg.rx_id || frame.is_extended != cfg.is_extended {
            continue;
        }
        if frame.direction != FrameDirection::Rx {
            continue;
        }
        if let Some(IsoTpPdu::FlowControl { status, block_size, st_min }) = decode_pdu(frame.payload()) {
            *rx_frames += 1;
            match status {
                0 => return Ok((block_size, st_min)),
                1 => {
                    wait_count += 1;
                    if wait_count > 10 {
                        return Err("ECU 持续返回 FC.WAIT 超限".into());
                    }
                }
                2 => return Err("ECU 返回 FC.OVFLW (缓冲区溢出，拒绝接收)".into()),
                other => return Err(format!("无效流控状态 FS={other}")),
            }
        }
    }
}

fn recv_isotp_message<F>(
    cfg: &IsoTpConfig,
    rx: &Receiver<CanFrame>,
    timeout_ms: u32,
    send_frame: &mut F,
    tx_frames: &mut usize,
    rx_frames: &mut usize,
) -> Result<Vec<u8>, String>
where
    F: FnMut(CanFrame) -> Result<(), String>,
{
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut total_len: Option<usize> = None;
    let mut buf: Vec<u8> = Vec::new();
    let mut expected_sn: u8 = 1;
    let mut block_counter: u8 = 0;

    loop {
        let cur_deadline = if total_len.is_some() {
            Instant::now() + Duration::from_millis(cfg.n_cr_ms.max(100) as u64)
        } else {
            deadline
        };
        let rem = cur_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(if total_len.is_some() {
                format!("ISO-TP 连续帧超时 (N_Cr), 已收 {}/{} B", buf.len(), total_len.unwrap_or(0))
            } else {
                format!("等待 ECU 响应超时 ({timeout_ms} ms, RxID=0x{:X})", cfg.rx_id)
            });
        }

        let frame = rx.recv_timeout(rem).map_err(|_| {
            if total_len.is_some() {
                format!("ISO-TP 连续帧超时 (N_Cr), 已收 {}/{} B", buf.len(), total_len.unwrap_or(0))
            } else {
                format!("等待 ECU 响应超时 ({timeout_ms} ms, RxID=0x{:X})", cfg.rx_id)
            }
        })?;

        if frame.channel != cfg.channel
            || frame.id != cfg.rx_id
            || frame.is_extended != cfg.is_extended
            || frame.direction != FrameDirection::Rx
        {
            continue;
        }

        let Some(pdu) = decode_pdu(frame.payload()) else {
            continue;
        };

        match pdu {
            IsoTpPdu::SingleFrame { data } => {
                *rx_frames += 1;
                return Ok(data);
            }
            IsoTpPdu::FirstFrame { total_len: len, data } => {
                *rx_frames += 1;
                if len == 0 || len > 1_048_576 {
                    return Err(format!("异常 FF 长度: {len}"));
                }
                total_len = Some(len);
                buf.clear();
                buf.reserve(len);
                let take = data.len().min(len);
                buf.extend_from_slice(&data[..take]);
                expected_sn = 1;
                block_counter = 0;

                // Reply FlowControl CTS immediately
                let fc = build_fc_bytes(0, cfg.block_size, cfg.st_min, cfg.is_fd, cfg.pad_enabled, cfg.pad_byte);
                let fc_frame = make_frame(cfg, cfg.tx_id, &fc)?;
                send_frame(fc_frame)?;
                *tx_frames += 1;

                if buf.len() >= len {
                    return Ok(buf);
                }
            }
            IsoTpPdu::ConsecutiveFrame { sn, data } => {
                let Some(expected_total) = total_len else {
                    continue;
                };
                *rx_frames += 1;
                if sn != expected_sn {
                    return Err(format!(
                        "ISO-TP 连续帧序号错位: 期望 SN={expected_sn}, 收到 SN={sn}"
                    ));
                }
                let need = expected_total.saturating_sub(buf.len());
                let take = data.len().min(need);
                buf.extend_from_slice(&data[..take]);
                expected_sn = (expected_sn + 1) & 0x0F;
                if buf.len() >= expected_total {
                    return Ok(buf);
                }
                if cfg.block_size > 0 {
                    block_counter += 1;
                    if block_counter >= cfg.block_size {
                        block_counter = 0;
                        let fc = build_fc_bytes(0, cfg.block_size, cfg.st_min, cfg.is_fd, cfg.pad_enabled, cfg.pad_byte);
                        let fc_frame = make_frame(cfg, cfg.tx_id, &fc)?;
                        send_frame(fc_frame)?;
                        *tx_frames += 1;
                    }
                }
            }
            IsoTpPdu::FlowControl { .. } => {}
        }
    }
}

impl UdsExchangeResultDto {
    fn err(
        req_sid: u8,
        req_data: &[u8],
        error: String,
        elapsed_ms: f64,
        tx_frames: usize,
        rx_frames: usize,
    ) -> Self {
        Self {
            ok: false,
            is_positive: false,
            req_sid,
            req_sid_name: sid_name(req_sid).into(),
            req_data: req_data.to_vec(),
            resp_data: Vec::new(),
            nrc: None,
            nrc_name: None,
            nrc_desc: None,
            summary: error.clone(),
            ascii_preview: None,
            dtcs: Vec::new(),
            elapsed_ms,
            tx_frames,
            rx_frames,
            error: Some(error),
        }
    }
}

pub fn decode_uds_response(
    req: &[u8],
    resp: &[u8],
    elapsed_ms: f64,
    tx_frames: usize,
    rx_frames: usize,
) -> UdsExchangeResultDto {
    let req_sid = req.first().copied().unwrap_or(0);
    let req_name = sid_name(req_sid).to_string();
    if resp.is_empty() {
        return UdsExchangeResultDto::err(req_sid, req, "空 UDS 响应".into(), elapsed_ms, tx_frames, rx_frames);
    }

    // Negative Response 0x7F <SID> <NRC>
    if resp[0] == 0x7F && resp.len() >= 3 {
        let nrc = resp[2];
        let (en, zh) = nrc_info(nrc);
        return UdsExchangeResultDto {
            ok: true,
            is_positive: false,
            req_sid,
            req_sid_name: req_name,
            req_data: req.to_vec(),
            resp_data: resp.to_vec(),
            nrc: Some(nrc),
            nrc_name: Some(en.into()),
            nrc_desc: Some(zh.into()),
            summary: format!("负响应 NRC 0x{nrc:02X}: {zh} ({en})"),
            ascii_preview: None,
            dtcs: Vec::new(),
            elapsed_ms,
            tx_frames,
            rx_frames,
            error: None,
        };
    }

    let is_positive = resp[0] == req_sid.wrapping_add(0x40);
    let mut dtcs = Vec::new();
    let mut ascii_preview = None;
    let mut summary = if is_positive {
        format!("正响应 0x{:02X} ({req_name}, {}B)", resp[0], resp.len())
    } else {
        format!("非预期响应首字节 0x{:02X} ({}B)", resp[0], resp.len())
    };

    // Decode 0x62 ReadDataByIdentifier ASCII preview
    if resp[0] == 0x62 && resp.len() >= 3 {
        let did = u16::from_be_bytes([resp[1], resp[2]]);
        let val = &resp[3..];
        let printable = val.iter().all(|&b| (0x20..=0x7E).contains(&b));
        if printable && !val.is_empty() {
            let txt = String::from_utf8_lossy(val).into_owned();
            summary = format!("DID 0x{did:04X} = \"{txt}\" ({}B)", val.len());
            ascii_preview = Some(txt);
        } else {
            summary = format!("DID 0x{did:04X} 返回 {} 字节", val.len());
        }
    }

    // Decode 0x59 0x02 / 0x0A DTC list (each DTC is 4 bytes: [hi, mid, lo, status])
    if resp[0] == 0x59 && resp.len() >= 3 && matches!(resp[1], 0x02 | 0x0A) {
        let avail_mask = resp[2];
        let mut i = 3;
        while i + 4 <= resp.len() {
            let b0 = resp[i];
            let b1 = resp[i + 1];
            let b2 = resp[i + 2];
            let st = resp[i + 3];
            dtcs.push(DtcItemDto {
                code: format_iso_dtc(b0, b1, b2),
                raw_hex: format!("{b0:02X}{b1:02X}{b2:02X}"),
                status_byte: st,
                flags: decode_dtc_status(st),
            });
            i += 4;
        }
        summary = format!(
            "读取到 {} 条 DTC (可用状态掩码 0x{avail_mask:02X})",
            dtcs.len()
        );
    }

    // Decode 0x67 SecurityAccess Seed / Key
    if resp[0] == 0x67 && resp.len() >= 2 {
        let sub = resp[1];
        if sub % 2 == 1 {
            let seed_hex: Vec<String> = resp[2..].iter().map(|b| format!("{b:02X}")).collect();
            summary = format!("安全访问 Level 0x{sub:02X} Seed = {}", seed_hex.join(" "));
        } else {
            summary = format!("安全访问 Level 0x{sub:02X} 解锁成功");
        }
    }

    UdsExchangeResultDto {
        ok: true,
        is_positive,
        req_sid,
        req_sid_name: req_name,
        req_data: req.to_vec(),
        resp_data: resp.to_vec(),
        nrc: None,
        nrc_name: None,
        nrc_desc: None,
        summary,
        ascii_preview,
        dtcs,
        elapsed_ms,
        tx_frames,
        rx_frames,
        error: None,
    }
}

pub fn format_iso_dtc(b0: u8, b1: u8, b2: u8) -> String {
    let prefix = match (b0 >> 6) & 0x03 {
        0 => 'P',
        1 => 'C',
        2 => 'B',
        _ => 'U',
    };
    let d1 = (b0 >> 4) & 0x03;
    let d2 = b0 & 0x0F;
    format!("{prefix}{d1}{d2:X}{b1:02X}-{b2:02X}")
}

pub fn decode_dtc_status(status: u8) -> Vec<String> {
    let bits = [
        (0x01, "TestFailed"),
        (0x02, "TestFailedThisOp"),
        (0x04, "PendingDTC"),
        (0x08, "ConfirmedDTC"),
        (0x10, "NotCompletedSinceClear"),
        (0x20, "FailedSinceClear"),
        (0x40, "NotCompletedThisOp"),
        (0x80, "WarningIndicator(MIL)"),
    ];
    bits.iter()
        .filter(|(m, _)| (status & m) != 0)
        .map(|(_, s)| (*s).to_string())
        .collect()
}

pub fn compute_security_key(seed: &[u8], algo: SecurityAlgo, mask: u32) -> Vec<u8> {
    let mask_bytes = mask.to_be_bytes();
    match algo {
        SecurityAlgo::XorMask => seed
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ mask_bytes[i % 4])
            .collect(),
        SecurityAlgo::AddMask => {
            if seed.len() == 4 {
                let v = u32::from_be_bytes([seed[0], seed[1], seed[2], seed[3]]);
                v.wrapping_add(mask).to_be_bytes().to_vec()
            } else {
                seed.iter()
                    .enumerate()
                    .map(|(i, &b)| b.wrapping_add(mask_bytes[i % 4]))
                    .collect()
            }
        }
        SecurityAlgo::BitNotXor => seed
            .iter()
            .enumerate()
            .map(|(i, &b)| (!b) ^ mask_bytes[i % 4])
            .collect(),
        SecurityAlgo::SwapXor => {
            let mut out: Vec<u8> = seed.iter().copied().rev().collect();
            for (i, b) in out.iter_mut().enumerate() {
                *b ^= mask_bytes[i % 4];
            }
            out
        }
    }
}

pub fn sid_name(sid: u8) -> &'static str {
    match sid {
        0x10 => "DiagnosticSessionControl (会话控制)",
        0x11 => "ECUReset (ECU 复位)",
        0x14 => "ClearDiagnosticInformation (清除 DTC)",
        0x19 => "ReadDTCInformation (读取 DTC)",
        0x22 => "ReadDataByIdentifier (读 DID)",
        0x23 => "ReadMemoryByAddress (读内存)",
        0x27 => "SecurityAccess (安全访问)",
        0x28 => "CommunicationControl (通信控制)",
        0x2E => "WriteDataByIdentifier (写 DID)",
        0x2F => "InputOutputControlById (IO 控制)",
        0x31 => "RoutineControl (例行控制)",
        0x34 => "RequestDownload (请求下载)",
        0x35 => "RequestUpload (请求上传)",
        0x36 => "TransferData (传输数据)",
        0x37 => "RequestTransferExit (退出传输)",
        0x3E => "TesterPresent (诊断仪在线)",
        0x85 => "ControlDTCSetting (DTC 设置控制)",
        _ => "Custom / Unknown Service",
    }
}

pub fn nrc_info(nrc: u8) -> (&'static str, &'static str) {
    match nrc {
        0x10 => ("generalReject", "一般拒绝"),
        0x11 => ("serviceNotSupported", "不支持该服务"),
        0x12 => ("subFunctionNotSupported", "不支持该子功能"),
        0x13 => ("incorrectMessageLengthOrInvalidFormat", "报文长度或格式错误"),
        0x14 => ("responseTooLong", "响应报文过长"),
        0x21 => ("busyRepeatRequest", "ECU 忙，请重发"),
        0x22 => ("conditionsNotCorrect", "条件不满足"),
        0x24 => ("requestSequenceError", "请求顺序错误"),
        0x25 => ("noResponseFromSubnetComponent", "子网节点无响应"),
        0x31 => ("requestOutOfRange", "请求参数超出范围"),
        0x33 => ("securityAccessDenied", "安全访问被拒绝（请先 0x27 解锁）"),
        0x35 => ("invalidKey", "密钥无效"),
        0x36 => ("exceedNumberOfAttempts", "超过最大尝试次数"),
        0x37 => ("requiredTimeDelayNotExpired", "安全惩罚延时未到"),
        0x70 => ("uploadDownloadNotAccepted", "不允许上传/下载"),
        0x71 => ("transferDataSuspended", "数据传输暂停"),
        0x72 => ("generalProgrammingFailure", "编程/擦写失败"),
        0x73 => ("wrongBlockSequenceCounter", "数据块序号错误"),
        0x78 => ("requestCorrectlyReceived-ResponsePending", "请求已接收，正在处理（等待响应）"),
        0x7E => ("subFunctionNotSupportedInActiveSession", "当前会话不支持该子功能"),
        0x7F => ("serviceNotSupportedInActiveSession", "当前会话不支持该服务"),
        0x81 => ("rpmTooHigh", "转速过高"),
        0x82 => ("rpmTooLow", "转速过低"),
        0x83 => ("engineIsRunning", "发动机运行中"),
        0x88 => ("vehicleSpeedTooHigh", "车速过高"),
        0x92 => ("voltageTooHigh", "供电电压过高"),
        0x93 => ("voltageTooLow", "供电电压过低"),
        _ => ("unknownNRC", "未知负响应码"),
    }
}

/// Built-in Virtual UDS ECU responder for Mock / self-test / loopback demos.
pub struct VirtualUdsEcu {
    pub enabled: bool,
    pub channel: u8,
    pub req_id: u32,
    pub resp_id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub tx_dl: u8,
    pub pad_byte: u8,
    pub session: u8,
    pub unlocked: bool,
    pub last_seed: [u8; 4],
    pub key_mask: u32,
    pub dids: HashMap<u16, Vec<u8>>,
    pub dtcs: Vec<[u8; 4]>,
    // Partial incoming multi-frame assembly
    rx_expected: usize,
    rx_buf: Vec<u8>,
    rx_sn: u8,
    // Pending outgoing CFs when ECU sends multi-frame response
    pending_cfs: Vec<Vec<u8>>,
}

impl Default for VirtualUdsEcu {
    fn default() -> Self {
        let mut dids = HashMap::new();
        dids.insert(0xF190, b"ZQWLUCANFD200U001".to_vec()); // 17B VIN (multi-frame on CAN 2.0!)
        dids.insert(0xF187, b"ZQWL-VCU-2026".to_vec());
        dids.insert(0xF195, b"SW_V2.3.0_CANFD".to_vec());
        dids.insert(0xF18A, b"ZQWL_TECH".to_vec());
        Self {
            enabled: false,
            channel: 0,
            req_id: 0x7E0,
            resp_id: 0x7E8,
            is_extended: false,
            is_fd: false,
            tx_dl: 8,
            pad_byte: 0x55,
            session: 0x01,
            unlocked: false,
            last_seed: [0x12, 0x34, 0x56, 0x78],
            key_mask: 0xA55A_C33C,
            dids,
            dtcs: vec![
                [0x01, 0x18, 0x00, 0x09], // P0118-00 TestFailed + Confirmed
                [0xC1, 0x00, 0x87, 0x8C], // U0100-87 Pending + Confirmed + MIL
                [0x50, 0x35, 0x1C, 0x24], // C1035-1C Pending + FailedSinceClear
            ],
            rx_expected: 0,
            rx_buf: Vec::new(),
            rx_sn: 1,
            pending_cfs: Vec::new(),
        }
    }
}

impl VirtualUdsEcu {
    pub fn configure(&mut self, cfg: &IsoTpConfig, enabled: bool) {
        self.enabled = enabled;
        self.channel = cfg.channel;
        self.req_id = cfg.tx_id;
        self.resp_id = cfg.rx_id;
        self.is_extended = cfg.is_extended;
        self.is_fd = cfg.is_fd;
        self.tx_dl = cfg.tx_dl;
        self.pad_byte = cfg.pad_byte;
    }

    /// Feed a transmitted request frame; returns 0..N simulated ECU RX frames to inject back.
    pub fn on_tx_frame(&mut self, frame: &CanFrame) -> Vec<CanFrame> {
        if !self.enabled || frame.channel != self.channel || frame.is_extended != self.is_extended {
            return Vec::new();
        }
        // Accept both configured physical req_id and functional 0x7DF
        if frame.id != self.req_id && frame.id != 0x7DF {
            return Vec::new();
        }
        let Some(pdu) = decode_pdu(frame.payload()) else {
            return Vec::new();
        };

        let mut replies: Vec<Vec<u8>> = Vec::new();
        match pdu {
            IsoTpPdu::FlowControl { status: 0, block_size, .. } => {
                // Client granted CTS -> release pending CFs
                let count = if block_size == 0 {
                    self.pending_cfs.len()
                } else {
                    (block_size as usize).min(self.pending_cfs.len())
                };
                replies.extend(self.pending_cfs.drain(0..count));
            }
            IsoTpPdu::SingleFrame { data } => {
                if let Some(resp) = self.handle_service(&data) {
                    self.queue_response(&resp, &mut replies);
                }
            }
            IsoTpPdu::FirstFrame { total_len, data } => {
                self.rx_expected = total_len;
                self.rx_buf.clear();
                self.rx_buf.extend_from_slice(&data[..data.len().min(total_len)]);
                self.rx_sn = 1;
                replies.push(build_fc_bytes(0, 0, 0, self.is_fd, true, self.pad_byte));
            }
            IsoTpPdu::ConsecutiveFrame { sn, data } => {
                if self.rx_expected > 0 && sn == self.rx_sn {
                    let need = self.rx_expected.saturating_sub(self.rx_buf.len());
                    self.rx_buf.extend_from_slice(&data[..data.len().min(need)]);
                    self.rx_sn = (self.rx_sn + 1) & 0x0F;
                    if self.rx_buf.len() >= self.rx_expected {
                        let req = std::mem::take(&mut self.rx_buf);
                        self.rx_expected = 0;
                        if let Some(resp) = self.handle_service(&req) {
                            self.queue_response(&resp, &mut replies);
                        }
                    }
                }
            }
            _ => {}
        }

        replies
            .into_iter()
            .filter_map(|bytes| {
                let mut f = CanFrame::new(self.channel, self.resp_id, &bytes).ok()?;
                f.is_extended = self.is_extended;
                f.is_fd = self.is_fd || bytes.len() > 8;
                f.is_brs = f.is_fd;
                f.direction = FrameDirection::Rx;
                f.timestamp_us = frame.timestamp_us.saturating_add(1500);
                Some(f)
            })
            .collect()
    }

    fn queue_response(&mut self, resp: &[u8], out: &mut Vec<Vec<u8>>) {
        let max_dl = normalize_tx_dl(self.tx_dl, self.is_fd);
        let sf_max = if self.is_fd && max_dl > 8 { max_dl - 2 } else { 7 };
        if resp.len() <= sf_max {
            if let Ok(sf) = build_sf_bytes(resp, self.is_fd, self.tx_dl, true, self.pad_byte) {
                out.push(sf);
            }
        } else {
            let (ff, cfs) = build_ff_and_cfs(resp, self.is_fd, self.tx_dl, true, self.pad_byte);
            out.push(ff);
            self.pending_cfs = cfs;
        }
    }

    fn handle_service(&mut self, req: &[u8]) -> Option<Vec<u8>> {
        if req.is_empty() {
            return None;
        }
        let sid = req[0];
        match sid {
            0x10 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if !matches!(sub, 0x01..=0x03) {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                self.session = sub;
                if sub == 0x01 {
                    self.unlocked = false;
                }
                if suppress {
                    None
                } else {
                    Some(vec![0x50, sub, 0x00, 0x32, 0x01, 0xF4])
                }
            }
            0x11 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                self.session = 0x01;
                self.unlocked = false;
                if suppress { None } else { Some(vec![0x51, sub]) }
            }
            0x3E => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                if suppress { None } else { Some(vec![0x7E, req[1] & 0x7F]) }
            }
            0x22 => {
                if req.len() < 3 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let did = u16::from_be_bytes([req[1], req[2]]);
                if let Some(val) = self.dids.get(&did) {
                    let mut r = vec![0x62, req[1], req[2]];
                    r.extend_from_slice(val);
                    Some(r)
                } else {
                    Some(vec![0x7F, sid, 0x31])
                }
            }
            0x2E => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                if !self.unlocked {
                    return Some(vec![0x7F, sid, 0x33]);
                }
                let did = u16::from_be_bytes([req[1], req[2]]);
                self.dids.insert(did, req[3..].to_vec());
                Some(vec![0x6E, req[1], req[2]])
            }
            0x19 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                match req[1] {
                    0x02 | 0x0A => {
                        let mask = req.get(2).copied().unwrap_or(0xFF);
                        let mut r = vec![0x59, req[1], 0xFF];
                        for dtc in &self.dtcs {
                            if (dtc[3] & mask) != 0 || req[1] == 0x0A {
                                r.extend_from_slice(dtc);
                            }
                        }
                        Some(r)
                    }
                    0x01 => {
                        let cnt = self.dtcs.len() as u16;
                        Some(vec![0x59, 0x01, 0xFF, 0x01, (cnt >> 8) as u8, cnt as u8])
                    }
                    _ => Some(vec![0x7F, sid, 0x12]),
                }
            }
            0x14 => {
                self.dtcs.clear();
                Some(vec![0x54])
            }
            0x27 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                if self.session == 0x01 {
                    return Some(vec![0x7F, sid, 0x7F]);
                }
                let sub = req[1];
                if sub % 2 == 1 {
                    let mut r = vec![0x67, sub];
                    if self.unlocked {
                        r.extend_from_slice(&[0, 0, 0, 0]);
                    } else {
                        r.extend_from_slice(&self.last_seed);
                    }
                    Some(r)
                } else {
                    let expected = compute_security_key(&self.last_seed, SecurityAlgo::XorMask, self.key_mask);
                    if req.len() >= 2 + expected.len() && &req[2..2 + expected.len()] == expected.as_slice() {
                        self.unlocked = true;
                        Some(vec![0x67, sub])
                    } else {
                        Some(vec![0x7F, sid, 0x35])
                    }
                }
            }
            0x31 => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                Some(vec![0x71, req[1], req[2], req[3], 0x00])
            }
            _ => Some(vec![0x7F, sid, 0x11]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn isotp_classic_8b_and_canfd_64b_roundtrip_via_virtual_ecu() {
        let mut ecu = VirtualUdsEcu::default();
        let cfg_classic = IsoTpConfig {
            channel: 0,
            tx_id: 0x7E0,
            rx_id: 0x7E8,
            is_fd: false,
            tx_dl: 8,
            ..Default::default()
        };
        ecu.configure(&cfg_classic, true);

        // 1) Read 17B VIN (forces FF -> FC -> CF multi-frame on Classic 8B CAN!)
        let (tx_back, rx_back) = mpsc::channel();
        let res = exchange_uds(&cfg_classic, &[0x22, 0xF1, 0x90], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(res.ok && res.is_positive);
        assert_eq!(res.ascii_preview.as_deref(), Some("ZQWLUCANFD200U001"));
        assert!(res.rx_frames >= 3, "17B VIN must be multi-frame on 8B CAN");

        // 2) Read DTCs (0x19 0x02 0xFF)
        let res_dtc = exchange_uds(&cfg_classic, &[0x19, 0x02, 0xFF], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(res_dtc.is_positive);
        assert_eq!(res_dtc.dtcs.len(), 3);
        assert_eq!(res_dtc.dtcs[0].code, "P0118-00");
        assert_eq!(res_dtc.dtcs[1].code, "U0100-87");

        // 3) Security Access 0x27 in Extended Session + Write DID 40B over CAN-FD 64B!
        let cfg_fd = IsoTpConfig {
            is_fd: true,
            is_brs: true,
            tx_dl: 64,
            ..cfg_classic
        };
        ecu.configure(&cfg_fd, true);

        let r10 = exchange_uds(&cfg_fd, &[0x10, 0x03], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(r10.is_positive);

        let r27_seed = exchange_uds(&cfg_fd, &[0x27, 0x01], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        let key = compute_security_key(&r27_seed.resp_data[2..], SecurityAlgo::XorMask, 0xA55A_C33C);
        let mut req_key = vec![0x27, 0x02];
        req_key.extend_from_slice(&key);
        let r27_ok = exchange_uds(&cfg_fd, &req_key, &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(r27_ok.is_positive);

        // Write 32B DID in a single CAN-FD SF (2-byte escape PCI 0x00, 35)
        let mut write_req = vec![0x2E, 0x12, 0x34];
        write_req.extend_from_slice(b"CANFD_64B_SINGLE_FRAME_PAYLOAD!!");
        let r2e = exchange_uds(&cfg_fd, &write_req, &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(r2e.is_positive);
        assert_eq!(r2e.tx_frames, 1, "35B payload must fit in 1 CAN-FD 64B Single Frame");
    }

    #[test]
    fn isotp_handles_nrc78_response_pending_and_32bit_ff() {
        let big_payload = vec![0xAB; 5000];
        let (ff, cfs) = build_ff_and_cfs(&big_payload, true, 64, true, 0x55);
        assert_eq!(ff[0], 0x10);
        assert_eq!(ff[1], 0x00);
        assert_eq!(u32::from_be_bytes([ff[2], ff[3], ff[4], ff[5]]), 5000);
        let decoded = decode_pdu(&ff).unwrap();
        assert_eq!(
            decoded,
            IsoTpPdu::FirstFrame {
                total_len: 5000,
                data: vec![0xAB; 58]
            }
        );
        assert!(!cfs.is_empty());

        // Test NRC 0x78 followed by positive response
        let cfg = IsoTpConfig::default();
        let (tx, rx) = mpsc::channel();
        let res = exchange_uds(&cfg, &[0x31, 0x01, 0xFF, 0x00], &rx, |_| {
            let mut f1 = CanFrame::new(0, 0x7E8, &[0x03, 0x7F, 0x31, 0x78, 0x55, 0x55, 0x55, 0x55]).unwrap();
            f1.direction = FrameDirection::Rx;
            let mut f2 = CanFrame::new(0, 0x7E8, &[0x04, 0x71, 0x01, 0xFF, 0x00, 0x55, 0x55, 0x55]).unwrap();
            f2.direction = FrameDirection::Rx;
            tx.send(f1).unwrap();
            tx.send(f2).unwrap();
            Ok(())
        });
        assert!(res.ok && res.is_positive);
        assert_eq!(res.resp_data, vec![0x71, 0x01, 0xFF, 0x00]);
    }
}
