use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use can_monitor_core::CanFrame;
use can_monitor_dbc::{DbcManager, RawBitSpec, decode_raw_spec};
use can_monitor_log::OfflineLogStore;

const MAX_POINTS_PER_SERIES: usize = 60_000;
const MAX_SERIES: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PlotSource {
    DbcSignal {
        #[serde(rename = "signalName")]
        signal_name: String,
    },
    RawBits(RawBitSpec),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlotSeriesDef {
    pub series_id: String,
    pub label: String,
    pub color: String,
    pub unit: String,
    pub channel: Option<u8>,
    pub msg_id: u32,
    pub is_extended: bool,
    pub source: PlotSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlotSeriesDataDto {
    pub def: PlotSeriesDef,
    pub times: Vec<f64>,
    pub values: Vec<f64>,
    pub count: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub avg: Option<f64>,
    pub latest: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlotSnapshotDto {
    pub latest_time_sec: f64,
    pub series: Vec<PlotSeriesDataDto>,
}

struct SeriesBuffer {
    def: PlotSeriesDef,
    points: VecDeque<(f64, f64)>,
    count: u64,
    min: f64,
    max: f64,
    sum: f64,
    latest: Option<f64>,
}

impl SeriesBuffer {
    fn new(def: PlotSeriesDef) -> Self {
        Self {
            def,
            points: VecDeque::with_capacity(4096),
            count: 0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            sum: 0.0,
            latest: None,
        }
    }

    fn push(&mut self, t: f64, v: f64) {
        if !v.is_finite() {
            return;
        }
        if self.points.len() >= MAX_POINTS_PER_SERIES {
            self.points.pop_front();
        }
        self.points.push_back((t, v));
        self.count += 1;
        if v < self.min {
            self.min = v;
        }
        if v > self.max {
            self.max = v;
        }
        self.sum += v;
        self.latest = Some(v);
    }

    fn clear_data(&mut self) {
        self.points.clear();
        self.count = 0;
        self.min = f64::INFINITY;
        self.max = f64::NEG_INFINITY;
        self.sum = 0.0;
        self.latest = None;
    }

    /// Min-Max bucket downsampling preserves peaks/glitches cleanly when points > max_points.
    fn slice_downsampled(&self, min_time: f64, max_points: usize) -> (Vec<f64>, Vec<f64>) {
        let filtered: Vec<(f64, f64)> = self
            .points
            .iter()
            .copied()
            .filter(|(t, _)| *t >= min_time)
            .collect();
        if filtered.len() <= max_points || max_points < 8 {
            let mut ts = Vec::with_capacity(filtered.len());
            let mut vs = Vec::with_capacity(filtered.len());
            for (t, v) in filtered {
                ts.push(t);
                vs.push(v);
            }
            return (ts, vs);
        }

        let buckets = (max_points / 2).max(4);
        let bucket_size = filtered.len() as f64 / buckets as f64;
        let mut ts = Vec::with_capacity(buckets * 2);
        let mut vs = Vec::with_capacity(buckets * 2);
        for b in 0..buckets {
            let start = (b as f64 * bucket_size) as usize;
            let end = (((b + 1) as f64 * bucket_size) as usize).min(filtered.len());
            if start >= end {
                continue;
            }
            let mut min_pt = filtered[start];
            let mut max_pt = filtered[start];
            for &pt in &filtered[start + 1..end] {
                if pt.1 < min_pt.1 {
                    min_pt = pt;
                }
                if pt.1 > max_pt.1 {
                    max_pt = pt;
                }
            }
            if min_pt.0 <= max_pt.0 {
                ts.push(min_pt.0);
                vs.push(min_pt.1);
                if max_pt != min_pt {
                    ts.push(max_pt.0);
                    vs.push(max_pt.1);
                }
            } else {
                ts.push(max_pt.0);
                vs.push(max_pt.1);
                ts.push(min_pt.0);
                vs.push(min_pt.1);
            }
        }
        (ts, vs)
    }
}

#[derive(Default)]
pub struct PlotStore {
    series: Vec<SeriesBuffer>,
    latest_time_sec: f64,
}

impl PlotStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_series(&mut self, def: PlotSeriesDef) -> Result<Vec<PlotSeriesDef>, String> {
        if self.series.len() >= MAX_SERIES {
            return Err(format!("最多同时订阅 {MAX_SERIES} 条曲线"));
        }
        if let Some(existing) = self.series.iter_mut().find(|s| s.def.series_id == def.series_id) {
            existing.def = def;
        } else {
            self.series.push(SeriesBuffer::new(def));
        }
        Ok(self.list_defs())
    }

    /// Registers a series and populates its full waveform directly from an `OfflineLogStore`.
    /// Preserves min/max peaks if the log exceeds `MAX_POINTS_PER_SERIES`.
    pub fn ingest_offline_series(
        &mut self,
        def: PlotSeriesDef,
        offline: &OfflineLogStore,
        dbc: &DbcManager,
    ) -> Result<Vec<PlotSeriesDef>, String> {
        let series_id = def.series_id.clone();
        self.add_series(def.clone())?;

        let mut samples: Vec<(f64, f64)> = Vec::new();
        offline.for_each_matching_frame(def.channel, def.msg_id, def.is_extended, |t, ch, payload| {
            let val = match &def.source {
                PlotSource::DbcSignal { signal_name } => {
                    dbc.decode_signal_value(ch, def.msg_id, def.is_extended, signal_name, payload)
                }
                PlotSource::RawBits(spec) => Some(decode_raw_spec(payload, *spec)),
            };
            if let Some(v) = val
                && v.is_finite()
            {
                samples.push((t, v));
            }
        });

        let Some(buf) = self.series.iter_mut().find(|s| s.def.series_id == series_id) else {
            return Ok(self.list_defs());
        };
        buf.clear_data();

        if samples.len() <= MAX_POINTS_PER_SERIES {
            for (t, v) in samples {
                buf.push(t, v);
                if t > self.latest_time_sec {
                    self.latest_time_sec = t;
                }
            }
        } else {
            let buckets = MAX_POINTS_PER_SERIES / 2;
            let bucket_size = samples.len() as f64 / buckets as f64;
            for b in 0..buckets {
                let start = (b as f64 * bucket_size) as usize;
                let end = (((b + 1) as f64 * bucket_size) as usize).min(samples.len());
                if start >= end {
                    continue;
                }
                let mut min_pt = samples[start];
                let mut max_pt = samples[start];
                for &pt in &samples[start + 1..end] {
                    if pt.1 < min_pt.1 {
                        min_pt = pt;
                    }
                    if pt.1 > max_pt.1 {
                        max_pt = pt;
                    }
                }
                let ordered = if min_pt.0 <= max_pt.0 {
                    [min_pt, max_pt]
                } else {
                    [max_pt, min_pt]
                };
                buf.push(ordered[0].0, ordered[0].1);
                if ordered[1] != ordered[0] {
                    buf.push(ordered[1].0, ordered[1].1);
                }
                let t_max = ordered[0].0.max(ordered[1].0);
                if t_max > self.latest_time_sec {
                    self.latest_time_sec = t_max;
                }
            }
        }
        Ok(self.list_defs())
    }

    pub fn remove_series(&mut self, series_id: &str) -> Vec<PlotSeriesDef> {
        self.series.retain(|s| s.def.series_id != series_id);
        self.list_defs()
    }

    pub fn list_defs(&self) -> Vec<PlotSeriesDef> {
        self.series.iter().map(|s| s.def.clone()).collect()
    }

    pub fn clear_data(&mut self) {
        self.latest_time_sec = 0.0;
        for s in &mut self.series {
            s.clear_data();
        }
    }

    pub fn ingest_frame(&mut self, frame: &CanFrame, dbc: &DbcManager) {
        if self.series.is_empty() {
            return;
        }
        let t = frame.timestamp_us as f64 / 1_000_000.0;
        if t > self.latest_time_sec {
            self.latest_time_sec = t;
        }
        let payload = frame.payload();
        for s in &mut self.series {
            if let Some(ch) = s.def.channel
                && ch != frame.channel
            {
                continue;
            }
            if s.def.msg_id != frame.id || s.def.is_extended != frame.is_extended {
                continue;
            }
            let val = match &s.def.source {
                PlotSource::DbcSignal { signal_name } => {
                    dbc.decode_signal_value(frame.channel, frame.id, frame.is_extended, signal_name, payload)
                }
                PlotSource::RawBits(spec) => Some(decode_raw_spec(payload, *spec)),
            };
            if let Some(v) = val {
                s.push(t, v);
            }
        }
    }

    pub fn snapshot(&self, window_sec: f64, max_points: usize) -> PlotSnapshotDto {
        let min_time = if window_sec > 0.0 {
            (self.latest_time_sec - window_sec).max(0.0)
        } else {
            0.0
        };
        let clamped = max_points.clamp(100, 4000);
        let series = self
            .series
            .iter()
            .map(|s| {
                let (times, values) = s.slice_downsampled(min_time, clamped);
                PlotSeriesDataDto {
                    def: s.def.clone(),
                    times,
                    values,
                    count: s.count,
                    min: if s.count > 0 { Some(s.min) } else { None },
                    max: if s.count > 0 { Some(s.max) } else { None },
                    avg: if s.count > 0 {
                        Some(s.sum / s.count as f64)
                    } else {
                        None
                    },
                    latest: s.latest,
                }
            })
            .collect();
        PlotSnapshotDto {
            latest_time_sec: self.latest_time_sec,
            series,
        }
    }

    pub fn export_csv(&self) -> String {
        let mut out = String::from("series,time_s,value,unit\n");
        for s in &self.series {
            for &(t, v) in &s.points {
                use std::fmt::Write as _;
                let _ = writeln!(out, "{},{t:.6},{v:.6},{}", s.def.label, s.def.unit);
            }
        }
        out
    }
}
