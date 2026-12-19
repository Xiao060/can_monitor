use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use can_monitor_core::store::FrameStore;
use can_monitor_core::CanFrame;
use can_monitor_dbc::DbcManager;
use can_monitor_log::{LogFormat, load_log_file, load_log_from_text};

use crate::plotting::PlotStore;
use crate::proto_hub::ProtoHub;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayStatusDto {
    pub loaded: bool,
    pub path: Option<String>,
    pub format: Option<LogFormat>,
    pub total_frames: usize,
    pub current_index: usize,
    pub duration_sec: f64,
    pub playing: bool,
    pub speed: f64,
    pub loop_enabled: bool,
    pub send_to_bus: bool,
    pub last_error: Option<String>,
}

struct ReplayShared {
    playing: AtomicBool,
    stop_flag: AtomicBool,
    current_index: AtomicUsize,
    speed: Mutex<f64>,
    loop_enabled: AtomicBool,
    send_to_bus: AtomicBool,
    last_error: Mutex<Option<String>>,
}

pub struct ReplayEngine {
    frames: Arc<Vec<CanFrame>>,
    path: Option<String>,
    format: Option<LogFormat>,
    duration_sec: f64,
    shared: Arc<ReplayShared>,
    worker: Option<JoinHandle<()>>,
}

impl Default for ReplayEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayEngine {
    pub fn new() -> Self {
        Self {
            frames: Arc::new(Vec::new()),
            path: None,
            format: None,
            duration_sec: 0.0,
            shared: Arc::new(ReplayShared {
                playing: AtomicBool::new(false),
                stop_flag: AtomicBool::new(false),
                current_index: AtomicUsize::new(0),
                speed: Mutex::new(1.0),
                loop_enabled: AtomicBool::new(false),
                send_to_bus: AtomicBool::new(false),
                last_error: Mutex::new(None),
            }),
            worker: None,
        }
    }

    fn set_loaded(&mut self, path: String, format: LogFormat, frames: Vec<CanFrame>) -> Result<ReplayStatusDto, String> {
        self.stop_worker();
        if frames.is_empty() {
            return Err("日志文件中没有可解析的 CAN/CAN-FD 报文".into());
        }
        let first_ts = frames.first().map(|f| f.timestamp_us).unwrap_or(0);
        let last_ts = frames.last().map(|f| f.timestamp_us).unwrap_or(first_ts);
        self.duration_sec = last_ts.saturating_sub(first_ts) as f64 / 1_000_000.0;
        self.frames = Arc::new(frames);
        self.path = Some(path);
        self.format = Some(format);
        self.shared.current_index.store(0, Ordering::Release);
        *self.shared.last_error.lock().unwrap() = None;
        Ok(self.status())
    }

    pub fn load_file(&mut self, path: &str) -> Result<ReplayStatusDto, String> {
        let (fmt, frames) = load_log_file(Path::new(path))?;
        self.set_loaded(path.to_string(), fmt, frames)
    }

    pub fn load_text(&mut self, filename: &str, content: &str) -> Result<ReplayStatusDto, String> {
        let (fmt, frames) = load_log_from_text(filename, content)?;
        self.set_loaded(filename.to_string(), fmt, frames)
    }

    pub fn stop_worker(&mut self) {
        self.shared.playing.store(false, Ordering::Release);
        self.shared.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.shared.stop_flag.store(false, Ordering::Release);
    }

    pub fn pause(&mut self) -> ReplayStatusDto {
        self.shared.playing.store(false, Ordering::Release);
        self.status()
    }

    pub fn stop(&mut self) -> ReplayStatusDto {
        self.stop_worker();
        self.shared.current_index.store(0, Ordering::Release);
        self.status()
    }

    pub fn seek(&mut self, index: usize) -> ReplayStatusDto {
        let clamped = index.min(self.frames.len());
        self.shared.current_index.store(clamped, Ordering::Release);
        self.status()
    }

    pub fn set_options(&self, speed: f64, loop_enabled: bool, send_to_bus: bool) -> ReplayStatusDto {
        *self.shared.speed.lock().unwrap() = speed.clamp(0.0, 20.0);
        self.shared.loop_enabled.store(loop_enabled, Ordering::Relaxed);
        self.shared.send_to_bus.store(send_to_bus, Ordering::Relaxed);
        self.status()
    }

