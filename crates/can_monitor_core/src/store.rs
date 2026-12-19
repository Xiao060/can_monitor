use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::{CanFrame, FrameDirection};

pub const DEFAULT_MAX_FRAMES: usize = 500_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredFrame {
    pub seq: u64,
    pub delta_us: u64,
    pub frame: CanFrame,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceRowDto {
    pub seq: u64,
    pub timestamp_us: u64,
    pub delta_us: u64,
    pub channel: u8,
    pub direction: FrameDirection,
    pub id: u32,
    pub len: u32,
    pub is_extended: bool,
    pub is_remote: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub is_esi: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tp_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tp_formatted: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_src: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_dst: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_conn: Option<u32>,
    pub data: Vec<u8>,
}

impl From<&StoredFrame> for TraceRowDto {
    fn from(s: &StoredFrame) -> Self {
        Self {
            seq: s.seq,
            timestamp_us: s.frame.timestamp_us,
            delta_us: s.delta_us,
            channel: s.frame.channel,
            direction: s.frame.direction,
            id: s.frame.id,
            len: s.frame.len as u32,
            is_extended: s.frame.is_extended,
            is_remote: s.frame.is_remote,
            is_fd: s.frame.is_fd,
            is_brs: s.frame.is_brs,
            is_error: false,
            is_esi: false,
            utc_ms: None,
            tp_kind: None,
            tp_formatted: None,
            diag_type: None,
            diag_name: None,
            diag_service: None,
            diag_id: None,
            diag_src: None,
            diag_dst: None,
            diag_conn: None,
            data: s.frame.payload().to_vec(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MergeKey {
    channel: u8,
    direction: FrameDirection,
    id: u32,
    is_extended: bool,
    is_remote: bool,
    is_fd: bool,
}

#[derive(Debug, Clone)]
struct MergeEntry {
    channel: u8,
    direction: FrameDirection,
    id: u32,
    is_extended: bool,
    is_remote: bool,
    is_fd: bool,
    is_brs: bool,
    len: u8,
    count: u64,
    last_ts_us: u64,
    period_us: u64,
    min_period_us: u64,
    max_period_us: u64,
    data: [u8; 64],
    /// Bit i is set when byte i changed on the latest frame arrival.
    changed_mask: u64,
    /// Per-byte change epoch so UI can fade recently mutated bytes independently.
    byte_epochs: [u64; 64],
    update_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRowDto {
    pub key: String,
    pub channel: u8,
    pub direction: FrameDirection,
    pub id: u32,
    pub len: u8,
    pub is_extended: bool,
    pub is_remote: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub count: u64,
    pub last_ts_us: u64,
    pub period_us: u64,
    pub min_period_us: u64,
    pub max_period_us: u64,
    pub data: Vec<u8>,
    pub changed_mask_lo: u32,
    pub changed_mask_hi: u32,
    pub byte_epochs: Vec<u64>,
    pub update_epoch: u64,
}

impl MergeEntry {
    fn to_dto(&self) -> MergeRowDto {
        let n = (self.len as usize).min(64);
        MergeRowDto {
            key: format!(
                "{}-{:?}-{:X}-{}-{}-{}",
                self.channel,
                self.direction,
                self.id,
                u8::from(self.is_extended),
                u8::from(self.is_remote),
                u8::from(self.is_fd)
            ),
            channel: self.channel,
            direction: self.direction,
            id: self.id,
            len: self.len,
            is_extended: self.is_extended,
            is_remote: self.is_remote,
            is_fd: self.is_fd,
            is_brs: self.is_brs,
            count: self.count,
            last_ts_us: self.last_ts_us,
            period_us: self.period_us,
            min_period_us: if self.min_period_us == u64::MAX {
                0
            } else {
                self.min_period_us
            },
            max_period_us: self.max_period_us,
            data: self.data[..n].to_vec(),
            changed_mask_lo: (self.changed_mask & 0xFFFF_FFFF) as u32,
            changed_mask_hi: (self.changed_mask >> 32) as u32,
            byte_epochs: self.byte_epochs[..n].to_vec(),
            update_epoch: self.update_epoch,
        }
    }

    fn as_sample_frame(&self) -> CanFrame {
        CanFrame {
            timestamp_us: self.last_ts_us,
            id: self.id,
            channel: self.channel,
            len: self.len,
            is_extended: self.is_extended,
            is_remote: self.is_remote,
            is_fd: self.is_fd,
            is_brs: self.is_brs,
            single_shot: false,
            direction: self.direction,
            data: self.data,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrameKindFilter {
    #[default]
    All,
    Can20,
    CanFd,
    BrsOnly,
    ExtendedOnly,
    RemoteOnly,
    ErrorOnly,
    DiagOnly,
    UdsOnly,
    TpOnly,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceFilter {
    pub channel: Option<u8>,
    pub direction: Option<FrameDirection>,
    #[serde(default)]
    pub frame_kind: FrameKindFilter,
    /// Supports comma-separated hex IDs, ranges (e.g. "100-1FF, 321"), optional `@ch`, or substring match.
    pub id_query: Option<String>,
    /// When true, acts as ID blacklist (excludes IDs matching `id_query`).
    #[serde(default)]
    pub id_exclude: bool,
    /// Hex byte pattern with optional `??` wildcards, e.g. "55 ?? AA".
    pub data_pattern: Option<String>,
    /// Optional inclusive relative start time in seconds (used primarily in offline log mode).
    #[serde(default)]
    pub start_sec: Option<f64>,
    /// Optional inclusive relative end time in seconds (used primarily in offline log mode).
    #[serde(default)]
    pub end_sec: Option<f64>,
}

enum IdToken {
    Range(u32, u32),
    Exact(u32),
    Substr(String),
}

struct CompiledFilter {
    channel: Option<u8>,
    direction: Option<FrameDirection>,
    frame_kind: FrameKindFilter,
    id_tokens: Vec<IdToken>,
    id_exclude: bool,
    data_bytes: Vec<Option<u8>>,
}

impl CompiledFilter {
    fn compile(f: &TraceFilter) -> Self {
        let mut id_tokens = Vec::new();
        if let Some(raw) = &f.id_query {
            for part in raw.split([',', ';', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
                if let Some((a, b)) = part.split_once('-') {
                    let a_hex = a.trim().trim_start_matches("0x").trim_start_matches("0X");
                    let b_hex = b.trim().trim_start_matches("0x").trim_start_matches("0X");
                    if let (Ok(lo), Ok(hi)) = (
                        u32::from_str_radix(a_hex, 16),
                        u32::from_str_radix(b_hex, 16),
                    ) {
                        id_tokens.push(IdToken::Range(lo.min(hi), lo.max(hi)));
                        continue;
                    }
                }
                let cleaned = part.trim_start_matches("0x").trim_start_matches("0X");
                if part.starts_with("0x") || part.starts_with("0X") {
                    if let Ok(v) = u32::from_str_radix(cleaned, 16) {
                        id_tokens.push(IdToken::Exact(v));
                        continue;
                    }
                }
                // Treat multi-token comma lists of valid hex as exact IDs; single short token uses substring for ergonomic search.
                let is_multi = raw.contains(',') || raw.contains(';') || raw.contains('-');
                if is_multi {
                    if let Ok(v) = u32::from_str_radix(cleaned, 16) {
                        id_tokens.push(IdToken::Exact(v));
                        continue;
                    }
                }
                id_tokens.push(IdToken::Substr(cleaned.to_ascii_uppercase()));
            }
        }

        let mut data_bytes = Vec::new();
        if let Some(raw) = &f.data_pattern {
            for tok in raw.split_whitespace() {
                if tok == "??" || tok == "*" || tok == "**" {
                    data_bytes.push(None);
                } else if let Ok(v) = u8::from_str_radix(tok.trim_start_matches("0x"), 16) {
                    data_bytes.push(Some(v));
                }
            }
        }

        Self {
            channel: f.channel,
            direction: f.direction,
            frame_kind: f.frame_kind,
            id_tokens,
            id_exclude: f.id_exclude,
            data_bytes,
        }
    }

    fn is_empty(&self) -> bool {
        self.channel.is_none()
            && self.direction.is_none()
            && self.frame_kind == FrameKindFilter::All
            && self.id_tokens.is_empty()
            && self.data_bytes.is_empty()
    }

    fn matches(&self, f: &CanFrame) -> bool {
        if let Some(ch) = self.channel
            && f.channel != ch
        {
            return false;
        }
        if let Some(dir) = self.direction
            && f.direction != dir
        {
            return false;
        }
        match self.frame_kind {
            FrameKindFilter::All => {}
            FrameKindFilter::Can20 => {
                if f.is_fd {
                    return false;
                }
            }
            FrameKindFilter::CanFd => {
                if !f.is_fd {
                    return false;
                }
            }
            FrameKindFilter::BrsOnly => {
                if !f.is_brs {
                    return false;
                }
            }
            FrameKindFilter::ExtendedOnly => {
                if !f.is_extended {
                    return false;
                }
            }
            FrameKindFilter::RemoteOnly => {
                if !f.is_remote {
                    return false;
                }
            }
            FrameKindFilter::ErrorOnly
            | FrameKindFilter::DiagOnly
            | FrameKindFilter::UdsOnly
            | FrameKindFilter::TpOnly => {
                return false;
            }
        }

        if !self.id_tokens.is_empty() {
            let hex_id = if f.is_extended {
                format!("{:08X}", f.id)
            } else {
                format!("{:03X}", f.id)
            };
            let matched = self.id_tokens.iter().any(|tok| match tok {
                IdToken::Range(lo, hi) => f.id >= *lo && f.id <= *hi,
                IdToken::Exact(v) => f.id == *v,
                IdToken::Substr(s) => hex_id.contains(s),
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
            let payload = f.payload();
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceWindowDto {
    pub total: usize,
    pub total_unfiltered: usize,
    pub start: usize,
    pub rows: Vec<TraceRowDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeSnapshotDto {
    pub total: usize,
    pub current_epoch: u64,
    pub rows: Vec<MergeRowDto>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelFrameBreakdown {
    pub channel: u8,
    pub total_frames: u64,
    pub tx_frames: u64,
    pub rx_frames: u64,
    pub can20_frames: u64,
    pub canfd_frames: u64,
    pub brs_frames: u64,
    pub std_frames: u64,
    pub ext_frames: u64,
    pub remote_frames: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveIdStat {
    pub channel: u8,
    pub id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub count: u64,
    pub period_us: u64,
}

/// Bounded in-memory trace store + O(1) Merge aggregator + frame breakdown stats.
pub struct FrameStore {
    max_frames: usize,
    frames: VecDeque<StoredFrame>,
    next_seq: u64,
    last_ts_us: Option<u64>,
    pub total_rx: u64,
    pub total_tx: u64,
    merge_index: HashMap<MergeKey, usize>,
    merge_entries: Vec<MergeEntry>,
    merge_epoch: u64,
    breakdown: [ChannelFrameBreakdown; 4],
}

impl FrameStore {
    pub fn new(max_frames: usize) -> Self {
        let mut breakdown = [ChannelFrameBreakdown::default(); 4];
        for (i, b) in breakdown.iter_mut().enumerate() {
            b.channel = i as u8;
        }
        Self {
            max_frames: max_frames.max(1024),
            frames: VecDeque::with_capacity(65_536.min(max_frames.max(1024))),
            next_seq: 1,
            last_ts_us: None,
            total_rx: 0,
            total_tx: 0,
            merge_index: HashMap::new(),
            merge_entries: Vec::new(),
            merge_epoch: 0,
            breakdown,
        }
    }

    pub fn push(&mut self, frame: CanFrame) {
        if self.frames.len() >= self.max_frames {
            self.frames.pop_front();
        }
        let delta_us = self
            .last_ts_us
            .map(|prev| frame.timestamp_us.saturating_sub(prev))
            .unwrap_or(0);
        self.last_ts_us = Some(frame.timestamp_us);
        match frame.direction {
            FrameDirection::Rx => self.total_rx += 1,
            FrameDirection::Tx => self.total_tx += 1,
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.frames.push_back(StoredFrame {
            seq,
            delta_us,
            frame,
        });

        // Update per-channel frame breakdown counters
        let ch = frame.channel as usize;
        if ch < 4 {
            let b = &mut self.breakdown[ch];
            b.total_frames += 1;
            match frame.direction {
                FrameDirection::Tx => b.tx_frames += 1,
                FrameDirection::Rx => b.rx_frames += 1,
            }
            if frame.is_fd {
                b.canfd_frames += 1;
            } else {
                b.can20_frames += 1;
            }
            if frame.is_brs {
                b.brs_frames += 1;
            }
            if frame.is_extended {
                b.ext_frames += 1;
            } else {
                b.std_frames += 1;
            }
            if frame.is_remote {
                b.remote_frames += 1;
            }
            b.total_bytes += frame.len as u64;
        }

        // Update Merge table in O(1)
        self.merge_epoch += 1;
        let epoch = self.merge_epoch;
        let key = MergeKey {
            channel: frame.channel,
            direction: frame.direction,
            id: frame.id,
            is_extended: frame.is_extended,
            is_remote: frame.is_remote,
            is_fd: frame.is_fd,
        };
        if let Some(&idx) = self.merge_index.get(&key) {
            let entry = &mut self.merge_entries[idx];
            let dt = frame.timestamp_us.saturating_sub(entry.last_ts_us);
            entry.count += 1;
            entry.last_ts_us = frame.timestamp_us;
            entry.period_us = dt;
            if dt > 0 {
                entry.min_period_us = entry.min_period_us.min(dt);
                entry.max_period_us = entry.max_period_us.max(dt);
            }
            entry.is_brs = frame.is_brs;

            let n = (frame.len as usize).min(64);
            let old_n = (entry.len as usize).min(64);
            let mut mask = 0u64;
            for i in 0..n {
                if i >= old_n || entry.data[i] != frame.data[i] {
                    mask |= 1u64 << i;
                    entry.byte_epochs[i] = epoch;
                }
            }
            entry.len = frame.len;
            entry.data[..n].copy_from_slice(&frame.data[..n]);
            entry.changed_mask = mask;
            entry.update_epoch = epoch;
        } else {
            let idx = self.merge_entries.len();
            self.merge_index.insert(key, idx);
            self.merge_entries.push(MergeEntry {
                channel: frame.channel,
                direction: frame.direction,
                id: frame.id,
                is_extended: frame.is_extended,
                is_remote: frame.is_remote,
                is_fd: frame.is_fd,
                is_brs: frame.is_brs,
                len: frame.len,
                count: 1,
                last_ts_us: frame.timestamp_us,
                period_us: 0,
                min_period_us: u64::MAX,
                max_period_us: 0,
                data: frame.data,
                changed_mask: 0,
                byte_epochs: [0u64; 64],
                update_epoch: epoch,
            });
        }
    }

    pub fn clear(&mut self) {
        self.frames.clear();
        self.next_seq = 1;
        self.last_ts_us = None;
        self.total_rx = 0;
        self.total_tx = 0;
        self.merge_index.clear();
        self.merge_entries.clear();
        self.merge_epoch = 0;
        self.breakdown = [ChannelFrameBreakdown::default(); 4];
        for (i, b) in self.breakdown.iter_mut().enumerate() {
            b.channel = i as u8;
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn breakdown(&self) -> [ChannelFrameBreakdown; 4] {
        self.breakdown
    }

    pub fn observed_ids_by_channel(&self) -> BTreeMap<u8, HashSet<u32>> {
        let mut out: BTreeMap<u8, HashSet<u32>> = BTreeMap::new();
        for e in &self.merge_entries {
            out.entry(e.channel).or_default().insert(e.id);
        }
        out
    }

    pub fn top_active_ids(&self, limit: usize) -> Vec<ActiveIdStat> {
        let mut items: Vec<ActiveIdStat> = self
            .merge_entries
            .iter()
            .map(|e| ActiveIdStat {
                channel: e.channel,
                id: e.id,
                is_extended: e.is_extended,
                is_fd: e.is_fd,
                count: e.count,
                period_us: e.period_us,
            })
            .collect();
        items.sort_by(|a, b| b.count.cmp(&a.count));
        items.truncate(limit);
        items
    }

    pub fn query_merge(&self, filter: &TraceFilter) -> MergeSnapshotDto {
        let compiled = CompiledFilter::compile(filter);
        let rows: Vec<MergeRowDto> = self
            .merge_entries
            .iter()
            .filter(|e| compiled.is_empty() || compiled.matches(&e.as_sample_frame()))
            .map(MergeEntry::to_dto)
            .collect();
        MergeSnapshotDto {
            total: rows.len(),
            current_epoch: self.merge_epoch,
            rows,
        }
    }

    pub fn collect_frames(&self, filter: Option<&TraceFilter>) -> Vec<CanFrame> {
        let Some(flt) = filter else {
            return self.frames.iter().map(|s| s.frame).collect();
        };
        let compiled = CompiledFilter::compile(flt);
        if compiled.is_empty() {
            return self.frames.iter().map(|s| s.frame).collect();
        }
        self.frames
            .iter()
            .filter(|s| compiled.matches(&s.frame))
            .map(|s| s.frame)
            .collect()
    }

    pub fn query_window(
        &self,
        start: usize,
        count: usize,
        filter: &TraceFilter,
    ) -> TraceWindowDto {
        let clamped_count = count.min(500);
        let total_unfiltered = self.frames.len();
        let compiled = CompiledFilter::compile(filter);
        if compiled.is_empty() {
            let end = (start + clamped_count).min(total_unfiltered);
            let rows = if start < end {
                (start..end)
                    .map(|idx| TraceRowDto::from(&self.frames[idx]))
                    .collect()
            } else {
                Vec::new()
            };
            return TraceWindowDto {
                total: total_unfiltered,
                total_unfiltered,
                start,
                rows,
            };
        }

        let mut total = 0usize;
        let mut rows = Vec::with_capacity(clamped_count);
        for item in &self.frames {
            if compiled.matches(&item.frame) {
                if total >= start && rows.len() < clamped_count {
                    rows.push(TraceRowDto::from(item));
                }
                total += 1;
            }
        }
        TraceWindowDto {
            total,
            total_unfiltered,
            start,
            rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_store_evicts_and_slices_cleanly() {
        let mut store = FrameStore::new(1024);
        for i in 0..1500u32 {
            let mut f = CanFrame::new((i % 2) as u8, 0x100 + i, &[i as u8; 4]).unwrap();
            f.timestamp_us = i as u64 * 100;
            f.direction = if i % 3 == 0 {
                FrameDirection::Tx
            } else {
                FrameDirection::Rx
            };
            store.push(f);
        }
        assert_eq!(store.len(), 1024);
        let win = store.query_window(10, 5, &TraceFilter::default());
        assert_eq!(win.total, 1024);
        assert_eq!(win.rows.len(), 5);
        assert_eq!(win.rows[0].seq, 1500 - 1024 + 11);

        let flt = TraceFilter {
            channel: Some(1),
            id_query: Some("301".into()),
            ..Default::default()
        };
        let filtered = store.query_window(0, 10, &flt);
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.rows[0].id, 0x301);
    }

    #[test]
    fn merge_tracks_64b_changed_bytes_and_period() {
        let mut store = FrameStore::new(1024);
        let mut p1 = [0x11u8; 64];
        let mut f1 = CanFrame::new(0, 0x200, &p1).unwrap();
        f1.timestamp_us = 10_000;
        f1.direction = FrameDirection::Rx;
        store.push(f1);

        // Mutate byte 0 and byte 63 on second arrival
        p1[0] = 0xAA;
        p1[63] = 0xBB;
        let mut f2 = CanFrame::new(0, 0x200, &p1).unwrap();
        f2.timestamp_us = 30_000;
        f2.direction = FrameDirection::Rx;
        store.push(f2);

        let snap = store.query_merge(&TraceFilter::default());
        assert_eq!(snap.total, 1);
        let row = &snap.rows[0];
        assert_eq!(row.count, 2);
        assert_eq!(row.period_us, 20_000);
        assert_eq!(row.changed_mask_lo, 1);
        assert_eq!(row.changed_mask_hi, 1u32 << 31);
    }

    #[test]
    fn filter_supports_ranges_blacklist_and_wildcard_payload() {
        let mut store = FrameStore::new(1024);
        for (id, payload) in [
            (0x100u32, [0x55, 0x11, 0xAA, 0x00]),
            (0x150, [0x55, 0x99, 0xAA, 0x00]),
            (0x300, [0x55, 0x22, 0xBB, 0x00]),
        ] {
            let f = CanFrame::new(0, id, &payload).unwrap();
            store.push(f);
        }

        let range_flt = TraceFilter {
            id_query: Some("100-1FF".into()),
            data_pattern: Some("55 ?? AA".into()),
            ..Default::default()
        };
        assert_eq!(store.query_window(0, 10, &range_flt).total, 2);

        let blacklist_flt = TraceFilter {
            id_query: Some("100-1FF".into()),
            id_exclude: true,
            ..Default::default()
        };
        let bl = store.query_window(0, 10, &blacklist_flt);
        assert_eq!(bl.total, 1);
        assert_eq!(bl.rows[0].id, 0x300);
    }

    #[test]
    fn stress_frame_store_eviction_and_timestamp_wrap() {
        let cap = 200_000usize;
        let mut store = FrameStore::new(cap);
        let base_ts = u64::MAX - 500;
        for i in 0..220_000u64 {
            let mut f = CanFrame::new((i & 1) as u8, 0x100 + (i % 32) as u32, &[i as u8; 8]).unwrap();
            f.timestamp_us = base_ts.wrapping_add(i * 10);
            f.direction = FrameDirection::Rx;
            store.push(f);
        }
        assert_eq!(store.len(), cap, "ring capacity must stay strictly bounded");
        assert_eq!(store.total_rx, 220_000);
        let merge = store.query_merge(&TraceFilter::default());
        assert_eq!(merge.total, 32);
        let win = store.query_window(cap - 50, 50, &TraceFilter::default());
        assert_eq!(win.rows.len(), 50);
    }
}
