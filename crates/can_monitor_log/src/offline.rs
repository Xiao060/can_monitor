use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use can_monitor_core::store::{
    FrameKindFilter, MergeRowDto, MergeSnapshotDto, TraceFilter, TraceRowDto, TraceWindowDto,
};
use can_monitor_core::{CanFrame, FrameDirection};

use crate::blf::{
    ColumnarFrames, F_BRS, F_ERR, F_ESI, F_EXT, F_FD, F_RTR, F_RX, format_utc, parse_blf_file,
};
use crate::cdd::CddDb;
use crate::diag::rebuild_with_cdd;
use crate::{LogFormat, load_log_file};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OfflineSortCol {
    #[default]
    Index,
    Time,
    Channel,
    Dir,
    Id,
    Type,
    Dlc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineSort {
    pub col: OfflineSortCol,
    pub desc: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineLogMetaDto {
    pub file_name: String,
    pub file_path: String,
    pub format: LogFormat,
    pub total_frames: usize,
    pub duration_sec: f64,
    pub has_utc: bool,
    pub start_utc: Option<String>,
    pub channels: Vec<u8>,
    pub fd_frames: usize,
    pub err_frames: usize,
    pub rx_frames: usize,
    pub tx_frames: usize,
    pub cdd_active: bool,
    pub cdd_name: Option<String>,
    pub cdd_req_id: Option<u32>,
    pub cdd_resp_id: Option<u32>,
    pub diag_frames: usize,
    pub tp_frames: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineSearchResultDto {
    pub found: bool,
    pub view_index: Option<usize>,
    pub seq: Option<u64>,
    pub ordinal: usize,
    pub total_matches: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct FilterKey {
    channel: Option<u8>,
    direction: Option<FrameDirection>,
    frame_kind: FrameKindFilter,
    id_query: Option<String>,
    id_exclude: bool,
    data_pattern: Option<String>,
    start_bits: Option<u64>,
    end_bits: Option<u64>,
}

impl FilterKey {
    fn from_filter(f: &TraceFilter) -> Self {
        Self {
            channel: f.channel,
            direction: f.direction,
            frame_kind: f.frame_kind,
            id_query: f.id_query.clone(),
            id_exclude: f.id_exclude,
            data_pattern: f.data_pattern.clone(),
            start_bits: f.start_sec.filter(|v| v.is_finite()).map(f64::to_bits),
            end_bits: f.end_sec.filter(|v| v.is_finite()).map(f64::to_bits),
        }
    }
}

enum IdToken {
    Range(u32, u32, Option<u8>),
    Exact(u32, Option<u8>),
    Substr(String, Option<u8>),
    Invalid,
}

struct CompiledOfflineFilter {
    active: bool,
    channel: Option<u8>,
    direction: Option<FrameDirection>,
    frame_kind: FrameKindFilter,
    id_tokens: Vec<IdToken>,
    id_exclude: bool,
    data_bytes: Vec<Option<u8>>,
    data_invalid: bool,
    start_ns: Option<i64>,
    end_ns: Option<i64>,
}

impl CompiledOfflineFilter {
    fn compile(f: &TraceFilter, base_ns: i64) -> Self {
        let mut id_tokens = Vec::new();
        if let Some(raw) = &f.id_query {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let is_multi = trimmed.contains(',') || trimmed.contains(';') || trimmed.contains('-');
                for part in trimmed
                    .split([',', ';', ' '])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let (id_part, seg_ch) = if let Some((lhs, rhs)) = part.split_once('@') {
                        if rhs.is_empty() {
                            id_tokens.push(IdToken::Invalid);
                            continue;
                        }
                        match rhs.parse::<u8>() {
                            Ok(ch) => (lhs.trim(), Some(ch)),
                            Err(_) => {
                                id_tokens.push(IdToken::Invalid);
                                continue;
                            }
                        }
                    } else {
                        (part, None)
                    };

                    if id_part.is_empty() {
                        id_tokens.push(IdToken::Invalid);
                        continue;
                    }

                    if let Some((a, b)) = id_part.split_once('-') {
                        let a_hex = a.trim().trim_start_matches("0x").trim_start_matches("0X");
                        let b_hex = b.trim().trim_start_matches("0x").trim_start_matches("0X");
                        if let (Ok(lo), Ok(hi)) = (
                            u32::from_str_radix(a_hex, 16),
                            u32::from_str_radix(b_hex, 16),
                        ) {
                            id_tokens.push(IdToken::Range(lo.min(hi), lo.max(hi), seg_ch));
                            continue;
                        }
                    }

                    let cleaned = id_part.trim_start_matches("0x").trim_start_matches("0X");
                    let has_prefix = id_part.starts_with("0x") || id_part.starts_with("0X");
                    if (has_prefix || is_multi)
                        && let Ok(v) = u32::from_str_radix(cleaned, 16)
                    {
                        id_tokens.push(IdToken::Exact(v, seg_ch));
                        continue;
                    }
                    id_tokens.push(IdToken::Substr(cleaned.to_ascii_uppercase(), seg_ch));
                }
            }
        }

        let mut data_bytes = Vec::new();
        let mut data_invalid = false;
        if let Some(raw) = &f.data_pattern {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                // Support both space-separated tokens with `??` wildcards ("55 ?? AA")
                // AND contiguous unspaced hex strings ("3E80").
                let tokens: Vec<&str> = trimmed.split_whitespace().collect();
                for tok in tokens {
                    if tok == "??" || tok == "*" || tok == "**" {
                        data_bytes.push(None);
                    } else {
                        let hex = tok.trim_start_matches("0x").trim_start_matches("0X");
                        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            data_invalid = true;
                            break;
                        }
                        if hex.len() <= 2 {
                            match u8::from_str_radix(hex, 16) {
                                Ok(v) => data_bytes.push(Some(v)),
                                Err(_) => {
                                    data_invalid = true;
                                    break;
                                }
                            }
                        } else if hex.len().is_multiple_of(2) {
                            for pair in hex.as_bytes().chunks_exact(2) {
                                let s = std::str::from_utf8(pair).unwrap_or("");
                                match u8::from_str_radix(s, 16) {
                                    Ok(v) => data_bytes.push(Some(v)),
                                    Err(_) => {
                                        data_invalid = true;
                                        break;
                                    }
                                }
                            }
                        } else {
                            data_invalid = true;
                            break;
                        }
                    }
                }
            }
        }

        let start_ns = f
            .start_sec
            .filter(|v| v.is_finite())
            .map(|s| base_ns.saturating_add((s * 1e9).round() as i64));
        let end_ns = f
            .end_sec
            .filter(|v| v.is_finite())
            .map(|s| base_ns.saturating_add((s * 1e9).round() as i64));

        let active = f.channel.is_some()
            || f.direction.is_some()
            || f.frame_kind != FrameKindFilter::All
            || !id_tokens.is_empty()
            || !data_bytes.is_empty()
            || data_invalid
            || start_ns.is_some()
            || end_ns.is_some();

        Self {
            active,
            channel: f.channel,
            direction: f.direction,
            frame_kind: f.frame_kind,
            id_tokens,
            id_exclude: f.id_exclude,
            data_bytes,
            data_invalid,
            start_ns,
            end_ns,
        }
    }

    #[inline]
    fn matches_row(&self, frames: &ColumnarFrames, i: usize) -> bool {
        if self.data_invalid {
            return false;
        }
        let ts = frames.ts_ns[i];
        if let Some(s) = self.start_ns
            && ts < s
        {
            return false;
        }
        if let Some(e) = self.end_ns
            && ts > e
        {
            return false;
        }
        let ch = frames.channels[i];
        if let Some(want_ch) = self.channel
            && ch != want_ch
        {
            return false;
        }
        let fl = frames.flags[i];
        if let Some(dir) = self.direction {
            let is_rx = (fl & F_RX) != 0;
            match dir {
                FrameDirection::Rx if !is_rx => return false,
                FrameDirection::Tx if is_rx => return false,
                _ => {}
            }
        }
        match self.frame_kind {
            FrameKindFilter::All => {}
            FrameKindFilter::Can20 => {
                if (fl & (F_FD | F_ERR)) != 0 {
                    return false;
                }
            }
            FrameKindFilter::CanFd => {
                if (fl & F_FD) == 0 {
                    return false;
                }
            }
            FrameKindFilter::BrsOnly => {
                if (fl & F_BRS) == 0 {
                    return false;
                }
            }
            FrameKindFilter::ExtendedOnly => {
                if (fl & F_EXT) == 0 {
                    return false;
                }
            }
            FrameKindFilter::RemoteOnly => {
                if (fl & F_RTR) == 0 {
                    return false;
                }
            }
            FrameKindFilter::ErrorOnly => {
                if (fl & F_ERR) == 0 {
                    return false;
                }
            }
            FrameKindFilter::DiagOnly => {
                if !frames.is_uds(i) && !frames.is_tp(i) {
                    return false;
                }
            }
            FrameKindFilter::UdsOnly => {
                if !frames.is_uds(i) {
                    return false;
                }
            }
            FrameKindFilter::TpOnly => {
                if !frames.is_tp(i) {
                    return false;
                }
            }
        }

        if !self.id_tokens.is_empty() {
            let id = frames.ids[i];
            let is_ext = (fl & F_EXT) != 0;
            let matched = self.id_tokens.iter().any(|tok| match tok {
                IdToken::Invalid => false,
                IdToken::Range(lo, hi, seg_ch) => {
                    seg_ch.is_none_or(|c| c == ch) && id >= *lo && id <= *hi
                }
                IdToken::Exact(v, seg_ch) => seg_ch.is_none_or(|c| c == ch) && id == *v,
                IdToken::Substr(sub, seg_ch) => {
                    if !seg_ch.is_none_or(|c| c == ch) {
                        return false;
                    }
                    let hex_id = if is_ext {
                        format!("{id:08X}")
                    } else {
                        format!("{id:03X}")
                    };
                    hex_id.contains(sub)
                }
            });
            if self.id_exclude {
                if matched {
                    return false;
                }
            } else if !matched {
                return false;
            }
        }

        if !self.data_bytes.is_empty() {
            let payload = frames.data_of(i);
            if payload.len() < self.data_bytes.len() {
                return false;
            }
            let found = payload.windows(self.data_bytes.len()).any(|win| {
                win.iter()
                    .zip(&self.data_bytes)
                    .all(|(b, pat)| pat.is_none_or(|p| *b == p))
            });
            if !found {
                return false;
            }
        }

        true
    }

    fn matches_merge(&self, row: &MergeRowDto) -> bool {
        if self.data_invalid {
            return false;
        }
        if let Some(want_ch) = self.channel
            && row.channel != want_ch
        {
            return false;
        }
        if let Some(dir) = self.direction
            && row.direction != dir
        {
            return false;
        }
        match self.frame_kind {
            FrameKindFilter::All => {}
            FrameKindFilter::Can20 => {
                if row.is_fd {
                    return false;
                }
            }
            FrameKindFilter::CanFd => {
                if !row.is_fd {
                    return false;
                }
            }
            FrameKindFilter::BrsOnly => {
                if !row.is_brs {
                    return false;
                }
            }
            FrameKindFilter::ExtendedOnly => {
                if !row.is_extended {
                    return false;
                }
            }
            FrameKindFilter::RemoteOnly => {
                if !row.is_remote {
                    return false;
                }
            }
            FrameKindFilter::ErrorOnly
            | FrameKindFilter::DiagOnly
            | FrameKindFilter::UdsOnly
            | FrameKindFilter::TpOnly => return false,
        }
        if !self.id_tokens.is_empty() {
            let matched = self.id_tokens.iter().any(|tok| match tok {
                IdToken::Invalid => false,
                IdToken::Range(lo, hi, seg_ch) => {
                    seg_ch.is_none_or(|c| c == row.channel) && row.id >= *lo && row.id <= *hi
                }
                IdToken::Exact(v, seg_ch) => {
                    seg_ch.is_none_or(|c| c == row.channel) && row.id == *v
                }
                IdToken::Substr(sub, seg_ch) => {
                    if !seg_ch.is_none_or(|c| c == row.channel) {
                        return false;
                    }
                    let hex_id = if row.is_extended {
                        format!("{:08X}", row.id)
                    } else {
                        format!("{:03X}", row.id)
                    };
                    hex_id.contains(sub)
                }
            });
            if self.id_exclude {
                if matched {
                    return false;
                }
            } else if !matched {
                return false;
            }
        }
        if !self.data_bytes.is_empty() {
            if row.data.len() < self.data_bytes.len() {
                return false;
            }
            let found = row.data.windows(self.data_bytes.len()).any(|win| {
                win.iter()
                    .zip(&self.data_bytes)
                    .all(|(b, pat)| pat.is_none_or(|p| *b == p))
            });
            if !found {
                return false;
            }
        }
        true
    }
}