    pub fn step_one<F>(
        &mut self,
        store: &Arc<RwLock<FrameStore>>,
        dbc: &Arc<RwLock<DbcManager>>,
        plot: &Arc<RwLock<PlotStore>>,
        proto: &Arc<ProtoHub>,
        mut bus_send: F,
    ) -> Result<ReplayStatusDto, String>
    where
        F: FnMut(CanFrame) -> Result<(), String>,
    {
        if self.frames.is_empty() {
            return Err("未加载回放文件".into());
        }
        self.shared.playing.store(false, Ordering::Release);
        let idx = self.shared.current_index.load(Ordering::Acquire);
        if idx >= self.frames.len() {
            return Ok(self.status());
        }
        let frame = self.frames[idx];
        if self.shared.send_to_bus.load(Ordering::Relaxed) {
            bus_send(frame)?;
        } else {
            proto.observe(&frame);
            let dbc_guard = dbc.read().unwrap();
            plot.write().unwrap().ingest_frame(&frame, &dbc_guard);
            store.write().unwrap().push(frame);
        }
        self.shared.current_index.store(idx + 1, Ordering::Release);
        Ok(self.status())
    }

    /// Starts timed (or instant when speed == 0) replay in a dedicated background thread.
    pub fn start<F>(
        &mut self,
        store: Arc<RwLock<FrameStore>>,
        dbc: Arc<RwLock<DbcManager>>,
        plot: Arc<RwLock<PlotStore>>,
        proto: Arc<ProtoHub>,
        bus_send: F,
    ) -> Result<ReplayStatusDto, String>
    where
        F: Fn(CanFrame) -> Result<(), String> + Send + 'static,
    {
        if self.frames.is_empty() {
            return Err("请先加载 .asc / .csv / .zlog 日志文件".into());
        }
        self.stop_worker();
        if self.shared.current_index.load(Ordering::Acquire) >= self.frames.len() {
            self.shared.current_index.store(0, Ordering::Release);
        }
        *self.shared.last_error.lock().unwrap() = None;
        self.shared.playing.store(true, Ordering::Release);

        let frames = Arc::clone(&self.frames);
        let shared = Arc::clone(&self.shared);

        let handle = thread::spawn(move || {
            let mut prev_ts: Option<u64> = None;
            while !shared.stop_flag.load(Ordering::Acquire) {
                if !shared.playing.load(Ordering::Acquire) {
                    prev_ts = None;
                    thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let idx = shared.current_index.load(Ordering::Acquire);
                if idx >= frames.len() {
                    if shared.loop_enabled.load(Ordering::Relaxed) {
                        shared.current_index.store(0, Ordering::Release);
                        prev_ts = None;
                        continue;
                    } else {
                        shared.playing.store(false, Ordering::Release);
                        break;
                    }
                }
                let frame = frames[idx];
                let speed = *shared.speed.lock().unwrap();
                let to_bus = shared.send_to_bus.load(Ordering::Relaxed);

                if speed > 0.0
                    && let Some(pts) = prev_ts
                {
                    let delta_us = frame.timestamp_us.saturating_sub(pts);
                    let wait_us = (delta_us as f64 / speed).min(5_000_000.0) as u64;
                    if wait_us >= 1000 {
                        let deadline = Instant::now() + Duration::from_micros(wait_us);
                        while Instant::now() < deadline
                            && !shared.stop_flag.load(Ordering::Acquire)
                            && shared.playing.load(Ordering::Acquire)
                        {
                            let rem = deadline.saturating_duration_since(Instant::now());
                            thread::sleep(rem.min(Duration::from_millis(15)));
                        }
                    } else if wait_us > 50 {
                        thread::sleep(Duration::from_micros(wait_us));
                    }
                }
                if shared.stop_flag.load(Ordering::Acquire)
                    || !shared.playing.load(Ordering::Acquire)
                {
                    continue;
                }

                prev_ts = Some(frame.timestamp_us);
                if to_bus {
                    if let Err(e) = bus_send(frame) {
                        *shared.last_error.lock().unwrap() = Some(e);
                        shared.playing.store(false, Ordering::Release);
                        break;
                    }
                } else {
                    proto.observe(&frame);
                    let dbc_guard = dbc.read().unwrap();
                    plot.write().unwrap().ingest_frame(&frame, &dbc_guard);
                    store.write().unwrap().push(frame);
                }
                shared.current_index.store(idx + 1, Ordering::Release);
            }
        });

        self.worker = Some(handle);
        Ok(self.status())
    }

    pub fn status(&self) -> ReplayStatusDto {
        ReplayStatusDto {
            loaded: !self.frames.is_empty(),
            path: self.path.clone(),
            format: self.format,
            total_frames: self.frames.len(),
            current_index: self.shared.current_index.load(Ordering::Acquire),
            duration_sec: self.duration_sec,
            playing: self.shared.playing.load(Ordering::Acquire),
            speed: *self.shared.speed.lock().unwrap(),
            loop_enabled: self.shared.loop_enabled.load(Ordering::Relaxed),
            send_to_bus: self.shared.send_to_bus.load(Ordering::Relaxed),
            last_error: self.shared.last_error.lock().unwrap().clone(),
        }
    }
}

impl Drop for ReplayEngine {
    fn drop(&mut self) {
        self.stop_worker();
    }
}
