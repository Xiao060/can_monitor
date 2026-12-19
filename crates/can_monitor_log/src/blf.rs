use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::ZlibDecoder;

pub const F_RX: u8 = 1 << 0;
pub const F_FD: u8 = 1 << 1;
pub const F_EXT: u8 = 1 << 2;
pub const F_RTR: u8 = 1 << 3;
pub const F_BRS: u8 = 1 << 4;
pub const F_ESI: u8 = 1 << 5;
pub const F_ERR: u8 = 1 << 6;

const SIG: u32 = 0x4a42_4f4c; // 'LOBJ' little-endian
const NO_COMPRESSION: u16 = 0;
const ZLIB_DEFLATE: u16 = 2;

/// Per-container decompression ceiling to guard against corrupt/malicious archives.
const MAX_CONTAINER_UNCOMPRESSED: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UdsType {
    Req,
    Pos,
    Neg,
}

impl UdsType {
    pub fn label(self) -> &'static str {
        match self {
            UdsType::Req => "req",
            UdsType::Pos => "pos",
            UdsType::Neg => "neg",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TpKind {
    Sf,
    Ff,
    Cf,
    FcCts,
    FcWt,
    FcOvflw,
    Tp,
}

impl TpKind {
    pub fn label(self) -> &'static str {
        match self {
            TpKind::Sf => "SF",
            TpKind::Ff => "FF",
            TpKind::Cf => "CF",
            TpKind::FcCts => "FC.CTS",
            TpKind::FcWt => "FC.WT",
            TpKind::FcOvflw => "FC.OVFLW",
            TpKind::Tp => "TP",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TpRow {
    pub kind: TpKind,
    pub pci_len: u8,
    pub payload_len: u8,
    pub src: String,
    pub dst: String,
    pub conn: u32,
}

#[derive(Clone, Debug)]
pub struct DiagRow {
    pub uds_type: UdsType,
    pub name: String,
    pub service: String,
    pub diag_id: String,
    pub src: String,
    pub dst: String,
    pub conn: u32,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct BlfHeader {
    pub start_ns: i64,
    pub stop_ns: i64,
    pub object_count: u32,
    pub uncompressed_size: u64,
}

/// Columnar CAN/CAN-FD frame storage: one tight array per field and a shared payload pool.
/// Keeps 3M+ frame logs around ~200 MiB and enables O(1) indexed virtual scrolling.
#[derive(Clone, Default)]
pub struct ColumnarFrames {
    pub header: BlfHeader,
    pub has_utc: bool,
    pub ts_ns: Vec<i64>,
    pub gaps_ns: Vec<i64>,
    pub ids: Vec<u32>,
    pub channels: Vec<u8>, // 0-based
    pub dlcs: Vec<u8>,
    pub lens: Vec<u32>,
    pub flags: Vec<u8>,
    pub data_off: Vec<u32>,
    pub data: Vec<u8>,
    pub file_name: String,
    /// Sparse ISO-TP annotation per row (`u32::MAX` = none). Empty when no CDD is active.
    pub tp_idx: Vec<u32>,
    pub tp_rows: Vec<TpRow>,
    /// Sparse reassembled UDS annotation per row (`u32::MAX` = none). Empty when no CDD is active.
    pub diag_idx: Vec<u32>,
    pub diag_rows: Vec<DiagRow>,
    /// Number of raw CAN frames before synthetic UDS rows were inserted.
    pub orig_len: usize,
}

impl ColumnarFrames {
    #[inline]
    pub fn len(&self) -> usize {
        self.ts_ns.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ts_ns.is_empty()
    }

    #[inline]
    pub fn data_of(&self, i: usize) -> &[u8] {
        let off = self.data_off[i] as usize;
        let end = off + self.lens[i] as usize;
        &self.data[off..end]
    }

    #[inline]
    pub fn tp(&self, i: usize) -> Option<&TpRow> {
        let idx = *self.tp_idx.get(i)?;
        if idx == u32::MAX {
            None
        } else {
            self.tp_rows.get(idx as usize)
        }
    }

    #[inline]
    pub fn diag(&self, i: usize) -> Option<&DiagRow> {
        let idx = *self.diag_idx.get(i)?;
        if idx == u32::MAX {
            None
        } else {
            self.diag_rows.get(idx as usize)
        }
    }

    #[inline]
    pub fn is_tp(&self, i: usize) -> bool {
        self.tp_idx.get(i).copied().unwrap_or(u32::MAX) != u32::MAX
    }

    #[inline]
    pub fn is_uds(&self, i: usize) -> bool {
        self.diag_idx.get(i).copied().unwrap_or(u32::MAX) != u32::MAX
    }

    /// Formats ISO-TP bytes as `[PCI] PAYLOAD [PADDING]` matching `blf-viewer`.
    pub fn tp_formatted(&self, i: usize) -> Option<String> {
        let tp = self.tp(i)?;
        let data = self.data_of(i);
        let pci_end = (tp.pci_len as usize).min(data.len());
        let pay_end = (pci_end + tp.payload_len as usize).min(data.len());
        let fmt_range = |a: usize, b: usize| -> String {
            data[a.min(data.len())..b.min(data.len())]
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let pci = fmt_range(0, pci_end);
        let payload = fmt_range(pci_end, pay_end);
        let padding = fmt_range(pay_end, data.len());
        let mut out = format!("[{pci}]");
        if !payload.is_empty() {
            out.push(' ');
            out.push_str(&payload);
        }
        if !padding.is_empty() {
            out.push_str(&format!(" [{padding}]"));
        }
        Some(out)
    }

    #[inline]
    pub fn base_ns(&self) -> i64 {
        if self.header.start_ns > 0 {
            self.header.start_ns
        } else {
            self.ts_ns.first().copied().unwrap_or(0)
        }
    }

    #[inline]
    pub fn rel_ns(&self, i: usize) -> i64 {
        self.ts_ns[i].saturating_sub(self.base_ns())
    }

    #[inline]
    pub fn push(
        &mut self,
        ts_ns: i64,
        id: u32,
        ch: u8,
        dlc: u8,
        len: u8,
        flags: u8,
        payload: &[u8],
    ) {
        let gap = self
            .ts_ns
            .last()
            .map_or(0, |prev| ts_ns.saturating_sub(*prev));
        let clipped_len = (len as usize).min(payload.len()).min(64);
        let off = self.data.len();
        if off > u32::MAX as usize {
            return;
        }
        self.ts_ns.push(ts_ns);
        self.gaps_ns.push(gap);
        self.ids.push(id);
        self.channels.push(ch);
        self.dlcs.push(dlc);
        self.lens.push(clipped_len as u32);
        self.flags.push(flags);
        self.data_off.push(off as u32);
        self.data.extend_from_slice(&payload[..clipped_len]);
    }

    /// Pushes a synthetic reassembled UDS row (payload may exceed 64 bytes; gap is 0).
    #[inline]
    pub fn push_diag(
        &mut self,
        ts_ns: i64,
        id: u32,
        ch: u8,
        flags: u8,
        payload: &[u8],
        diag_idx: u32,
    ) {
        let off = self.data.len();
        if off > u32::MAX as usize {
            return;
        }
        self.ts_ns.push(ts_ns);
        self.gaps_ns.push(0);
        self.ids.push(id);
        self.channels.push(ch);
        self.dlcs.push(payload.len().min(255) as u8);
        self.lens.push(payload.len() as u32);
        self.flags.push(flags);
        self.data_off.push(off as u32);
        self.data.extend_from_slice(payload);
        self.tp_idx.push(u32::MAX);
        self.diag_idx.push(diag_idx);
    }
}

#[inline]
fn u16le(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}

#[inline]
fn u32le(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

#[inline]
fn u64le(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes([
        b[p],
        b[p + 1],
        b[p + 2],
        b[p + 3],
        b[p + 4],
        b[p + 5],
        b[p + 6],
        b[p + 7],
    ])
}

fn next_sig(b: &[u8], p: usize) -> Option<usize> {
    if p + 4 <= b.len() && u32le(b, p) == SIG {
        return Some(p);
    }
    let lim = (p + 8).min(b.len().saturating_sub(3));
    for k in p + 1..lim {
        if u32le(b, k) == SIG {
            return Some(k);
        }
    }
    None
}

fn can_fd_dlc_len(dlc: u32) -> usize {
    match dlc {
        0..=8 => dlc as usize,
        9 => 12,
        10 => 16,
        11 => 20,
        12 => 24,
        13 => 32,
        14 => 48,
        15 => 64,
        16 | 20 | 24 | 32 | 48 | 64 => dlc as usize,
        _ => (dlc as usize).min(64),
    }
}

fn inflate(data: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    out.clear();
    out.reserve(131_072);
    let mut d = ZlibDecoder::new(data).take(MAX_CONTAINER_UNCOMPRESSED + 1);
    d.read_to_end(out)
        .map_err(|e| format!("BLF zlib 解压失败: {e}"))?;
    if out.len() as u64 > MAX_CONTAINER_UNCOMPRESSED {
        return Err(format!(
            "BLF 解压块超过上限 {} MiB",
            MAX_CONTAINER_UNCOMPRESSED / (1024 * 1024)
        ));
    }
    Ok(())
}

/// Days since Unix epoch from a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn systemtime_ns(buf: &[u8], off: usize) -> i64 {
    if off + 16 > buf.len() {
        return 0;
    }
    let y = u16le(buf, off) as i64;
    let mo = u16le(buf, off + 2) as i64;
    let d = u16le(buf, off + 6) as i64;
    let h = u16le(buf, off + 8) as i64;
    let mi = u16le(buf, off + 10) as i64;
    let s = u16le(buf, off + 12) as i64;
    let ms = u16le(buf, off + 14) as i64;
    if !(1970..=3000).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return 0;
    }
    ((days_from_civil(y, mo, d) * 86_400 + h * 3_600 + mi * 60 + s) * 1_000 + ms) * 1_000_000
}

/// Civil date from days since Unix epoch.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

pub fn format_utc(ns: i64) -> String {
    let secs = ns.div_euclid(1_000_000_000);
    let ms = ns.rem_euclid(1_000_000_000) / 1_000_000;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        y,
        m,
        d,
        sod / 3_600,
        (sod % 3_600) / 60,
        sod % 60,
        ms
    )
}

pub fn parse_blf_file(
    path: &Path,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<ColumnarFrames, String> {
    let buf = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    parse_blf_bytes(&buf, file_name, progress, cancel)
}

pub fn parse_blf_bytes(
    buf: &[u8],
    file_name: String,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<ColumnarFrames, String> {
    if buf.len() < 144 || &buf[0..4] != b"LOGG" {
        return Err("无效的 BLF 文件（缺少 LOGG 文件头）".into());
    }
    let header_size = (u32le(buf, 4) as usize).max(144);
    let header = BlfHeader {
        start_ns: systemtime_ns(buf, 40),
        stop_ns: systemtime_ns(buf, 56),
        object_count: u32le(buf, 32),
        uncompressed_size: u64le(buf, 24),
    };

    let mut store = ColumnarFrames {
        header,
        has_utc: header.start_ns > 0,
        file_name,
        ..Default::default()
    };

    // Scale initial reservation with file size so small files don't reserve 128 MiB unnecessarily.
    let est_data = (buf.len().saturating_mul(2)).clamp(4_096, 128 << 20);
    store.data.reserve(est_data);
    let est_rows = (header.object_count as usize).min(4_000_000);
    if est_rows > 0 {
        store.ts_ns.reserve(est_rows);
        store.gaps_ns.reserve(est_rows);
        store.ids.reserve(est_rows);
        store.channels.reserve(est_rows);
        store.dlcs.reserve(est_rows);
        store.lens.reserve(est_rows);
        store.flags.reserve(est_rows);
        store.data_off.reserve(est_rows);
    }

    let mut tail: Vec<u8> = Vec::new();
    let mut decomp: Vec<u8> = Vec::with_capacity(140_000);
    let mut merged: Vec<u8> = Vec::with_capacity(140_000);
    let mut off = header_size;
    let mut containers = 0usize;

    while off + 16 <= buf.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消加载".into());
        }
        if u32le(buf, off) != SIG {
            match buf[off + 1..].windows(4).position(|w| w == b"LOBJ") {
                Some(rel) => {
                    off = off + 1 + rel;
                    continue;
                }
                None => break,
            }
        }
        let hsize = u16le(buf, off + 4) as usize;
        let osize = u32le(buf, off + 8) as usize;
        let otype = u32le(buf, off + 12);
        if osize < 16 || off + osize > buf.len() || hsize > osize {
            off += 4;
            continue;
        }

        if otype == 10 {
            let payload = &buf[off + hsize..off + osize];
            if payload.len() >= 16 {
                let method = u16le(payload, 0);
                if method == ZLIB_DEFLATE {
                    inflate(&payload[16..], &mut decomp)?;
                } else if method == NO_COMPRESSION {
                    decomp.clear();
                    decomp.extend_from_slice(&payload[16..]);
                } else {
                    off += osize + (osize % 4);
                    continue;
                }
                let src: &[u8] = if tail.is_empty() {
                    &decomp
                } else {
                    merged.clear();
                    merged.extend_from_slice(&tail);
                    merged.extend_from_slice(&decomp);
                    &merged
                };
                tail.clear();
                parse_objects(&mut store, src, &mut tail);
                containers += 1;
                if containers.is_multiple_of(32) {
                    progress((off as f32 / buf.len() as f32).min(0.99));
                }
            }
        } else {
            // Support uncompressed top-level LOBJ objects outside LOG_CONTAINER (type 10) too.
            let mut dummy_tail = Vec::new();
            parse_objects(&mut store, &buf[off..off + osize], &mut dummy_tail);
        }

        off += osize + (osize % 4);
    }

    store.orig_len = store.len();
    progress(1.0);
    Ok(store)
}

fn parse_objects(store: &mut ColumnarFrames, src: &[u8], tail: &mut Vec<u8>) {
    let mut p = 0usize;
    while p + 16 <= src.len() {
        let q = match next_sig(src, p) {
            Some(q) => q,
            None => {
                tail.clear();
                tail.extend_from_slice(&src[p..]);
                return;
            }
        };
        let sz = u32le(src, q + 8) as usize;
        if sz < 24 || q + sz > src.len() {
            tail.clear();
            tail.extend_from_slice(&src[q..]);
            return;
        }
        let otype = u32le(src, q + 12);
        let hsize = u16le(src, q + 4) as usize;
        if hsize < 16 || hsize > sz {
            p = q + sz;
            continue;
        }
        let ver = u16le(src, q + 6);
        if ver != 1 && ver != 2 {
            p = q + sz;
            continue;
        }
        if q + 32 > src.len() {
            tail.clear();
            tail.extend_from_slice(&src[q..]);
            return;
        }
        let vflags = u32le(src, q + 16);
        let raw_ts = u64le(src, q + 24);
        let factor: u64 = if vflags & 1 != 0 { 10_000 } else { 1 };
        let rel_ns = (raw_ts as i128 * factor as i128) as i64;
        let ts = store.header.start_ns.saturating_add(rel_ns);
        let pl = q + hsize;
        let body = q + sz;

        match otype {
            1 | 86 => {
                // CAN_MESSAGE / CAN_MESSAGE2: channel(H), flags(B), dlc(B), can_id(L), data(8)
                if pl + 16 <= body {
                    let ch = u16le(src, pl).saturating_sub(1) as u8;
                    let f = src[pl + 2];
                    let dlc = src[pl + 3];
                    let raw_id = u32le(src, pl + 4);
                    let mut flags = 0u8;
                    if f & 0x01 == 0 {
                        flags |= F_RX;
                    }
                    if f & 0x10 != 0 {
                        flags |= F_RTR;
                    }
                    if raw_id & 0x8000_0000 != 0 {
                        flags |= F_EXT;
                    }
                    let n = (dlc as usize).min(8).min(body - (pl + 8));
                    store.push(
                        ts,
                        raw_id & 0x1fff_ffff,
                        ch,
                        dlc,
                        n as u8,
                        flags,
                        &src[pl + 8..pl + 8 + n],
                    );
                }
            }
            100 => {
                // CAN_FD_MESSAGE: channel(H), flags(B), dlc(B), can_id(L), frame_len(L),
                // flags2(B), fd_flags(B), valid(B), 5x, data(64)
                if pl + 20 <= body {
                    let ch = u16le(src, pl).saturating_sub(1) as u8;
                    let f = src[pl + 2];
                    let dlc = src[pl + 3];
                    let raw_id = u32le(src, pl + 4);
                    let fd_flags = src[pl + 13];
                    let valid = src[pl + 14] as usize;
                    let mut flags = 0u8;
                    if f & 0x01 == 0 {
                        flags |= F_RX;
                    }
                    if f & 0x10 != 0 {
                        flags |= F_RTR;
                    }
                    if fd_flags & 0x1 != 0 {
                        flags |= F_FD;
                    }
                    if fd_flags & 0x2 != 0 {
                        flags |= F_BRS;
                    }
                    if fd_flags & 0x4 != 0 {
                        flags |= F_ESI;
                    }
                    if raw_id & 0x8000_0000 != 0 {
                        flags |= F_EXT;
                    }
                    let requested = if valid > 0 {
                        valid
                    } else {
                        can_fd_dlc_len(dlc as u32)
                    };
                    let n = requested.min(64).min(body - (pl + 20));
                    store.push(
                        ts,
                        raw_id & 0x1fff_ffff,
                        ch,
                        dlc,
                        n as u8,
                        flags,
                        &src[pl + 20..pl + 20 + n],
                    );
                }
            }
            101 => {
                // CAN_FD_MESSAGE_64: channel(B), dlc(B), valid(B), flags(B), can_id(L),
                // 40-byte metadata header, payload starts at +40.
                if pl + 40 <= body {
                    let ch = src[pl].saturating_sub(1);
                    let dlc = src[pl + 1];
                    let valid = src[pl + 2] as usize;
                    let raw_id = u32le(src, pl + 4);
                    let obj_flags = u32le(src, pl + 12);
                    let direction = if pl + 34 < body { src[pl + 34] } else { 1 };
                    let mut flags = 0u8;
                    if raw_id & 0x8000_0000 != 0 {
                        flags |= F_EXT;
                    }
                    if obj_flags & 0x0010 != 0 {
                        flags |= F_RTR;
                    }
                    if obj_flags & 0x1000 != 0 {
                        flags |= F_FD;
                    }
                    if obj_flags & 0x2000 != 0 {
                        flags |= F_BRS;
                    }
                    if obj_flags & 0x4000 != 0 {
                        flags |= F_ESI;
                    }
                    if direction == 0 {
                        flags |= F_RX;
                    }
                    let requested = if valid > 0 {
                        valid
                    } else {
                        can_fd_dlc_len(dlc as u32)
                    };
                    let ds = pl + 40;
                    let n = requested.min(64).min(body - ds);
                    store.push(
                        ts,
                        raw_id & 0x1fff_ffff,
                        ch,
                        dlc,
                        n as u8,
                        flags,
                        &src[ds..ds + n],
                    );
                }
            }
            73 => {
                // CAN_ERROR_EXT
                if pl + 20 <= body {
                    let ch = u16le(src, pl).saturating_sub(1) as u8;
                    let dlc = src[pl + 10];
                    let raw_id = u32le(src, pl + 16);
                    let mut flags = F_ERR;
                    if raw_id & 0x8000_0000 != 0 {
                        flags |= F_EXT;
                    }
                    let n = (dlc as usize).min(8).min(body.saturating_sub(pl + 24));
                    let id = raw_id & 0x1fff_ffff;
                    let data = if n > 0 {
                        &src[pl + 24..pl + 24 + n]
                    } else {
                        &[][..]
                    };
                    store.push(ts, id, ch, dlc, n as u8, flags, data);
                } else {
                    store.push(ts, 0, 0, 0, 0, F_ERR, &[]);
                }
            }
            _ => {}
        }
        p = q + sz;
    }
    if p < src.len() && tail.is_empty() {
        tail.extend_from_slice(&src[p..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    fn build_lobj_v1(otype: u32, ts_ns: u64, body: &[u8]) -> Vec<u8> {
        let hsize: u16 = 32;
        let osize: u32 = hsize as u32 + body.len() as u32;
        let mut out = Vec::with_capacity(osize as usize);
        out.extend_from_slice(b"LOBJ");
        out.extend_from_slice(&hsize.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // version 1
        out.extend_from_slice(&osize.to_le_bytes());
        out.extend_from_slice(&otype.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes()); // ns timestamp
        out.extend_from_slice(&0u32.to_le_bytes()); // client_index/version
        out.extend_from_slice(&ts_ns.to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    fn build_blf(inner_objects: &[u8], compressed: bool) -> Vec<u8> {
        let mut blf = vec![0u8; 144];
        blf[0..4].copy_from_slice(b"LOGG");
        blf[4..8].copy_from_slice(&144u32.to_le_bytes());
        // SYSTEMTIME at offset 40: 2026-05-01 12:00:00.000
        blf[40..42].copy_from_slice(&2026u16.to_le_bytes());
        blf[42..44].copy_from_slice(&5u16.to_le_bytes());
        blf[46..48].copy_from_slice(&1u16.to_le_bytes());
        blf[48..50].copy_from_slice(&12u16.to_le_bytes());

        let (method, payload_bytes) = if compressed {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(inner_objects).unwrap();
            (ZLIB_DEFLATE, enc.finish().unwrap())
        } else {
            (NO_COMPRESSION, inner_objects.to_vec())
        };

        let container_hsize: u16 = 16;
        let container_body_len = 16 + payload_bytes.len();
        let container_osize = container_hsize as u32 + container_body_len as u32;
        blf.extend_from_slice(b"LOBJ");
        blf.extend_from_slice(&container_hsize.to_le_bytes());
        blf.extend_from_slice(&1u16.to_le_bytes());
        blf.extend_from_slice(&container_osize.to_le_bytes());
        blf.extend_from_slice(&10u32.to_le_bytes()); // LOG_CONTAINER
        blf.extend_from_slice(&method.to_le_bytes());
        blf.extend_from_slice(&[0u8; 6]);
        blf.extend_from_slice(&(inner_objects.len() as u32).to_le_bytes());
        blf.extend_from_slice(&[0u8; 4]);
        blf.extend_from_slice(&payload_bytes);
        blf
    }

    #[test]
    fn civil_roundtrip() {
        for days in [-1, 0, 1, 10_000, 20_762, 30_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m as i64, d as i64), days);
        }
    }

    #[test]
    fn utc_format_epoch() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00.000");
    }

    #[test]
    fn parses_compressed_blf_can_and_canfd_objects() {
        // Classic CAN_MESSAGE (type 1): ch=1 (0-based 0), flags=0 (Rx), dlc=4, id=0x123
        let mut can_body = Vec::new();
        can_body.extend_from_slice(&1u16.to_le_bytes());
        can_body.push(0x00); // Rx
        can_body.push(4);
        can_body.extend_from_slice(&0x123u32.to_le_bytes());
        can_body.extend_from_slice(&[0x11, 0x22, 0x33, 0x44, 0, 0, 0, 0]);
        let obj1 = build_lobj_v1(1, 1_000_000, &can_body);

        // CAN_FD_MESSAGE (type 100): ch=6 (0-based 5), Tx, extended id=0x18FEF100, FD+BRS+ESI, valid=12
        let mut fd_body = vec![0u8; 20 + 64];
        fd_body[0..2].copy_from_slice(&6u16.to_le_bytes());
        fd_body[2] = 0x01; // Tx
        fd_body[3] = 9; // DLC 9 => 12 bytes
        fd_body[4..8].copy_from_slice(&(0x8000_0000u32 | 0x18FE_F100).to_le_bytes());
        fd_body[13] = 0x07; // FD | BRS | ESI
        fd_body[14] = 12;
        fd_body[20..32].fill(0xAB);
        let obj2 = build_lobj_v1(100, 2_500_000, &fd_body);

        let mut inner = Vec::new();
        inner.extend_from_slice(&obj1);
        inner.extend_from_slice(&obj2);

        for compressed in [false, true] {
            let blf = build_blf(&inner, compressed);
            let cancel = AtomicBool::new(false);
            let mut last_p = 0.0f32;
            let store =
                parse_blf_bytes(&blf, "test.blf".into(), &mut |p| last_p = p, &cancel).unwrap();
            assert_eq!(store.len(), 2);
            assert!(store.has_utc);
            assert_eq!(last_p, 1.0);
            assert_eq!(store.ids[0], 0x123);
            assert_eq!(store.channels[0], 0);
            assert_eq!(store.flags[0] & F_RX, F_RX);
            assert_eq!(store.data_of(0), &[0x11, 0x22, 0x33, 0x44]);
            assert_eq!(store.ids[1], 0x18FE_F100);
            assert_eq!(store.channels[1], 5);
            assert_eq!(store.flags[1] & (F_FD | F_BRS | F_ESI | F_EXT), F_FD | F_BRS | F_ESI | F_EXT);
            assert_eq!(store.flags[1] & F_RX, 0); // Tx
            assert_eq!(store.data_of(1), &[0xAB; 12]);
            assert_eq!(store.rel_ns(1), 2_500_000);
            assert_eq!(format_utc(store.header.start_ns), "2026-05-01 12:00:00.000");
        }
    }
}