struct ViewCache {
    filter_key: Option<FilterKey>,
    sort: OfflineSort,
    view: Vec<u32>,
}

/// Columnar offline log store backed by cached `Vec<u32>` view indices for fast
/// filtering, sorting, in-view search, Merge aggregation, CDD ISO-TP/UDS reassembly,
/// plotting, and export.
pub struct OfflineLogStore {
    frames: ColumnarFrames,
    /// Original unannotated frames kept only while a CDD/UDS view is active so unload is lossless.
    base_frames: Option<ColumnarFrames>,
    meta: OfflineLogMetaDto,
    merge_rows: Vec<MergeRowDto>,
    cache: Mutex<ViewCache>,
}

#[derive(Hash, PartialEq, Eq)]
struct OfflineMergeKey {
    channel: u8,
    is_rx: bool,
    id: u32,
    is_extended: bool,
    is_remote: bool,
    is_fd: bool,
}

struct MergeAccum {
    channel: u8,
    is_rx: bool,
    id: u32,
    is_extended: bool,
    is_remote: bool,
    is_fd: bool,
    is_brs: bool,
    len: u8,
    count: u64,
    last_rel_us: u64,
    period_us: u64,
    min_period_us: u64,
    max_period_us: u64,
    last_idx: usize,
}

impl OfflineLogStore {
    pub fn from_columnar(
        frames: ColumnarFrames,
        file_path: String,
        format: LogFormat,
    ) -> Result<Self, String> {
        if frames.is_empty() {
            return Err("日志文件中没有可解析的 CAN/CAN-FD 报文".into());
        }

        let n = frames.len();
        let base_ns = frames.base_ns();
        let mut ch_seen = [false; 256];
        let mut fd_frames = 0usize;
        let mut err_frames = 0usize;
        let mut rx_frames = 0usize;
        let mut tx_frames = 0usize;
        let mut first_ns = i64::MAX;
        let mut last_ns = i64::MIN;

        let mut merge_map: HashMap<OfflineMergeKey, usize> = HashMap::with_capacity(256);
        let mut merge_acc: Vec<MergeAccum> = Vec::with_capacity(256);

        for i in 0..n {
            let fl = frames.flags[i];
            let ch = frames.channels[i];
            let ts = frames.ts_ns[i];
            ch_seen[ch as usize] = true;
            if (fl & F_FD) != 0 {
                fd_frames += 1;
            }
            if (fl & F_ERR) != 0 {
                err_frames += 1;
            }
            if (fl & F_RX) != 0 {
                rx_frames += 1;
            } else {
                tx_frames += 1;
            }
            if ts < first_ns {
                first_ns = ts;
            }
            if ts > last_ns {
                last_ns = ts;
            }

            if (fl & F_ERR) != 0 {
                continue;
            }
            let rel_us = ts.saturating_sub(base_ns).max(0) as u64 / 1_000;
            let key = OfflineMergeKey {
                channel: ch,
                is_rx: (fl & F_RX) != 0,
                id: frames.ids[i],
                is_extended: (fl & F_EXT) != 0,
                is_remote: (fl & F_RTR) != 0,
                is_fd: (fl & F_FD) != 0,
            };
            if let Some(&idx) = merge_map.get(&key) {
                let acc = &mut merge_acc[idx];
                let dt = rel_us.saturating_sub(acc.last_rel_us);
                acc.count += 1;
                acc.last_rel_us = rel_us;
                acc.period_us = dt;
                if dt > 0 {
                    acc.min_period_us = acc.min_period_us.min(dt);
                    acc.max_period_us = acc.max_period_us.max(dt);
                }
                acc.is_brs = (fl & F_BRS) != 0;
                acc.len = frames.lens[i].min(64) as u8;
                acc.last_idx = i;
            } else {
                let idx = merge_acc.len();
                merge_map.insert(key, idx);
                merge_acc.push(MergeAccum {
                    channel: ch,
                    is_rx: (fl & F_RX) != 0,
                    id: frames.ids[i],
                    is_extended: (fl & F_EXT) != 0,
                    is_remote: (fl & F_RTR) != 0,
                    is_fd: (fl & F_FD) != 0,
                    is_brs: (fl & F_BRS) != 0,
                    len: frames.lens[i].min(64) as u8,
                    count: 1,
                    last_rel_us: rel_us,
                    period_us: 0,
                    min_period_us: u64::MAX,
                    max_period_us: 0,
                    last_idx: i,
                });
            }
        }

        let channels: Vec<u8> = (0..256)
            .filter(|&c| ch_seen[c])
            .map(|c| c as u8)
            .collect();
        let duration_sec = if last_ns >= first_ns {
            (last_ns - first_ns) as f64 / 1e9
        } else {
            0.0
        };
        let start_utc = if frames.has_utc {
            Some(format_utc(frames.header.start_ns))
        } else {
            None
        };

        let merge_rows: Vec<MergeRowDto> = merge_acc
            .into_iter()
            .map(|a| {
                let dir = if a.is_rx {
                    FrameDirection::Rx
                } else {
                    FrameDirection::Tx
                };
                let data = frames.data_of(a.last_idx).to_vec();
                let n_bytes = data.len();
                MergeRowDto {
                    key: format!(
                        "{}-{:?}-{:X}-{}-{}-{}",
                        a.channel,
                        dir,
                        a.id,
                        u8::from(a.is_extended),
                        u8::from(a.is_remote),
                        u8::from(a.is_fd)
                    ),
                    channel: a.channel,
                    direction: dir,
                    id: a.id,
                    len: a.len,
                    is_extended: a.is_extended,
                    is_remote: a.is_remote,
                    is_fd: a.is_fd,
                    is_brs: a.is_brs,
                    count: a.count,
                    last_ts_us: a.last_rel_us,
                    period_us: a.period_us,
                    min_period_us: if a.min_period_us == u64::MAX {
                        0
                    } else {
                        a.min_period_us
                    },
                    max_period_us: a.max_period_us,
                    data,
                    changed_mask_lo: 0,
                    changed_mask_hi: 0,
                    byte_epochs: vec![0; n_bytes],
                    update_epoch: 1,
                }
            })
            .collect();

        let meta = OfflineLogMetaDto {
            file_name: frames.file_name.clone(),
            file_path,
            format,
            total_frames: n,
            duration_sec,
            has_utc: frames.has_utc,
            start_utc,
            channels,
            fd_frames,
            err_frames,
            rx_frames,
            tx_frames,
            cdd_active: false,
            cdd_name: None,
            cdd_req_id: None,
            cdd_resp_id: None,
            diag_frames: 0,
            tp_frames: 0,
        };

        let mut frames = frames;
        frames.orig_len = n;
        let initial_view: Vec<u32> = (0..n as u32).collect();
        Ok(Self {
            frames,
            base_frames: None,
            meta,
            merge_rows,
            cache: Mutex::new(ViewCache {
                filter_key: Some(FilterKey::from_filter(&TraceFilter::default())),
                sort: OfflineSort::default(),
                view: initial_view,
            }),
        })
    }

    /// Rebuilds the view with ISO-TP annotations and synthetic reassembled UDS rows from `cdd`.
    pub fn apply_cdd(&mut self, cdd: &CddDb) -> Result<OfflineLogMetaDto, String> {
        let base_ref = self.base_frames.as_ref().unwrap_or(&self.frames);
        let rebuilt = rebuild_with_cdd(base_ref, cdd)?;
        if self.base_frames.is_none() {
            let old = std::mem::replace(&mut self.frames, rebuilt);
            self.base_frames = Some(old);
        } else {
            self.frames = rebuilt;
        }
        self.meta.cdd_active = true;
        self.meta.cdd_name = Some(cdd.file_name.clone());
        self.meta.cdd_req_id = cdd.request_can_id;
        self.meta.cdd_resp_id = cdd.response_can_id;
        self.meta.diag_frames = self.frames.diag_rows.len();
        self.meta.tp_frames = self.frames.tp_rows.len();
        self.meta.total_frames = self.frames.len();
        self.invalidate_view_cache();
        Ok(self.meta.clone())
    }

    /// Removes CDD ISO-TP/UDS annotations and restores the original CAN frame table.
    pub fn clear_cdd(&mut self) -> OfflineLogMetaDto {
        if let Some(orig) = self.base_frames.take() {
            self.frames = orig;
        }
        self.meta.cdd_active = false;
        self.meta.cdd_name = None;
        self.meta.cdd_req_id = None;
        self.meta.cdd_resp_id = None;
        self.meta.diag_frames = 0;
        self.meta.tp_frames = 0;
        self.meta.total_frames = self.frames.len();
        self.invalidate_view_cache();
        self.meta.clone()
    }

    fn invalidate_view_cache(&self) {
        let mut cache = self.cache.lock().unwrap();
        cache.filter_key = None;
        cache.view.clear();
    }

    /// Returns unique observed CAN IDs per channel across raw (non-synthetic) frames.
    pub fn observed_ids_by_channel(&self) -> BTreeMap<u8, HashSet<u32>> {
        let src = self.base_frames.as_ref().unwrap_or(&self.frames);
        let n = if src.orig_len == 0 {
            src.len()
        } else {
            src.orig_len.min(src.len())
        };
        let mut out: BTreeMap<u8, HashSet<u32>> = BTreeMap::new();
        for i in 0..n {
            if (src.flags[i] & F_ERR) != 0 {
                continue;
            }
            out.entry(src.channels[i]).or_default().insert(src.ids[i]);
        }
        out
    }

    pub fn load_file(
        path: &Path,
        progress: &mut dyn FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let fmt = LogFormat::from_path(path);
        let file_path = path.to_string_lossy().into_owned();
        if fmt == LogFormat::Blf {
            let frames = parse_blf_file(path, progress, cancel)?;
            return Self::from_columnar(frames, file_path, fmt);
        }

        progress(0.05);
        let (detected_fmt, parsed) = load_log_file(path)?;
        progress(0.75);
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut col = ColumnarFrames {
            has_utc: false,
            file_name,
            ..Default::default()
        };
        let n = parsed.len();
        col.ts_ns.reserve(n);
        col.gaps_ns.reserve(n);
        col.ids.reserve(n);
        col.channels.reserve(n);
        col.dlcs.reserve(n);
        col.lens.reserve(n);
        col.flags.reserve(n);
        col.data_off.reserve(n);
        col.data.reserve(n.saturating_mul(8).min(64 << 20));
        for f in &parsed {
            let mut flags = 0u8;
            if f.direction == FrameDirection::Rx {
                flags |= F_RX;
            }
            if f.is_fd {
                flags |= F_FD;
            }
            if f.is_extended {
                flags |= F_EXT;
            }
            if f.is_remote {
                flags |= F_RTR;
            }
            if f.is_brs {
                flags |= F_BRS;
            }
            let ts_ns = (f.timestamp_us as i64).saturating_mul(1_000);
            col.push(ts_ns, f.id, f.channel, f.len, f.len, flags, f.payload());
        }
        progress(1.0);
        Self::from_columnar(col, file_path, detected_fmt)
    }

    pub fn meta(&self) -> OfflineLogMetaDto {
        self.meta.clone()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    fn ensure_view<'a>(
        &self,
        cache: &'a mut ViewCache,
        filter: &TraceFilter,
        sort: OfflineSort,
    ) -> &'a [u32] {
        let key = FilterKey::from_filter(filter);
        let filter_changed = cache.filter_key.as_ref() != Some(&key);
        let sort_changed = cache.sort != sort;

        if filter_changed {
            let cf = CompiledOfflineFilter::compile(filter, self.frames.base_ns());
            let n = self.frames.len();
            cache.view.clear();
            if !cf.active {
                cache.view.reserve(n);
                cache.view.extend(0..n as u32);
            } else {
                for i in 0..n {
                    if cf.matches_row(&self.frames, i) {
                        cache.view.push(i as u32);
                    }
                }
            }
            apply_sort(&self.frames, &mut cache.view, sort);
            cache.filter_key = Some(key);
            cache.sort = sort;
        } else if sort_changed {
            if sort.col == OfflineSortCol::Index {
                cache.view.sort_unstable();
                if sort.desc {
                    cache.view.reverse();
                }
            } else {
                apply_sort(&self.frames, &mut cache.view, sort);
            }
            cache.sort = sort;
        }

        &cache.view
    }

    #[inline]
    fn row_dto(&self, idx: usize) -> TraceRowDto {
        let fl = self.frames.flags[idx];
        let rel_us = self.frames.rel_ns(idx).max(0) as u64 / 1_000;
        let delta_us = self.frames.gaps_ns[idx].max(0) as u64 / 1_000;
        let utc_ms = if self.frames.has_utc {
            Some(self.frames.ts_ns[idx].div_euclid(1_000_000))
        } else {
            None
        };
        let tp = self.frames.tp(idx);
        let diag = self.frames.diag(idx);
        let (diag_src, diag_dst, diag_conn) = if let Some(d) = diag {
            (Some(d.src.clone()), Some(d.dst.clone()), Some(d.conn))
        } else if let Some(t) = tp {
            (Some(t.src.clone()), Some(t.dst.clone()), Some(t.conn))
        } else {
            (None, None, None)
        };
        let raw_slice = self.frames.data_of(idx);
        // Cap DTO payload at 4096 bytes for huge UDS flash transfers to keep IPC snappy.
        let data = raw_slice[..raw_slice.len().min(4096)].to_vec();
        TraceRowDto {
            seq: (idx as u64) + 1,
            timestamp_us: rel_us,
            delta_us,
            channel: self.frames.channels[idx],
            direction: if (fl & F_RX) != 0 {
                FrameDirection::Rx
            } else {
                FrameDirection::Tx
            },
            id: self.frames.ids[idx],
            len: self.frames.lens[idx],
            is_extended: (fl & F_EXT) != 0,
            is_remote: (fl & F_RTR) != 0,
            is_fd: (fl & F_FD) != 0,
            is_brs: (fl & F_BRS) != 0,
            is_error: (fl & F_ERR) != 0,
            is_esi: (fl & F_ESI) != 0,
            utc_ms,
            tp_kind: tp.map(|t| t.kind.label().to_string()),
            tp_formatted: self.frames.tp_formatted(idx),
            diag_type: diag.map(|d| d.uds_type.label().to_string()),
            diag_name: diag.map(|d| d.name.clone()),
            diag_service: diag.map(|d| d.service.clone()),
            diag_id: diag.map(|d| d.diag_id.clone()),
            diag_src,
            diag_dst,
            diag_conn,
            data,
        }
    }

    pub fn query_window(
        &self,
        start: usize,
        count: usize,
        filter: &TraceFilter,
        sort: OfflineSort,
    ) -> TraceWindowDto {
        let clamped_count = count.min(500);
        let mut cache = self.cache.lock().unwrap();
        let view = self.ensure_view(&mut cache, filter, sort);
        let total = view.len();
        let end = (start + clamped_count).min(total);
        let rows = if start < end {
            view[start..end]
                .iter()
                .map(|&idx| self.row_dto(idx as usize))
                .collect()
        } else {
            Vec::new()
        };
        TraceWindowDto {
            total,
            total_unfiltered: self.frames.len(),
            start,
            rows,
        }
    }

    pub fn query_merge(&self, filter: &TraceFilter) -> MergeSnapshotDto {
        let cf = CompiledOfflineFilter::compile(filter, self.frames.base_ns());
        let rows: Vec<MergeRowDto> = if !cf.active {
            self.merge_rows.clone()
        } else {
            self.merge_rows
                .iter()
                .filter(|r| cf.matches_merge(r))
                .cloned()
                .collect()
        };
        MergeSnapshotDto {
            total: rows.len(),
            current_epoch: 1,
            rows,
        }
    }

    /// Searches across the entire filtered+sorted view by hex ID or hex payload substring.
    pub fn search_in_view(
        &self,
        query: &str,
        from_pos: usize,
        forward: bool,
        filter: &TraceFilter,
        sort: OfflineSort,
    ) -> OfflineSearchResultDto {
        let cleaned = query
            .trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X")
            .to_ascii_uppercase();
        if cleaned.is_empty() {
            return OfflineSearchResultDto {
                found: false,
                view_index: None,
                seq: None,
                ordinal: 0,
                total_matches: 0,
            };
        }

        // Parse optional byte needle (for payload search like "3E 80" or "3E80").
        let hex_compact: String = cleaned
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect();
        let byte_needle: Option<Vec<u8>> = if hex_compact.len() >= 2 && hex_compact.len().is_multiple_of(2) {
            let mut v = Vec::with_capacity(hex_compact.len() / 2);
            for pair in hex_compact.as_bytes().chunks_exact(2) {
                let s = std::str::from_utf8(pair).unwrap_or("");
                if let Ok(b) = u8::from_str_radix(s, 16) {
                    v.push(b);
                }
            }
            if v.is_empty() { None } else { Some(v) }
        } else {
            None
        };

        let mut cache = self.cache.lock().unwrap();
        let view = self.ensure_view(&mut cache, filter, sort);
        let n = view.len();
        if n == 0 {
            return OfflineSearchResultDto {
                found: false,
                view_index: None,
                seq: None,
                ordinal: 0,
                total_matches: 0,
            };
        }

        let matches_idx = |row_idx: usize| -> bool {
            let fl = self.frames.flags[row_idx];
            let id = self.frames.ids[row_idx];
            let id_hex = if (fl & F_EXT) != 0 {
                format!("{id:08X}")
            } else {
                format!("{id:03X}")
            };
            if id_hex.contains(&cleaned) {
                return true;
            }
            if let Some(d) = self.frames.diag(row_idx)
                && (d.name.to_ascii_uppercase().contains(&cleaned)
                    || d.service.to_ascii_uppercase().contains(&cleaned)
                    || d.diag_id.to_ascii_uppercase().contains(&cleaned))
            {
                return true;
            }
            if let Some(ref needle) = byte_needle {
                let data = self.frames.data_of(row_idx);
                if data.len() >= needle.len() && data.windows(needle.len()).any(|w| w == needle.as_slice()) {
                    return true;
                }
            }
            false
        };

        // Find next/prev match from `from_pos` with wraparound, and count total matches + ordinal.
        let start = from_pos % n;
        let mut found_pos: Option<usize> = None;
        if forward {
            for step in 0..n {
                let pos = (start + step) % n;
                if matches_idx(view[pos] as usize) {
                    found_pos = Some(pos);
                    break;
                }
            }
        } else {
            for step in 0..n {
                let pos = (start + n - step) % n;
                if matches_idx(view[pos] as usize) {
                    found_pos = Some(pos);
                    break;
                }
            }
        }

        let Some(pos) = found_pos else {
            return OfflineSearchResultDto {
                found: false,
                view_index: None,
                seq: None,
                ordinal: 0,
                total_matches: 0,
            };
        };

        let mut total_matches = 0usize;
        let mut ordinal = 0usize;
        for (vp, &row_idx) in view.iter().enumerate() {
            if matches_idx(row_idx as usize) {
                total_matches += 1;
                if vp == pos {
                    ordinal = total_matches;
                }
            }
        }

        OfflineSearchResultDto {
            found: true,
            view_index: Some(pos),
            seq: Some(view[pos] as u64 + 1),
            ordinal,
            total_matches,
        }
    }

    /// Finds the row in the current filtered+sorted view whose relative timestamp is closest
    /// to `target_sec` (O(log N) binary search when time-ordered, O(N) scan otherwise).
    pub fn jump_to_time(
        &self,
        target_sec: f64,
        filter: &TraceFilter,
        sort: OfflineSort,
    ) -> OfflineSearchResultDto {
        if !target_sec.is_finite() {
            return OfflineSearchResultDto {
                found: false,
                view_index: None,
                seq: None,
                ordinal: 0,
                total_matches: 0,
            };
        }
        let target_ns = self
            .frames
            .base_ns()
            .saturating_add((target_sec * 1e9).round() as i64);
        let mut cache = self.cache.lock().unwrap();
        let view = self.ensure_view(&mut cache, filter, sort);
        let n = view.len();
        if n == 0 {
            return OfflineSearchResultDto {
                found: false,
                view_index: None,
                seq: None,
                ordinal: 0,
                total_matches: 0,
            };
        }

        let best_pos = if sort.col == OfflineSortCol::Time && !sort.desc {
            let p = view.partition_point(|&idx| self.frames.ts_ns[idx as usize] < target_ns);
            if p == 0 {
                0
            } else if p >= n {
                n - 1
            } else {
                let d_prev = self.frames.ts_ns[view[p - 1] as usize].abs_diff(target_ns);
                let d_cur = self.frames.ts_ns[view[p] as usize].abs_diff(target_ns);
                if d_prev <= d_cur { p - 1 } else { p }
            }
        } else {
            let mut best_i = 0usize;
            let mut best_diff = u64::MAX;
            for (vp, &row_idx) in view.iter().enumerate() {
                let diff = self.frames.ts_ns[row_idx as usize].abs_diff(target_ns);
                if diff < best_diff {
                    best_diff = diff;
                    best_i = vp;
                }
            }
            best_i
        };

        OfflineSearchResultDto {
            found: true,
            view_index: Some(best_pos),
            seq: Some(view[best_pos] as u64 + 1),
            ordinal: best_pos + 1,
            total_matches: n,
        }
    }

    /// Scans matching non-error frames directly from columnar arrays with zero per-frame alloc.
    pub fn for_each_matching_frame<F>(
        &self,
        channel: Option<u8>,
        msg_id: u32,
        is_extended: bool,
        mut f: F,
    ) where
        F: FnMut(f64, u8, &[u8]),
    {
        let base_ns = self.frames.base_ns();
        let n = self.frames.len();
        for i in 0..n {
            if self.frames.is_uds(i) {
                continue;
            }
            if self.frames.ids[i] != msg_id {
                continue;
            }
            let fl = self.frames.flags[i];
            if (fl & F_ERR) != 0 || ((fl & F_EXT) != 0) != is_extended {
                continue;
            }
            let ch = self.frames.channels[i];
            if let Some(want_ch) = channel
                && ch != want_ch
            {
                continue;
            }
            let rel_sec = self.frames.ts_ns[i].saturating_sub(base_ns).max(0) as f64 / 1e9;
            f(rel_sec, ch, self.frames.data_of(i));
        }
    }

    /// Converts all or filtered non-error frames into `CanFrame` for export (`.asc`/`.csv`/`.zlog`).
    pub fn collect_frames(&self, filter: Option<&TraceFilter>) -> Vec<CanFrame> {
        let base_ns = self.frames.base_ns();
        let n = self.frames.len();
        let cf = filter.map(|flt| CompiledOfflineFilter::compile(flt, base_ns));
        let mut out = Vec::with_capacity(if cf.as_ref().is_some_and(|c| c.active) {
            n / 4
        } else {
            n
        });
        for i in 0..n {
            let fl = self.frames.flags[i];
            if (fl & F_ERR) != 0 || self.frames.is_uds(i) {
                continue;
            }
            if let Some(ref c) = cf
                && c.active
                && !c.matches_row(&self.frames, i)
            {
                continue;
            }
            let payload = self.frames.data_of(i);
            let mut data = [0u8; 64];
            let len = payload.len().min(64);
            data[..len].copy_from_slice(&payload[..len]);
            out.push(CanFrame {
                timestamp_us: self.frames.ts_ns[i].saturating_sub(base_ns).max(0) as u64 / 1_000,
                id: self.frames.ids[i],
                channel: self.frames.channels[i],
                len: len as u8,
                is_extended: (fl & F_EXT) != 0,
                is_remote: (fl & F_RTR) != 0,
                is_fd: (fl & F_FD) != 0,
                is_brs: (fl & F_BRS) != 0,
                single_shot: false,
                direction: if (fl & F_RX) != 0 {
                    FrameDirection::Rx
                } else {
                    FrameDirection::Tx
                },
                data,
            });
        }
        out
    }
}

fn apply_sort(frames: &ColumnarFrames, view: &mut [u32], sort: OfflineSort) {
    match sort.col {
        OfflineSortCol::Index => {
            if sort.desc {
                view.reverse();
            }
        }
        OfflineSortCol::Time => {
            if sort.desc {
                view.sort_unstable_by(|a, b| frames.ts_ns[*b as usize].cmp(&frames.ts_ns[*a as usize]));
            } else {
                view.sort_unstable_by(|a, b| frames.ts_ns[*a as usize].cmp(&frames.ts_ns[*b as usize]));
            }
        }
        OfflineSortCol::Channel => {
            if sort.desc {
                view.sort_unstable_by(|a, b| {
                    frames.channels[*b as usize].cmp(&frames.channels[*a as usize])
                });
            } else {
                view.sort_unstable_by(|a, b| {
                    frames.channels[*a as usize].cmp(&frames.channels[*b as usize])
                });
            }
        }
        OfflineSortCol::Dir => {
            let rank = |fl: u8| if (fl & F_RX) != 0 { 0u8 } else { 1 };
            if sort.desc {
                view.sort_unstable_by(|a, b| {
                    rank(frames.flags[*b as usize]).cmp(&rank(frames.flags[*a as usize]))
                });
            } else {
                view.sort_unstable_by(|a, b| {
                    rank(frames.flags[*a as usize]).cmp(&rank(frames.flags[*b as usize]))
                });
            }
        }
        OfflineSortCol::Id => {
            if sort.desc {
                view.sort_unstable_by(|a, b| frames.ids[*b as usize].cmp(&frames.ids[*a as usize]));
            } else {
                view.sort_unstable_by(|a, b| frames.ids[*a as usize].cmp(&frames.ids[*b as usize]));
            }
        }
        OfflineSortCol::Type => {
            let rank = |idx: usize| {
                if frames.is_uds(idx) {
                    3u8
                } else {
                    let fl = frames.flags[idx];
                    if (fl & F_ERR) != 0 {
                        2u8
                    } else if (fl & F_FD) != 0 {
                        1
                    } else {
                        0
                    }
                }
            };
            if sort.desc {
                view.sort_unstable_by(|a, b| rank(*b as usize).cmp(&rank(*a as usize)));
            } else {
                view.sort_unstable_by(|a, b| rank(*a as usize).cmp(&rank(*b as usize)));
            }
        }
        OfflineSortCol::Dlc => {
            if sort.desc {
                view.sort_unstable_by(|a, b| frames.lens[*b as usize].cmp(&frames.lens[*a as usize]));
            } else {
                view.sort_unstable_by(|a, b| frames.lens[*a as usize].cmp(&frames.lens[*b as usize]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_store() -> OfflineLogStore {
        let mut col = ColumnarFrames {
            file_name: "sample.blf".into(),
            has_utc: true,
            ..Default::default()
        };
        col.header.start_ns = 1_700_000_000_000_000_000;
        let base = col.header.start_ns;
        col.push(
            base + 1_000_000_000, // 1.0s
            0x53F,
            0,
            8,
            8,
            F_FD | F_RX,
            &[0x3F, 0x40, 0, 0, 0x40, 0, 0, 0],
        );
        col.push(
            base + 2_000_000_000, // 2.0s
            0x503,
            1,
            8,
            8,
            F_FD | F_BRS, // Tx
            &[0x3E, 0x80, 0, 0, 0, 0, 1, 5],
        );
        col.push(
            base + 3_000_000_000, // 3.0s
            0x53F,
            5,
            8,
            8,
            F_RX,
            &[0, 8, 0, 0, 0, 0, 0, 0],
        );
        col.push(
            base + 3_500_000_000, // 3.5s
            0x000,
            0,
            0,
            0,
            F_ERR,
            &[],
        );
        OfflineLogStore::from_columnar(col, "/tmp/sample.blf".into(), LogFormat::Blf).unwrap()
    }

    #[test]
    fn offline_filter_id_channel_time_and_data() {
        let s = sample_store();
        assert_eq!(s.meta().channels, vec![0, 1, 5]);
        assert_eq!(s.meta().err_frames, 1);

        // id@channel syntax
        let f = TraceFilter {
            id_query: Some("503@1".into()),
            ..Default::default()
        };
        let win = s.query_window(0, 50, &f, OfflineSort::default());
        assert_eq!(win.total, 1);
        assert_eq!(win.rows[0].id, 0x503);
        assert_eq!(win.rows[0].channel, 1);

        // Time range filter (inclusive)
        let f_time = TraceFilter {
            start_sec: Some(1.5),
            end_sec: Some(3.0),
            ..Default::default()
        };
        let win = s.query_window(0, 50, &f_time, OfflineSort::default());
        assert_eq!(win.total, 2);
        assert_eq!(win.rows[0].seq, 2);
        assert_eq!(win.rows[1].seq, 3);

        // Contiguous hex payload + wildcard payload
        for pat in ["3E80", "3E ?? 00"] {
            let f_data = TraceFilter {
                data_pattern: Some(pat.into()),
                ..Default::default()
            };
            let win = s.query_window(0, 50, &f_data, OfflineSort::default());
            assert_eq!(win.total, 1, "pattern {pat}");
            assert_eq!(win.rows[0].id, 0x503);
        }

        // Error-only filter
        let f_err = TraceFilter {
            frame_kind: FrameKindFilter::ErrorOnly,
            ..Default::default()
        };
        let win = s.query_window(0, 50, &f_err, OfflineSort::default());
        assert_eq!(win.total, 1);
        assert!(win.rows[0].is_error);
    }

    #[test]
    fn offline_sort_and_search_in_view() {
        let s = sample_store();
        let sort = OfflineSort {
            col: OfflineSortCol::Id,
            desc: true,
        };
        let win = s.query_window(0, 50, &TraceFilter::default(), sort);
        let ids: Vec<u32> = win.rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![0x53F, 0x53F, 0x503, 0x000]);

        let r = s.search_in_view("3E80", 0, true, &TraceFilter::default(), sort);
        assert!(r.found);
        assert_eq!(r.view_index, Some(2));
        assert_eq!(r.ordinal, 1);
        assert_eq!(r.total_matches, 1);

        // Jump to closest relative time (2.1s -> closest is 2.0s at seq 2)
        let j = s.jump_to_time(2.1, &TraceFilter::default(), OfflineSort::default());
        assert!(j.found);
        assert_eq!(j.view_index, Some(1));
        assert_eq!(j.seq, Some(2));
    }

    #[test]
    fn offline_merge_and_export_collect() {
        let s = sample_store();
        let merge = s.query_merge(&TraceFilter::default());
        assert_eq!(merge.total, 3); // 3 non-error unique keys
        let frames = s.collect_frames(None);
        assert_eq!(frames.len(), 3); // excludes CAN_ERROR_EXT
    }

    #[test]
    fn offline_cdd_reassembly_filters_search_and_clean_unload() {
        let mut col = ColumnarFrames {
            file_name: "diag.blf".into(),
            ..Default::default()
        };
        col.push(1_000_000, 0x100, 0, 8, 8, F_RX, &[1, 2, 3, 4, 5, 6, 7, 8]);
        col.push(2_000_000, 0x7E0, 0, 8, 8, 0, &[0x03, 0x22, 0xF1, 0x90, 0x55, 0x55, 0x55, 0x55]);
        col.push(3_000_000, 0x7E8, 0, 8, 8, F_RX, &[0x10, 0x0A, 0x62, 0xF1, 0x90, 0x41, 0x42, 0x43]);
        col.push(4_000_000, 0x7E0, 0, 8, 8, 0, &[0x30, 0x00, 0x00, 0x55, 0x55, 0x55, 0x55, 0x55]);
        col.push(5_000_000, 0x7E8, 0, 8, 8, F_RX, &[0x21, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x55]);
        let mut store =
            OfflineLogStore::from_columnar(col, "/tmp/diag.blf".into(), LogFormat::Blf).unwrap();
        assert_eq!(store.len(), 5);

        let cdd = CddDb::manual_pair(0x7E0, 0x7E8);
        let meta = store.apply_cdd(&cdd).unwrap();
        assert!(meta.cdd_active);
        assert_eq!(meta.diag_frames, 2);
        assert_eq!(meta.tp_frames, 4);
        assert_eq!(store.len(), 7);

        let uds_only = store.query_window(
            0,
            20,
            &TraceFilter {
                frame_kind: FrameKindFilter::UdsOnly,
                ..Default::default()
            },
            OfflineSort::default(),
        );
        assert_eq!(uds_only.total, 2);
        assert_eq!(uds_only.rows[0].diag_type.as_deref(), Some("req"));
        assert_eq!(uds_only.rows[1].diag_type.as_deref(), Some("pos"));
        assert_eq!(uds_only.rows[1].len, 10);

        let found = store.search_in_view(
            "ReadDataByIdentifier",
            0,
            true,
            &TraceFilter::default(),
            OfflineSort::default(),
        );
        assert!(found.found);
        assert_eq!(found.total_matches, 2);

        // Exporting excludes synthetic UDS rows
        assert_eq!(store.collect_frames(None).len(), 5);

        // Unloading CDD restores original frame count cleanly
        let cleared = store.clear_cdd();
        assert!(!cleared.cdd_active);
        assert_eq!(store.len(), 5);
    }
}
