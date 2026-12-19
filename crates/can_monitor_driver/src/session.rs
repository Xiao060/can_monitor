use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use can_monitor_core::store::{
    ActiveIdStat, ChannelFrameBreakdown, DEFAULT_MAX_FRAMES, FrameStore,
};
use can_monitor_core::{
    ArbBaud, BusState, CanChannelConfig, CanFrame, DataBaud, DeviceInfo, DeviceKind,
    FrameDirection, HardwareFilter, MAX_HW_FILTERS_PER_CHANNEL, SystemControl,
};
use can_monitor_dbc::DbcManager;
use can_monitor_log::{LogFormat, RecorderStatusDto, StreamRecorder};

use crate::h7tool::{H7TOOL_PREFIX, H7ToolDevice, H7ToolEvent, scan_h7tool_devices};
use crate::pcan_win::{PCAN_PREFIX, PcanChannel, PcanDeviceInfo, scan_pcan_devices};
use crate::plotting::PlotStore;
use crate::proto_hub::ProtoHub;
#[cfg(target_os = "linux")]
use crate::socketcan::{
    SocketCanEvent, SocketCanSocket, bring_up_socketcan_interface, inspect_socketcan_device,
    query_iface_bitrate_and_up,
};
use crate::socketcan::{SOCKETCAN_PREFIX, SocketCanDeviceInfo, scan_socketcan_devices};
use crate::tsmaster::{TSMASTER_PREFIX, TsMasterDevice, TsMasterEvent, scan_tsmaster_devices};
use crate::{DriverError, WireEvent, ZqwlPort, scan_zqwl_devices};

pub const MOCK_PORT_ID: &str = "mock://virtual-200u";
pub const MAX_CHANNELS: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceEntry {
    pub port_name: String,
    pub label: String,
    pub vid: u16,
    pub pid: u16,
    pub kind: DeviceKind,
    pub channel_count: u8,
    pub supports_fd: bool,
    pub usb_serial: Option<String>,
    pub is_mock: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelLiveStatus {
    pub channel: u8,
    pub enabled: bool,
    pub bus_state: BusState,
    pub arb_kbps: u32,
    pub data_kbps: u32,
    pub tx_fps: u32,
    pub rx_fps: u32,
    pub bus_load_pct: f32,
    pub tec: u8,
    pub rec: u8,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusLoadSample {
    pub elapsed_sec: f32,
    pub can0_load_pct: f32,
    pub can1_load_pct: f32,
    pub can0_fps: u32,
    pub can1_fps: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSnapshotDto {
    pub channels: Vec<ChannelLiveStatus>,
    pub breakdown: Vec<ChannelFrameBreakdown>,
    pub load_history: Vec<BusLoadSample>,
    pub top_ids: Vec<ActiveIdStat>,
    pub dropped_bytes: u64,
    pub heartbeat_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatusDto {
    pub connected: bool,
    pub running: bool,
    pub is_mock: bool,
    pub port_name: Option<String>,
    pub device_info: Option<DeviceInfo>,
    pub hw_serial: Option<String>,
    pub channel_count: u8,
    pub supports_fd: bool,
    pub channel_configs: Vec<CanChannelConfig>,
    pub channels: Vec<ChannelLiveStatus>,
    pub total_stored: usize,
    pub total_rx: u64,
    pub total_tx: u64,
    pub dropped_bytes: u64,
    pub heartbeat_count: u64,
    pub mock_traffic_fps: u32,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartChannelsRequest {
    pub channels: Vec<CanChannelConfig>,
    pub enabled: Vec<bool>,
    pub save_to_flash: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DataRule {
    #[default]
    Static,
    IncrementByte {
        #[serde(rename = "byteIndex")]
        byte_index: u8,
    },
    IncrementU32Be {
        offset: u8,
    },
    Random,
}

fn mutate_payload(frame: &mut CanFrame, rule: DataRule, step: u32, rng: &mut u64) {
    let n = (frame.len as usize).min(64);
    if n == 0 || frame.is_remote {
        return;
    }
    match rule {
        DataRule::Static => {}
        DataRule::IncrementByte { byte_index } => {
            let idx = byte_index as usize;
            if idx < n && step > 0 {
                frame.data[idx] = frame.data[idx].wrapping_add(1);
            }
        }
        DataRule::IncrementU32Be { offset } => {
            let off = offset as usize;
            if off + 4 <= n && step > 0 {
                let cur = u32::from_be_bytes([
                    frame.data[off],
                    frame.data[off + 1],
                    frame.data[off + 2],
                    frame.data[off + 3],
                ]);
                frame.data[off..off + 4].copy_from_slice(&cur.wrapping_add(1).to_be_bytes());
            }
        }
        DataRule::Random => {
            for b in &mut frame.data[..n] {
                // xorshift64*
                let mut x = *rng;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                *rng = x;
                *b = ((x.wrapping_mul(0x2545_F491_4F6C_DD1D)) >> 56) as u8;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendFrameRequest {
    pub channel: u8,
    pub id: u32,
    pub is_extended: bool,
    pub is_remote: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub single_shot: bool,
    pub data: Vec<u8>,
    pub count: u32,
    pub interval_ms: u32,
    #[serde(default)]
    pub data_rule: DataRule,
}

impl SendFrameRequest {
    pub fn to_can_frame(&self) -> Result<CanFrame, String> {
        let mut f = CanFrame::new(self.channel, self.id, &self.data).map_err(|e| e.to_string())?;
        f.is_extended = self.is_extended;
        f.is_remote = self.is_remote;
        f.is_fd = self.is_fd || self.data.len() > 8;
        f.is_brs = f.is_fd && self.is_brs;
        f.single_shot = self.single_shot;
        f.direction = FrameDirection::Tx;
        Ok(f)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodicTxTask {
    pub task_id: String,
    pub name: String,
    pub enabled: bool,
    pub period_ms: u32,
    pub channel: u8,
    pub id: u32,
    pub is_extended: bool,
    pub is_remote: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub single_shot: bool,
    pub data: Vec<u8>,
    #[serde(default)]
    pub data_rule: DataRule,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerRule {
    pub rule_id: String,
    pub name: String,
    pub enabled: bool,
    pub rx_channel: u8,
    pub rx_id: u32,
    pub rx_id_mask: u32,
    #[serde(default)]
    pub rx_data_prefix: Vec<u8>,
    pub reply_channel: u8,
    pub reply_id: u32,
    pub reply_is_extended: bool,
    pub reply_is_fd: bool,
    pub reply_is_brs: bool,
    pub reply_data: Vec<u8>,
    #[serde(default)]
    pub delay_ms: u32,
    #[serde(default)]
    pub hit_count: u64,
}

impl TriggerRule {
    fn matches_rx(&self, f: &CanFrame) -> bool {
        if !self.enabled || f.direction != FrameDirection::Rx || f.channel != self.rx_channel {
            return false;
        }
        if (f.id & self.rx_id_mask) != (self.rx_id & self.rx_id_mask) {
            return false;
        }
        if !self.rx_data_prefix.is_empty() {
            let p = f.payload();
            if p.len() < self.rx_data_prefix.len()
                || &p[..self.rx_data_prefix.len()] != self.rx_data_prefix.as_slice()
            {
                return false;
            }
        }
        true
    }

    fn build_reply_frame(&self) -> Option<CanFrame> {
        let mut f = CanFrame::new(self.reply_channel, self.reply_id, &self.reply_data).ok()?;
        f.is_extended = self.reply_is_extended;
        f.is_fd = self.reply_is_fd || self.reply_data.len() > 8;
        f.is_brs = f.is_fd && self.reply_is_brs;
        f.direction = FrameDirection::Tx;
        Some(f)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HwFilterConfigDto {
    pub channel: u8,
    pub master_enable: bool,
    pub filters: Vec<HardwareFilter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaudDetectResult {
    pub channel: u8,
    pub found: bool,
    pub arb_baud: Option<ArbBaud>,
    pub arb_kbps: Option<u32>,
    pub rx_frames: u32,
    pub tested_kbps: Vec<u32>,
}

#[derive(Debug)]
struct LiveStats {
    connected: bool,
    running: bool,
    channels: [ChannelLiveStatus; MAX_CHANNELS],
    dropped_bytes: u64,
    heartbeat_count: u64,
    last_error: Option<String>,
    session_start: Instant,
    win_start: Instant,
    win_rx: [u32; MAX_CHANNELS],
    win_tx: [u32; MAX_CHANNELS],
    win_airtime_us: [f64; MAX_CHANNELS],
    load_history: VecDeque<BusLoadSample>,
}

impl LiveStats {
    fn new(session_start: Instant) -> Self {
        Self {
            connected: false,
            running: false,
            channels: std::array::from_fn(|ch| ChannelLiveStatus {
                channel: ch as u8,
                enabled: false,
                bus_state: BusState::Normal,
                arb_kbps: 500,
                data_kbps: 2000,
                tx_fps: 0,
                rx_fps: 0,
                bus_load_pct: 0.0,
                tec: 0,
                rec: 0,
            }),
            dropped_bytes: 0,
            heartbeat_count: 0,
            last_error: None,
            session_start,
            win_start: Instant::now(),
            win_rx: [0; MAX_CHANNELS],
            win_tx: [0; MAX_CHANNELS],
            win_airtime_us: [0.0; MAX_CHANNELS],
            load_history: VecDeque::with_capacity(120),
        }
    }

    fn record_frame(&mut self, frame: &CanFrame) {
        let ch = frame.channel as usize;
        if ch < MAX_CHANNELS {
            let arb = self.channels[ch].arb_kbps;
            let data = self.channels[ch].data_kbps;
            match frame.direction {
                FrameDirection::Rx => self.win_rx[ch] += 1,
                FrameDirection::Tx => self.win_tx[ch] += 1,
            }
            self.win_airtime_us[ch] += frame.estimate_airtime_us(arb, data);
        }
        self.maybe_roll_window();
    }

    fn maybe_roll_window(&mut self) {
        let elapsed_s = self.win_start.elapsed().as_secs_f64();
        if elapsed_s >= 0.5 {
            for ch in 0..MAX_CHANNELS {
                self.channels[ch].rx_fps = (self.win_rx[ch] as f64 / elapsed_s).round() as u32;
                self.channels[ch].tx_fps = (self.win_tx[ch] as f64 / elapsed_s).round() as u32;
                let load = (self.win_airtime_us[ch] / (elapsed_s * 1_000_000.0)) * 100.0;
                self.channels[ch].bus_load_pct = load.clamp(0.0, 100.0) as f32;
                self.win_rx[ch] = 0;
                self.win_tx[ch] = 0;
                self.win_airtime_us[ch] = 0.0;
            }
            if self.running {
                if self.load_history.len() >= 120 {
                    self.load_history.pop_front();
                }
                self.load_history.push_back(BusLoadSample {
                    elapsed_sec: self.session_start.elapsed().as_secs_f32(),
                    can0_load_pct: self.channels[0].bus_load_pct,
                    can1_load_pct: self.channels[1].bus_load_pct,
                    can0_fps: self.channels[0].tx_fps + self.channels[0].rx_fps,
                    can1_fps: self.channels[1].tx_fps + self.channels[1].rx_fps,
                });
            }
            self.win_start = Instant::now();
        }
    }
}

enum TxCmd {
    SendBurst {
        frame: CanFrame,
        count: u32,
        interval_ms: u32,
        data_rule: DataRule,
    },
    SendTriggerReply {
        frame: CanFrame,
        due: Instant,
    },
    SetPeriodic(Vec<PeriodicTxTask>),
}

enum ConnectedBackend {
    Real(ZqwlPort),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    SocketCan(SocketCanDeviceInfo),
    Pcan(PcanDeviceInfo),
    TsMaster(Arc<TsMasterDevice>),
    H7Tool(Arc<H7ToolDevice>),
    Mock,
}

struct RunningWorkers {
    stop_flag: Arc<AtomicBool>,
    tx_sender: Sender<TxCmd>,
    rx_handle: Option<JoinHandle<()>>,
    tx_handle: Option<JoinHandle<Option<ZqwlPort>>>,
}

fn default_hw_filters(channel: u8) -> Vec<HardwareFilter> {
    (0..MAX_HW_FILTERS_PER_CHANNEL)
        .map(|g| HardwareFilter {
            channel,
            group: g,
            enabled: false,
            is_extended: false,
            acceptance_id: 0,
            mask: 0x7FF,
        })
        .collect()
}

#[derive(Debug, Clone)]
struct SessionMeta {
    port_name: Option<String>,
    device_info: Option<DeviceInfo>,
    hw_serial: Option<String>,
    channel_count: u8,
    supports_fd: bool,
    channel_configs: [CanChannelConfig; MAX_CHANNELS],
}

/// Lock-free-from-serial-I/O handle for reading status & stats even while connect/autobaud runs.
#[derive(Clone)]
pub struct SessionReader {
    store: Arc<RwLock<FrameStore>>,
    stats: Arc<Mutex<LiveStats>>,
    meta: Arc<RwLock<SessionMeta>>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    mock_traffic_fps: Arc<AtomicU32>,
}

impl SessionReader {
    pub fn status(&self) -> SessionStatusDto {
        let mut st = self.stats.lock().unwrap();
        st.maybe_roll_window();
        let meta = self.meta.read().unwrap();
        let store = self.store.read().unwrap();
        let visible = (meta.channel_count as usize).clamp(2, MAX_CHANNELS);
        SessionStatusDto {
            connected: st.connected,
            running: st.running,
            is_mock: meta.port_name.as_deref() == Some(MOCK_PORT_ID),
            port_name: meta.port_name.clone(),
            device_info: meta.device_info.clone(),
            hw_serial: meta.hw_serial.clone(),
            channel_count: meta.channel_count,
            supports_fd: meta.supports_fd,
            channel_configs: meta.channel_configs[..visible].to_vec(),
            channels: st.channels[..visible].to_vec(),
            total_stored: store.len(),
            total_rx: store.total_rx,
            total_tx: store.total_tx,
            dropped_bytes: st.dropped_bytes,
            heartbeat_count: st.heartbeat_count,
            mock_traffic_fps: self.mock_traffic_fps.load(Ordering::Relaxed),
            last_error: st.last_error.clone(),
        }
    }

    pub fn stats_snapshot(&self) -> StatsSnapshotDto {
        let mut st = self.stats.lock().unwrap();
        st.maybe_roll_window();
        let meta = self.meta.read().unwrap();
        let store = self.store.read().unwrap();
        let visible = (meta.channel_count as usize).clamp(2, MAX_CHANNELS);
        StatsSnapshotDto {
            channels: st.channels[..visible].to_vec(),
            breakdown: store.breakdown()[..visible].to_vec(),
            load_history: st.load_history.iter().copied().collect(),
            top_ids: store.top_active_ids(24),
            dropped_bytes: st.dropped_bytes,
            heartbeat_count: st.heartbeat_count,
        }
    }

    pub fn clear_trace(&self) {
        self.store.write().unwrap().clear();
        self.stats.lock().unwrap().load_history.clear();
    }

    pub fn set_mock_traffic_fps(&self, fps: u32) {
        self.mock_traffic_fps.store(fps.min(50_000), Ordering::Relaxed);
    }

    pub fn start_recording(
        &self,
        path: String,
        format: LogFormat,
    ) -> Result<RecorderStatusDto, String> {
        let mut guard = self.recorder.lock().unwrap();
        if let Some(mut existing) = guard.take() {
            let _ = existing.stop();
        }
        let rec = StreamRecorder::start(PathBuf::from(path), format)?;
        let st = rec.status();
        *guard = Some(rec);
        Ok(st)
    }

    pub fn stop_recording(&self) -> RecorderStatusDto {
        let mut guard = self.recorder.lock().unwrap();
        if let Some(mut rec) = guard.take() {
            rec.stop()
        } else {
            RecorderStatusDto {
                active: false,
                path: None,
                format: None,
                frames_written: 0,
                dropped_frames: 0,
                bytes_written: 0,
                last_error: None,
            }
        }
    }

    pub fn recorder_status(&self) -> RecorderStatusDto {
        let guard = self.recorder.lock().unwrap();
        if let Some(rec) = guard.as_ref() {
            rec.status()
        } else {
            RecorderStatusDto {
                active: false,
                path: None,
                format: None,
                frames_written: 0,
                dropped_frames: 0,
                bytes_written: 0,
                last_error: None,
            }
        }
    }
}

pub struct CanSession {
    pub store: Arc<RwLock<FrameStore>>,
    pub dbc: Arc<RwLock<DbcManager>>,
    pub plot: Arc<RwLock<PlotStore>>,
    pub proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    meta: Arc<RwLock<SessionMeta>>,
    backend: Option<ConnectedBackend>,
    port_name: Option<String>,
    device_info: Option<DeviceInfo>,
    hw_serial: Option<String>,
    channel_count: u8,
    supports_fd: bool,
    channel_configs: [CanChannelConfig; MAX_CHANNELS],
    hw_filters: [Vec<HardwareFilter>; MAX_CHANNELS],
    workers: Option<RunningWorkers>,
    periodic_tasks: Vec<PeriodicTxTask>,
    trigger_rules: Arc<Mutex<Vec<TriggerRule>>>,
    mock_traffic_fps: Arc<AtomicU32>,
    session_start: Instant,
}

impl Default for CanSession {
    fn default() -> Self {
        Self::new()
    }
}

impl CanSession {
    pub fn new() -> Self {
        let now = Instant::now();
        let default_cfgs: [CanChannelConfig; MAX_CHANNELS] = std::array::from_fn(|ch| {
            CanChannelConfig::preset(ch as u8, ArbBaud::Kbps500, DataBaud::Kbps2000)
        });
        Self {
            store: Arc::new(RwLock::new(FrameStore::new(DEFAULT_MAX_FRAMES))),
            dbc: Arc::new(RwLock::new(DbcManager::new())),
            plot: Arc::new(RwLock::new(PlotStore::new())),
            proto: Arc::new(ProtoHub::new()),
            recorder: Arc::new(Mutex::new(None)),
            stats: Arc::new(Mutex::new(LiveStats::new(now))),
            meta: Arc::new(RwLock::new(SessionMeta {
                port_name: None,
                device_info: None,
                hw_serial: None,
                channel_count: 2,
                supports_fd: true,
                channel_configs: default_cfgs,
            })),
            backend: None,
            port_name: None,
            device_info: None,
            hw_serial: None,
            channel_count: 2,
            supports_fd: true,
            channel_configs: default_cfgs,
            hw_filters: std::array::from_fn(|ch| default_hw_filters(ch as u8)),
            workers: None,
            periodic_tasks: Vec::new(),
            trigger_rules: Arc::new(Mutex::new(Vec::new())),
            mock_traffic_fps: Arc::new(AtomicU32::new(0)),
            session_start: now,
        }
    }

    pub fn reader(&self) -> SessionReader {
        SessionReader {
            store: Arc::clone(&self.store),
            stats: Arc::clone(&self.stats),
            meta: Arc::clone(&self.meta),
            recorder: Arc::clone(&self.recorder),
            mock_traffic_fps: Arc::clone(&self.mock_traffic_fps),
        }
    }

    fn sync_meta(&self) {
        let mut m = self.meta.write().unwrap();
        m.port_name = self.port_name.clone();
        m.device_info = self.device_info.clone();
        m.hw_serial = self.hw_serial.clone();
        m.channel_count = self.channel_count;
        m.supports_fd = self.supports_fd;
        m.channel_configs = self.channel_configs;
    }

    pub fn list_devices() -> Vec<DeviceEntry> {
        let mut out = Vec::new();
        if let Ok(real) = scan_zqwl_devices() {
            for d in real {
                out.push(DeviceEntry {
                    label: format!("ZQWL {} ({})", d.kind.label(), d.port_name),
                    port_name: d.port_name,
                    vid: d.vid,
                    pid: d.pid,
                    kind: d.kind,
                    channel_count: d.kind.channel_count(),
                    supports_fd: d.kind.supports_fd(),
                    usb_serial: d.usb_serial,
                    is_mock: false,
                });
            }
        }
        for sc in scan_socketcan_devices() {
            out.push(DeviceEntry {
                port_name: sc.port_name,
                label: sc.label,
                vid: sc.vid,
                pid: sc.pid,
                kind: sc.kind,
                channel_count: 1,
                supports_fd: sc.supports_fd,
                usb_serial: sc.serial,
                is_mock: false,
            });
        }
        for pc in scan_pcan_devices() {
            out.push(DeviceEntry {
                port_name: pc.port_name,
                label: pc.label,
                vid: pc.vid,
                pid: pc.pid,
                kind: pc.kind,
                channel_count: 1,
                supports_fd: pc.supports_fd,
                usb_serial: None,
                is_mock: false,
            });
        }
        for ts in scan_tsmaster_devices() {
            out.push(DeviceEntry {
                port_name: ts.port_name,
                label: ts.label,
                vid: ts.vid,
                pid: ts.pid,
                kind: ts.kind,
                channel_count: ts.channel_count,
                supports_fd: ts.supports_fd,
                usb_serial: ts.serial,
                is_mock: false,
            });
        }
        for h7 in scan_h7tool_devices() {
            out.push(DeviceEntry {
                port_name: h7.port_name,
                label: h7.label,
                vid: h7.vid,
                pid: h7.pid,
                kind: h7.kind,
                channel_count: h7.channel_count,
                supports_fd: h7.supports_fd,
                usb_serial: h7.serial,
                is_mock: false,
            });
        }
        out.push(DeviceEntry {
            port_name: MOCK_PORT_ID.into(),
            label: "Mock Virtual CAN-FD 2ch (离线仿真/压测)".into(),
            vid: 0x3562,
            pid: 0x0100,
            kind: DeviceKind::CanFd2Ch,
            channel_count: 2,
            supports_fd: true,
            usb_serial: Some("MOCK-200U".into()),
            is_mock: true,
        });
        out
    }

    pub fn connect(&mut self, port_name: &str) -> Result<SessionStatusDto, String> {
        self.disconnect();
        self.session_start = Instant::now();

        if port_name == MOCK_PORT_ID {
            self.backend = Some(ConnectedBackend::Mock);
            self.port_name = Some(MOCK_PORT_ID.into());
            self.device_info = Some(DeviceInfo {
                model: "UCANFD-200U (Mock)".into(),
                firmware: "V2.3-SIM".into(),
            });
            self.hw_serial = Some("AA BB CC DD 00 00 02 00".into());
            self.channel_count = 2;
            self.supports_fd = true;
            let mut st = self.stats.lock().unwrap();
            *st = LiveStats::new(self.session_start);
            st.connected = true;
            drop(st);
            self.sync_meta();
            return Ok(self.status());
        }

        if let Some(iface) = port_name.strip_prefix(SOCKETCAN_PREFIX) {
            #[cfg(target_os = "linux")]
            {
                let info = inspect_socketcan_device(iface).ok_or_else(|| {
                    format!(
                        "未找到 Linux SocketCAN 接口 '{iface}'（请确认 PEAK/SocketCAN 分析仪已插入）"
                    )
                })?;
                let (_is_up, cur_arb_bps, cur_data_bps) = query_iface_bitrate_and_up(iface);
                if let Some(bps) = cur_arb_bps
                    && let Some(preset) = ArbBaud::from_kbps(bps / 1000)
                {
                    self.channel_configs[0].use_custom_baud = false;
                    self.channel_configs[0].arb_baud = preset;
                }
                if let Some(dbps) = cur_data_bps
                    && let Some(preset) = DataBaud::from_kbps(dbps / 1000)
                {
                    self.channel_configs[0].data_baud = preset;
                }
                self.device_info = Some(DeviceInfo {
                    model: info.model.clone(),
                    firmware: format!("Linux {} ({})", info.driver, info.iface),
                });
                self.hw_serial = info.serial.clone().or_else(|| {
                    if info.vid != 0 {
                        Some(format!("USB {:04X}:{:04X}", info.vid, info.pid))
                    } else {
                        Some(info.iface.clone())
                    }
                });
                self.channel_count = 1;
                self.supports_fd = info.supports_fd;
                self.port_name = Some(port_name.into());
                self.backend = Some(ConnectedBackend::SocketCan(info));
                self.sync_meta();

                let mut st = self.stats.lock().unwrap();
                *st = LiveStats::new(self.session_start);
                st.connected = true;
                st.channels[0].arb_kbps = self.channel_configs[0].effective_arb_kbps();
                st.channels[0].data_kbps = self.channel_configs[0].effective_data_kbps();
                drop(st);
                return Ok(self.status());
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = iface;
                return Err("socketcan:// 后端仅支持 Linux 平台".into());
            }
        }

        if port_name.starts_with(PCAN_PREFIX) {
            let info = scan_pcan_devices()
                .into_iter()
                .find(|d| d.port_name.eq_ignore_ascii_case(port_name))
                .unwrap_or(PcanDeviceInfo {
                    channel_id: 0x51,
                    port_name: port_name.to_string(),
                    label: format!("PEAK PCAN-USB ({port_name})"),
                    model: format!("PEAK PCAN-USB ({port_name})"),
                    vid: 0x0C72,
                    pid: 0x000C,
                    kind: DeviceKind::Can1Ch,
                    supports_fd: false,
                });
            // Probe open at default 500k and close immediately to confirm driver/hardware availability.
            let _probe = PcanChannel::open(&info.port_name, self.channel_configs[0].effective_arb_kbps())?;
            drop(_probe);

            self.device_info = Some(DeviceInfo {
                model: info.model.clone(),
                firmware: "PCAN-Basic DLL".into(),
            });
            self.hw_serial = Some(format!("USB {:04X}:{:04X}", info.vid, info.pid));
            self.channel_count = 1;
            self.supports_fd = info.supports_fd;
            self.port_name = Some(info.port_name.clone());
            self.backend = Some(ConnectedBackend::Pcan(info));
            self.sync_meta();

            let mut st = self.stats.lock().unwrap();
            *st = LiveStats::new(self.session_start);
            st.connected = true;
            st.channels[0].arb_kbps = self.channel_configs[0].effective_arb_kbps();
            st.channels[0].data_kbps = self.channel_configs[0].effective_data_kbps();
            drop(st);
            return Ok(self.status());
        }

        if port_name.starts_with(TSMASTER_PREFIX) {
            let dev = Arc::new(TsMasterDevice::open(port_name)?);
            let info = dev.info.clone();
            self.device_info = Some(DeviceInfo {
                model: info.model.clone(),
                firmware: dev.backend_label(),
            });
            self.hw_serial = info
                .serial
                .clone()
                .or_else(|| Some(format!("USB {:04X}:{:04X}", info.vid, info.pid)));
            self.channel_count = info.channel_count.clamp(1, MAX_CHANNELS as u8);
            self.supports_fd = info.supports_fd;
            self.port_name = Some(info.port_name.clone());
            self.backend = Some(ConnectedBackend::TsMaster(dev));
            self.sync_meta();

            let mut st = self.stats.lock().unwrap();
            *st = LiveStats::new(self.session_start);
            st.connected = true;
            for ch in 0..(self.channel_count as usize) {
                st.channels[ch].arb_kbps = self.channel_configs[ch].effective_arb_kbps();
                st.channels[ch].data_kbps = self.channel_configs[ch].effective_data_kbps();
            }
            drop(st);
            return Ok(self.status());
        }

        if port_name.starts_with(H7TOOL_PREFIX) {
            let dev = Arc::new(H7ToolDevice::open(port_name)?);
            let info = dev.info.clone();
            self.device_info = Some(DeviceInfo {
                model: info.model.clone(),
                firmware: dev.backend_label(),
            });
            self.hw_serial = info
                .serial
                .clone()
                .or_else(|| Some(format!("USB {:04X}:{:04X}", info.vid, info.pid)));
            self.channel_count = 1;
            self.supports_fd = info.supports_fd;
            self.port_name = Some(info.port_name.clone());
            self.backend = Some(ConnectedBackend::H7Tool(dev));
            self.sync_meta();

            let mut st = self.stats.lock().unwrap();
            *st = LiveStats::new(self.session_start);
            st.connected = true;
            st.channels[0].arb_kbps = self.channel_configs[0].effective_arb_kbps();
            st.channels[0].data_kbps = self.channel_configs[0].effective_data_kbps();
            drop(st);
            return Ok(self.status());
        }

        let mut port = ZqwlPort::open(port_name).map_err(|e| e.to_string())?;
        // Stop active channels first; if 0x32 fails with EndpointStalled, fail fast immediately.
        if let Err(e) = port.stop_all_channels() {
            if matches!(e, DriverError::EndpointStalled(_)) {
                return Err(e.to_string());
            }
            // Otherwise continue and verify with 0x40 in case firmware was already idle.
        }
        let info = port.read_device_info().map_err(|e| e.to_string())?;
        let sn = port.read_serial().map_err(|e| e.to_string())?;
        let (cfg0, _) = port.read_can_params(0).map_err(|e| e.to_string())?;
        let (cfg1, _) = port.read_can_params(1).map_err(|e| e.to_string())?;

        self.channel_configs[0] = cfg0;
        self.channel_configs[1] = cfg1;
        self.device_info = Some(info);
        self.hw_serial = Some(
            sn.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" "),
        );
        self.channel_count = 2;
        self.supports_fd = true;
        self.port_name = Some(port_name.into());
        self.backend = Some(ConnectedBackend::Real(port));
        self.sync_meta();

        let mut st = self.stats.lock().unwrap();
        *st = LiveStats::new(self.session_start);
        st.connected = true;
        st.channels[0].arb_kbps = cfg0.effective_arb_kbps();
        st.channels[0].data_kbps = cfg0.effective_data_kbps();
        st.channels[1].arb_kbps = cfg1.effective_arb_kbps();
        st.channels[1].data_kbps = cfg1.effective_data_kbps();
        drop(st);

        Ok(self.status())
    }

    pub fn disconnect(&mut self) {
        self.stop_channels();
        if let Some(ConnectedBackend::Real(mut port)) = self.backend.take() {
            let _ = port.stop_all_channels();
        }
        self.backend = None;
        self.port_name = None;
        self.device_info = None;
        self.hw_serial = None;
        self.sync_meta();
        self.mock_traffic_fps.store(0, Ordering::Relaxed);
        let mut st = self.stats.lock().unwrap();
        st.connected = false;
        st.running = false;
        for ch in &mut st.channels {
            ch.enabled = false;
            ch.tx_fps = 0;
            ch.rx_fps = 0;
            ch.bus_load_pct = 0.0;
        }
    }

    pub fn read_hw_filters(&mut self, channel: u8) -> Result<HwFilterConfigDto, String> {
        if channel as usize >= MAX_CHANNELS {
            return Err(format!("invalid channel (expected 0..={})", MAX_CHANNELS - 1));
        }
        if self.workers.is_some() {
            return Err("请先停止通道后再读取硬件滤波器".into());
        }
        match &mut self.backend {
            Some(ConnectedBackend::Real(port)) => {
                port.stop_all_channels().map_err(|e| e.to_string())?;
                let (cfg, _) = port.read_can_params(channel).map_err(|e| e.to_string())?;
                self.channel_configs[channel as usize].filter_master_enable =
                    cfg.filter_master_enable;
                let mut filters = Vec::with_capacity(MAX_HW_FILTERS_PER_CHANNEL as usize);
                for g in 0..MAX_HW_FILTERS_PER_CHANNEL {
                    let (flt, _) = port.read_filter(channel, g).map_err(|e| e.to_string())?;
                    filters.push(flt);
                }
                self.hw_filters[channel as usize] = filters.clone();
                Ok(HwFilterConfigDto {
                    channel,
                    master_enable: cfg.filter_master_enable,
                    filters,
                })
            }
            Some(
                ConnectedBackend::Mock
                | ConnectedBackend::SocketCan(_)
                | ConnectedBackend::Pcan(_)
                | ConnectedBackend::TsMaster(_)
                | ConnectedBackend::H7Tool(_),
            ) => Ok(HwFilterConfigDto {
                channel,
                master_enable: self.channel_configs[channel as usize].filter_master_enable,
                filters: self.hw_filters[channel as usize].clone(),
            }),
            None => Err("device is not connected".into()),
        }
    }

    /// Writes 14 hardware filter groups cleanly, packing enabled groups from index 0
    /// because ZQWL V1.05 firmware stops scanning filters at the first disabled group.
    pub fn apply_hw_filters(&mut self, cfg: HwFilterConfigDto) -> Result<HwFilterConfigDto, String> {
        if cfg.channel as usize >= MAX_CHANNELS {
            return Err(format!("invalid channel (expected 0..={})", MAX_CHANNELS - 1));
        }
        if self.workers.is_some() {
            return Err("请先停止通道后再写入硬件滤波器".into());
        }
        let ch = cfg.channel;
        let mut normalized = Vec::with_capacity(MAX_HW_FILTERS_PER_CHANNEL as usize);
        let enabled_only: Vec<HardwareFilter> = cfg
            .filters
            .into_iter()
            .filter(|f| f.enabled)
            .take(MAX_HW_FILTERS_PER_CHANNEL as usize)
            .collect();
        for g in 0..MAX_HW_FILTERS_PER_CHANNEL {
            if let Some(src) = enabled_only.get(g as usize) {
                normalized.push(HardwareFilter {
                    channel: ch,
                    group: g,
                    enabled: true,
                    is_extended: src.is_extended,
                    acceptance_id: src.acceptance_id,
                    mask: src.mask,
                });
            } else {
                normalized.push(HardwareFilter {
                    channel: ch,
                    group: g,
                    enabled: false,
                    is_extended: false,
                    acceptance_id: 0,
                    mask: 0x7FF,
                });
            }
        }

        let effective_master = cfg.master_enable && !enabled_only.is_empty();
        self.channel_configs[ch as usize].filter_master_enable = effective_master;
        self.hw_filters[ch as usize] = normalized.clone();

        match &mut self.backend {
            Some(ConnectedBackend::Real(port)) => {
                port.stop_all_channels().map_err(|e| e.to_string())?;
                port.write_can_params(&self.channel_configs[ch as usize])
                    .map_err(|e| e.to_string())?;
                for flt in &normalized {
                    port.write_filter(flt).map_err(|e| e.to_string())?;
                }
                Ok(HwFilterConfigDto {
                    channel: ch,
                    master_enable: effective_master,
                    filters: normalized,
                })
            }
            Some(
                ConnectedBackend::Mock
                | ConnectedBackend::SocketCan(_)
                | ConnectedBackend::Pcan(_)
                | ConnectedBackend::TsMaster(_)
                | ConnectedBackend::H7Tool(_),
            ) => Ok(HwFilterConfigDto {
                channel: ch,
                master_enable: effective_master,
                filters: normalized,
            }),
            None => Err("device is not connected".into()),
        }
    }

    pub fn detect_baudrate(
        &mut self,
        channel: u8,
        timeout_per_step_ms: u64,
    ) -> Result<BaudDetectResult, String> {
        if channel >= self.channel_count.max(1) || channel as usize >= MAX_CHANNELS {
            return Err(format!(
                "invalid channel CAN{channel} (device supports CAN0..CAN{})",
                self.channel_count.saturating_sub(1)
            ));
        }
        if self.workers.is_some() {
            return Err("请先停止通道后再执行波特率探测".into());
        }
        let candidates = [
            ArbBaud::Kbps1000,
            ArbBaud::Kbps500,
            ArbBaud::Kbps250,
            ArbBaud::Kbps125,
            ArbBaud::Kbps800,
            ArbBaud::Kbps200,
            ArbBaud::Kbps100,
            ArbBaud::Kbps50,
        ];
        let step_ms = timeout_per_step_ms.clamp(150, 2000);
        let mut tested = Vec::new();

        match &mut self.backend {
            Some(ConnectedBackend::Mock) => Ok(BaudDetectResult {
                channel,
                found: true,
                arb_baud: Some(ArbBaud::Kbps500),
                arb_kbps: Some(500),
                rx_frames: 12,
                tested_kbps: vec![1000, 500],
            }),
            Some(ConnectedBackend::Real(port)) => {
                port.stop_all_channels().map_err(|e| e.to_string())?;
                let mut events = Vec::with_capacity(64);
                for baud in candidates {
                    tested.push(baud.kbps());
                    let cfg = CanChannelConfig::preset(channel, baud, DataBaud::Kbps2000);
                    port.write_can_params(&cfg).map_err(|e| e.to_string())?;
                    let mut en = [false; 4];
                    en[channel as usize] = true;
                    port.set_system_control(&SystemControl {
                        save_to_flash: false,
                        reset: false,
                        channel_enable: en,
                    })
                    .map_err(|e| e.to_string())?;

                    let deadline = Instant::now() + Duration::from_millis(step_ms);
                    let mut rx_frames = 0u32;
                    let mut max_rec = 0u8;
                    while Instant::now() < deadline {
                        events.clear();
                        let _ = port.poll_events(&mut events);
                        for ev in &events {
                            match ev {
                                WireEvent::CanFrame(f) if f.channel == channel => {
                                    rx_frames += 1;
                                }
                                WireEvent::Heartbeat { heartbeat, .. } => {
                                    max_rec = max_rec.max(heartbeat.channels[channel as usize].rec);
                                }
                                _ => {}
                            }
                        }
                        if rx_frames >= 2 && max_rec == 0 {
                            break;
                        }
                    }
                    let _ = port.stop_all_channels();
                    if rx_frames > 0 && max_rec < 16 {
                        self.channel_configs[channel as usize].use_custom_baud = false;
                        self.channel_configs[channel as usize].arb_baud = baud;
                        return Ok(BaudDetectResult {
                            channel,
                            found: true,
                            arb_baud: Some(baud),
                            arb_kbps: Some(baud.kbps()),
                            rx_frames,
                            tested_kbps: tested,
                        });
                    }
                }
                Ok(BaudDetectResult {
                    channel,
                    found: false,
                    arb_baud: None,
                    arb_kbps: None,
                    rx_frames: 0,
                    tested_kbps: tested,
                })
            }
            Some(ConnectedBackend::SocketCan(info)) => {
                #[cfg(target_os = "linux")]
                {
                    if channel != 0 {
                        return Err("SocketCAN 单通道接口仅支持 CAN0".into());
                    }
                    let iface = info.iface.clone();
                    let is_virtual = info.is_virtual;
                    let supports_fd = info.supports_fd;
                    for baud in candidates {
                        tested.push(baud.kbps());
                        let data_bps = if supports_fd { Some(2_000_000) } else { None };
                        bring_up_socketcan_interface(&iface, baud.kbps() * 1000, data_bps, is_virtual)?;
                        let sock = SocketCanSocket::open(&iface, supports_fd, &[])?;
                        let deadline = Instant::now() + Duration::from_millis(step_ms);
                        let mut rx_frames = 0u32;
                        let mut had_error = false;
                        while Instant::now() < deadline {
                            match sock.poll_read(25, 0, 0) {
                                Ok(Some(SocketCanEvent::Frame(_))) => {
                                    rx_frames += 1;
                                    if rx_frames >= 2 && !had_error {
                                        break;
                                    }
                                }
                                Ok(Some(SocketCanEvent::BusError { bus_state, .. }))
                                    if bus_state != BusState::Normal =>
                                {
                                    had_error = true;
                                }
                                _ => {}
                            }
                        }
                        if rx_frames > 0 && !had_error {
                            self.channel_configs[0].use_custom_baud = false;
                            self.channel_configs[0].arb_baud = baud;
                            return Ok(BaudDetectResult {
                                channel: 0,
                                found: true,
                                arb_baud: Some(baud),
                                arb_kbps: Some(baud.kbps()),
                                rx_frames,
                                tested_kbps: tested,
                            });
                        }
                    }
                    Ok(BaudDetectResult {
                        channel: 0,
                        found: false,
                        arb_baud: None,
                        arb_kbps: None,
                        rx_frames: 0,
                        tested_kbps: tested,
                    })
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = info;
                    Err("socketcan:// 仅支持 Linux".into())
                }
            }
            Some(ConnectedBackend::Pcan(info)) => {
                if channel != 0 {
                    return Err("PCAN 单通道设备仅支持 CAN0".into());
                }
                let port_name = info.port_name.clone();
                for baud in candidates {
                    tested.push(baud.kbps());
                    let Ok(ch_handle) = PcanChannel::open(&port_name, baud.kbps()) else {
                        continue;
                    };
                    let deadline = Instant::now() + Duration::from_millis(step_ms);
                    let mut rx_frames = 0u32;
                    while Instant::now() < deadline {
                        if let Ok(Some(_)) = ch_handle.try_read(0) {
                            rx_frames += 1;
                            if rx_frames >= 2 {
                                break;
                            }
                        } else {
                            thread::sleep(Duration::from_millis(2));
                        }
                    }
                    let ok_bus = ch_handle.bus_state() == BusState::Normal;
                    drop(ch_handle);
                    if rx_frames > 0 && ok_bus {
                        self.channel_configs[0].use_custom_baud = false;
                        self.channel_configs[0].arb_baud = baud;
                        return Ok(BaudDetectResult {
                            channel: 0,
                            found: true,
                            arb_baud: Some(baud),
                            arb_kbps: Some(baud.kbps()),
                            rx_frames,
                            tested_kbps: tested,
                        });
                    }
                }
                Ok(BaudDetectResult {
                    channel: 0,
                    found: false,
                    arb_baud: None,
                    arb_kbps: None,
                    rx_frames: 0,
                    tested_kbps: tested,
                })
            }
            Some(ConnectedBackend::TsMaster(dev)) => {
                let mut enabled_mask = [false; MAX_CHANNELS];
                enabled_mask[channel as usize] = true;
                let mut events = Vec::with_capacity(64);
                for baud in candidates {
                    tested.push(baud.kbps());
                    if dev
                        .configure_channel(
                            channel,
                            baud.kbps(),
                            2000,
                            true,
                            self.channel_configs[channel as usize].term_120_ohm,
                        )
                        .is_err()
                    {
                        continue;
                    }
                    let deadline = Instant::now() + Duration::from_millis(step_ms);
                    let mut rx_frames = 0u32;
                    let mut had_error = false;
                    while Instant::now() < deadline {
                        events.clear();
                        if dev.receive_batch(&enabled_mask, 0, &mut events).is_ok() {
                            for ev in &events {
                                match ev {
                                    TsMasterEvent::Frame(f) if f.channel == channel => {
                                        rx_frames += 1;
                                    }
                                    TsMasterEvent::BusError { channel: c, .. } if *c == channel => {
                                        had_error = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if rx_frames >= 2 && !had_error {
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                    if rx_frames > 0 && !had_error {
                        self.channel_configs[channel as usize].use_custom_baud = false;
                        self.channel_configs[channel as usize].arb_baud = baud;
                        return Ok(BaudDetectResult {
                            channel,
                            found: true,
                            arb_baud: Some(baud),
                            arb_kbps: Some(baud.kbps()),
                            rx_frames,
                            tested_kbps: tested,
                        });
                    }
                }
                Ok(BaudDetectResult {
                    channel,
                    found: false,
                    arb_baud: None,
                    arb_kbps: None,
                    rx_frames: 0,
                    tested_kbps: tested,
                })
            }
            Some(ConnectedBackend::H7Tool(dev)) => {
                if channel != 0 {
                    return Err("H7-TOOL 单通道设备仅支持 CAN0".into());
                }
                let mut events = Vec::with_capacity(64);
                for baud in candidates {
                    tested.push(baud.kbps());
                    let data_kbps = if baud.kbps() >= 500 { 2000 } else { baud.kbps() };
                    if dev.start_channel(baud.kbps(), data_kbps).is_err() {
                        continue;
                    }
                    let deadline = Instant::now() + Duration::from_millis(step_ms);
                    let mut rx_frames = 0u32;
                    let mut max_rec = 0u8;
                    while Instant::now() < deadline {
                        events.clear();
                        if dev.receive_batch(0, &mut events).is_ok() {
                            for ev in &events {
                                match ev {
                                    H7ToolEvent::Frame(_) => {
                                        rx_frames += 1;
                                    }
                                    H7ToolEvent::BusStatus { rec, .. } => {
                                        max_rec = max_rec.max(*rec);
                                    }
                                }
                            }
                        }
                        if rx_frames >= 2 && max_rec < 16 {
                            break;
                        }
                        thread::sleep(Duration::from_millis(4));
                    }
                    dev.stop_channel();
                    if rx_frames > 0 && max_rec < 16 {
                        self.channel_configs[0].use_custom_baud = false;
                        self.channel_configs[0].arb_baud = baud;
                        return Ok(BaudDetectResult {
                            channel: 0,
                            found: true,
                            arb_baud: Some(baud),
                            arb_kbps: Some(baud.kbps()),
                            rx_frames,
                            tested_kbps: tested,
                        });
                    }
                }
                Ok(BaudDetectResult {
                    channel: 0,
                    found: false,
                    arb_baud: None,
                    arb_kbps: None,
                    rx_frames: 0,
                    tested_kbps: tested,
                })
            }
            None => Err("device is not connected".into()),
        }
    }

    pub fn configure_and_start(
        &mut self,
        req: StartChannelsRequest,
    ) -> Result<SessionStatusDto, String> {
        if self.backend.is_none() && self.workers.is_none() {
            return Err("device is not connected".into());
        }
        self.stop_channels();

        for cfg in &req.channels {
            if (cfg.channel as usize) < MAX_CHANNELS {
                // Preserve hardware filter master enable unless caller explicitly sets it
                let prev_master = self.channel_configs[cfg.channel as usize].filter_master_enable;
                let mut next = *cfg;
                next.filter_master_enable = cfg.filter_master_enable || prev_master;
                self.channel_configs[cfg.channel as usize] = next;
            }
        }
        let max_ch = (self.channel_count as usize).clamp(1, MAX_CHANNELS);
        let mut eff_enabled = [false; MAX_CHANNELS];
        for ch in 0..max_ch {
            eff_enabled[ch] = req.enabled.get(ch).copied().unwrap_or(false);
        }
        if !eff_enabled[..max_ch].iter().any(|&v| v) {
            if max_ch == 1 {
                return Err("单通道设备请启用 CAN0 通道".into());
            }
            return Err(format!(
                "请至少启用一个 CAN 通道 (CAN0..CAN{})",
                max_ch - 1
            ));
        }

        let configs = self.channel_configs;
        self.sync_meta();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (tx_sender, tx_rx) = mpsc::channel::<TxCmd>();
        let store = Arc::clone(&self.store);
        let dbc = Arc::clone(&self.dbc);
        let plot = Arc::clone(&self.plot);
        let proto = Arc::clone(&self.proto);
        let recorder = Arc::clone(&self.recorder);
        let stats = Arc::clone(&self.stats);
        let triggers = Arc::clone(&self.trigger_rules);
        let initial_periodic = self.periodic_tasks.clone();
        let started_at = self.session_start;

        {
            let mut st = stats.lock().unwrap();
            st.last_error = None;
            st.running = true;
            st.win_start = Instant::now();
            st.win_rx = [0; MAX_CHANNELS];
            st.win_tx = [0; MAX_CHANNELS];
            st.win_airtime_us = [0.0; MAX_CHANNELS];
            for ch in 0..MAX_CHANNELS {
                st.channels[ch].enabled = eff_enabled[ch];
                st.channels[ch].arb_kbps = configs[ch].effective_arb_kbps();
                st.channels[ch].data_kbps = configs[ch].effective_data_kbps();
                st.channels[ch].bus_state = BusState::Normal;
                st.channels[ch].tec = 0;
                st.channels[ch].rec = 0;
            }
        }

        match self.backend.take() {
            Some(ConnectedBackend::Real(mut port)) => {
                if let Err(e) = configure_real_port(
                    &mut port,
                    &configs,
                    [eff_enabled[0], eff_enabled[1]],
                    req.save_to_flash,
                ) {
                    self.backend = Some(ConnectedBackend::Real(port));
                    self.stats.lock().unwrap().running = false;
                    return Err(e.to_string());
                }
                let rx_port = match port.try_clone() {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = port.stop_all_channels();
                        self.backend = Some(ConnectedBackend::Real(port));
                        self.stats.lock().unwrap().running = false;
                        return Err(e.to_string());
                    }
                };

                let stop_rx = Arc::clone(&stop_flag);
                let store_rx = Arc::clone(&store);
                let dbc_rx = Arc::clone(&dbc);
                let plot_rx = Arc::clone(&plot);
                let proto_rx = Arc::clone(&proto);
                let rec_rx = Arc::clone(&recorder);
                let stats_rx = Arc::clone(&stats);
                let trig_rx = Arc::clone(&triggers);
                let tx_for_triggers = tx_sender.clone();
                let rx_handle = thread::spawn(move || {
                    run_real_rx(
                        rx_port,
                        stop_rx,
                        store_rx,
                        dbc_rx,
                        plot_rx,
                        proto_rx,
                        rec_rx,
                        stats_rx,
                        trig_rx,
                        tx_for_triggers,
                        started_at,
                    );
                });

                let stop_tx = Arc::clone(&stop_flag);
                let store_tx = Arc::clone(&store);
                let dbc_tx = Arc::clone(&dbc);
                let plot_tx = Arc::clone(&plot);
                let proto_tx = Arc::clone(&proto);
                let rec_tx = Arc::clone(&recorder);
                let stats_tx = Arc::clone(&stats);
                let tx_handle = thread::spawn(move || {
                    let port = run_hw_tx(
                        port,
                        tx_rx,
                        stop_tx,
                        store_tx,
                        dbc_tx,
                        plot_tx,
                        proto_tx,
                        rec_tx,
                        stats_tx,
                        configs,
                        initial_periodic,
                        started_at,
                    );
                    Some(port)
                });

                self.workers = Some(RunningWorkers {
                    stop_flag,
                    tx_sender,
                    rx_handle: Some(rx_handle),
                    tx_handle: Some(tx_handle),
                });
            }
            Some(ConnectedBackend::SocketCan(info)) => {
                #[cfg(target_os = "linux")]
                {
                    let arb_bps = configs[0].effective_arb_kbps() * 1000;
                    let data_bps = if info.supports_fd {
                        Some(configs[0].effective_data_kbps() * 1000)
                    } else {
                        None
                    };
                    if let Err(e) =
                        bring_up_socketcan_interface(&info.iface, arb_bps, data_bps, info.is_virtual)
                    {
                        self.backend = Some(ConnectedBackend::SocketCan(info));
                        self.stats.lock().unwrap().running = false;
                        return Err(e);
                    }
                    let active_filters: Vec<HardwareFilter> = if configs[0].filter_master_enable {
                        self.hw_filters[0].clone()
                    } else {
                        Vec::new()
                    };
                    let sock = match SocketCanSocket::open(
                        &info.iface,
                        info.supports_fd,
                        &active_filters,
                    ) {
                        Ok(s) => Arc::new(s),
                        Err(e) => {
                            self.backend = Some(ConnectedBackend::SocketCan(info));
                            self.stats.lock().unwrap().running = false;
                            return Err(e);
                        }
                    };
                    self.backend = Some(ConnectedBackend::SocketCan(info));

                    let sock_rx = Arc::clone(&sock);
                    let stop_rx = Arc::clone(&stop_flag);
                    let store_rx = Arc::clone(&store);
                    let dbc_rx = Arc::clone(&dbc);
                    let plot_rx = Arc::clone(&plot);
                    let proto_rx = Arc::clone(&proto);
                    let rec_rx = Arc::clone(&recorder);
                    let stats_rx = Arc::clone(&stats);
                    let trig_rx = Arc::clone(&triggers);
                    let tx_for_triggers = tx_sender.clone();
                    let rx_handle = thread::spawn(move || {
                        run_socketcan_rx(
                            sock_rx,
                            stop_rx,
                            store_rx,
                            dbc_rx,
                            plot_rx,
                            proto_rx,
                            rec_rx,
                            stats_rx,
                            trig_rx,
                            tx_for_triggers,
                            started_at,
                        );
                    });

                    let stop_tx = Arc::clone(&stop_flag);
                    let store_tx = Arc::clone(&store);
                    let dbc_tx = Arc::clone(&dbc);
                    let plot_tx = Arc::clone(&plot);
                    let proto_tx = Arc::clone(&proto);
                    let rec_tx = Arc::clone(&recorder);
                    let stats_tx = Arc::clone(&stats);
                    let tx_handle = thread::spawn(move || {
                        let _ = run_hw_tx(
                            sock,
                            tx_rx,
                            stop_tx,
                            store_tx,
                            dbc_tx,
                            plot_tx,
                            proto_tx,
                            rec_tx,
                            stats_tx,
                            configs,
                            initial_periodic,
                            started_at,
                        );
                        None
                    });

                    self.workers = Some(RunningWorkers {
                        stop_flag,
                        tx_sender,
                        rx_handle: Some(rx_handle),
                        tx_handle: Some(tx_handle),
                    });
                }
                #[cfg(not(target_os = "linux"))]
                {
                    self.backend = Some(ConnectedBackend::SocketCan(info));
                    self.stats.lock().unwrap().running = false;
                    return Err("socketcan:// 仅支持 Linux 平台".into());
                }
            }
            Some(ConnectedBackend::Pcan(info)) => {
                let pcan = match PcanChannel::open(&info.port_name, configs[0].effective_arb_kbps())
                {
                    Ok(c) => Arc::new(c),
                    Err(e) => {
                        self.backend = Some(ConnectedBackend::Pcan(info));
                        self.stats.lock().unwrap().running = false;
                        return Err(e);
                    }
                };
                self.backend = Some(ConnectedBackend::Pcan(info));

                let pcan_rx = Arc::clone(&pcan);
                let stop_rx = Arc::clone(&stop_flag);
                let store_rx = Arc::clone(&store);
                let dbc_rx = Arc::clone(&dbc);
                let plot_rx = Arc::clone(&plot);
                let proto_rx = Arc::clone(&proto);
                let rec_rx = Arc::clone(&recorder);
                let stats_rx = Arc::clone(&stats);
                let trig_rx = Arc::clone(&triggers);
                let tx_for_triggers = tx_sender.clone();
                let rx_handle = thread::spawn(move || {
                    run_pcan_rx(
                        pcan_rx,
                        stop_rx,
                        store_rx,
                        dbc_rx,
                        plot_rx,
                        proto_rx,
                        rec_rx,
                        stats_rx,
                        trig_rx,
                        tx_for_triggers,
                        started_at,
                    );
                });

                let stop_tx = Arc::clone(&stop_flag);
                let store_tx = Arc::clone(&store);
                let dbc_tx = Arc::clone(&dbc);
                let plot_tx = Arc::clone(&plot);
                let proto_tx = Arc::clone(&proto);
                let rec_tx = Arc::clone(&recorder);
                let stats_tx = Arc::clone(&stats);
                let tx_handle = thread::spawn(move || {
                    let _ = run_hw_tx(
                        pcan,
                        tx_rx,
                        stop_tx,
                        store_tx,
                        dbc_tx,
                        plot_tx,
                        proto_tx,
                        rec_tx,
                        stats_tx,
                        configs,
                        initial_periodic,
                        started_at,
                    );
                    None
                });

                self.workers = Some(RunningWorkers {
                    stop_flag,
                    tx_sender,
                    rx_handle: Some(rx_handle),
                    tx_handle: Some(tx_handle),
                });
            }
            Some(ConnectedBackend::TsMaster(dev)) => {
                for ch in 0..max_ch {
                    if eff_enabled[ch] {
                        // TSMaster uses preset baudrate dropdowns; ignore any stale ZQWL custom timing flag.
                        let arb_kbps = configs[ch].arb_baud.kbps();
                        let data_kbps = configs[ch].data_baud.kbps();
                        if let Err(e) = dev.configure_channel(
                            ch as u8,
                            arb_kbps,
                            data_kbps,
                            false,
                            configs[ch].term_120_ohm,
                        ) {
                            self.backend = Some(ConnectedBackend::TsMaster(dev));
                            self.stats.lock().unwrap().running = false;
                            return Err(e);
                        }
                        let mut st = stats.lock().unwrap();
                        st.channels[ch].arb_kbps = arb_kbps;
                        st.channels[ch].data_kbps = data_kbps;
                    }
                }
                thread::sleep(Duration::from_millis(20));
                dev.clear_buffers(self.channel_count);
                self.backend = Some(ConnectedBackend::TsMaster(Arc::clone(&dev)));

                let dev_rx = Arc::clone(&dev);
                let stop_rx = Arc::clone(&stop_flag);
                let store_rx = Arc::clone(&store);
                let dbc_rx = Arc::clone(&dbc);
                let plot_rx = Arc::clone(&plot);
                let proto_rx = Arc::clone(&proto);
                let rec_rx = Arc::clone(&recorder);
                let stats_rx = Arc::clone(&stats);
                let trig_rx = Arc::clone(&triggers);
                let tx_for_triggers = tx_sender.clone();
                let rx_handle = thread::spawn(move || {
                    run_tsmaster_rx(
                        dev_rx,
                        eff_enabled,
                        stop_rx,
                        store_rx,
                        dbc_rx,
                        plot_rx,
                        proto_rx,
                        rec_rx,
                        stats_rx,
                        trig_rx,
                        tx_for_triggers,
                        started_at,
                    );
                });

                let stop_tx = Arc::clone(&stop_flag);
                let store_tx = Arc::clone(&store);
                let dbc_tx = Arc::clone(&dbc);
                let plot_tx = Arc::clone(&plot);
                let proto_tx = Arc::clone(&proto);
                let rec_tx = Arc::clone(&recorder);
                let stats_tx = Arc::clone(&stats);
                let tx_handle = thread::spawn(move || {
                    let _ = run_hw_tx(
                        dev,
                        tx_rx,
                        stop_tx,
                        store_tx,
                        dbc_tx,
                        plot_tx,
                        proto_tx,
                        rec_tx,
                        stats_tx,
                        configs,
                        initial_periodic,
                        started_at,
                    );
                    None
                });

                self.workers = Some(RunningWorkers {
                    stop_flag,
                    tx_sender,
                    rx_handle: Some(rx_handle),
                    tx_handle: Some(tx_handle),
                });
            }
            Some(ConnectedBackend::H7Tool(dev)) => {
                let arb_kbps = configs[0].arb_baud.kbps();
                let data_kbps = configs[0].data_baud.kbps();
                if let Err(e) = dev.start_channel(arb_kbps, data_kbps) {
                    self.backend = Some(ConnectedBackend::H7Tool(dev));
                    self.stats.lock().unwrap().running = false;
                    return Err(e);
                }
                {
                    let mut st = stats.lock().unwrap();
                    st.channels[0].arb_kbps = arb_kbps;
                    st.channels[0].data_kbps = data_kbps;
                }
                self.backend = Some(ConnectedBackend::H7Tool(Arc::clone(&dev)));

                let dev_rx = Arc::clone(&dev);
                let stop_rx = Arc::clone(&stop_flag);
                let store_rx = Arc::clone(&store);
                let dbc_rx = Arc::clone(&dbc);
                let plot_rx = Arc::clone(&plot);
                let proto_rx = Arc::clone(&proto);
                let rec_rx = Arc::clone(&recorder);
                let stats_rx = Arc::clone(&stats);
                let trig_rx = Arc::clone(&triggers);
                let tx_for_triggers = tx_sender.clone();
                let rx_handle = thread::spawn(move || {
                    run_h7tool_rx(
                        dev_rx,
                        stop_rx,
                        store_rx,
                        dbc_rx,
                        plot_rx,
                        proto_rx,
                        rec_rx,
                        stats_rx,
                        trig_rx,
                        tx_for_triggers,
                        started_at,
                    );
                });

                let stop_tx = Arc::clone(&stop_flag);
                let store_tx = Arc::clone(&store);
                let dbc_tx = Arc::clone(&dbc);
                let plot_tx = Arc::clone(&plot);
                let proto_tx = Arc::clone(&proto);
                let rec_tx = Arc::clone(&recorder);
                let stats_tx = Arc::clone(&stats);
                let tx_handle = thread::spawn(move || {
                    let _ = run_hw_tx(
                        dev,
                        tx_rx,
                        stop_tx,
                        store_tx,
                        dbc_tx,
                        plot_tx,
                        proto_tx,
                        rec_tx,
                        stats_tx,
                        configs,
                        initial_periodic,
                        started_at,
                    );
                    None
                });

                self.workers = Some(RunningWorkers {
                    stop_flag,
                    tx_sender,
                    rx_handle: Some(rx_handle),
                    tx_handle: Some(tx_handle),
                });
            }
            Some(ConnectedBackend::Mock) => {
                self.backend = Some(ConnectedBackend::Mock);
                let stop_rx = Arc::clone(&stop_flag);
                let store_rx = Arc::clone(&store);
                let dbc_rx = Arc::clone(&dbc);
                let plot_rx = Arc::clone(&plot);
                let proto_rx = Arc::clone(&proto);
                let rec_rx = Arc::clone(&recorder);
                let stats_rx = Arc::clone(&stats);
                let mock_fps = Arc::clone(&self.mock_traffic_fps);
                let enabled = [eff_enabled[0], eff_enabled[1]];
                let trig_gen = Arc::clone(&triggers);
                let tx_for_triggers = tx_sender.clone();
                let rx_handle = thread::spawn(move || {
                    run_mock_generator(
                        stop_rx,
                        store_rx,
                        dbc_rx,
                        plot_rx,
                        proto_rx,
                        rec_rx,
                        stats_rx,
                        mock_fps,
                        enabled,
                        trig_gen,
                        tx_for_triggers,
                        started_at,
                    );
                });

                let stop_tx = Arc::clone(&stop_flag);
                let store_tx = Arc::clone(&store);
                let dbc_tx = Arc::clone(&dbc);
                let plot_tx = Arc::clone(&plot);
                let proto_tx = Arc::clone(&proto);
                let rec_tx = Arc::clone(&recorder);
                let stats_tx = Arc::clone(&stats);
                let trig_tx = Arc::clone(&triggers);
                let tx_loopback_trig = tx_sender.clone();
                let tx_handle = thread::spawn(move || {
                    run_mock_tx(
                        tx_rx,
                        stop_tx,
                        store_tx,
                        dbc_tx,
                        plot_tx,
                        proto_tx,
                        rec_tx,
                        stats_tx,
                        enabled,
                        initial_periodic,
                        trig_tx,
                        tx_loopback_trig,
                        started_at,
                    );
                    None
                });

                self.workers = Some(RunningWorkers {
                    stop_flag,
                    tx_sender,
                    rx_handle: Some(rx_handle),
                    tx_handle: Some(tx_handle),
                });
            }
            None => return Err("device is not connected".into()),
        }

        Ok(self.status())
    }

    pub fn stop_channels(&mut self) {
        if let Some(mut w) = self.workers.take() {
            w.stop_flag.store(true, Ordering::Release);
            drop(w.tx_sender);
            if let Some(h) = w.rx_handle.take() {
                let _ = h.join();
            }
            if let Some(h) = w.tx_handle.take()
                && let Ok(Some(mut port)) = h.join()
            {
                let _ = port.stop_all_channels();
                self.backend = Some(ConnectedBackend::Real(port));
            }
        }
        if let Some(ConnectedBackend::TsMaster(ref dev)) = self.backend {
            dev.stop_channels(self.channel_count);
        }
        if let Some(ConnectedBackend::H7Tool(ref dev)) = self.backend {
            dev.stop_channel();
        }
        let mut st = self.stats.lock().unwrap();
        st.running = false;
        for ch in &mut st.channels {
            ch.enabled = false;
            ch.tx_fps = 0;
            ch.rx_fps = 0;
            ch.bus_load_pct = 0.0;
        }
    }

    fn validate_tx_capabilities(&self, frame: &CanFrame) -> Result<(), String> {
        if frame.channel >= self.channel_count.max(1) {
            return Err(format!(
                "当前设备共 {} 路通道，不支持在 CAN{} 上发送",
                self.channel_count, frame.channel
            ));
        }
        if !self.supports_fd && (frame.is_fd || frame.len > 8) {
            return Err(format!(
                "当前设备仅支持经典 CAN (≤8 字节)，无法发送 {}B CAN-FD 帧",
                frame.len
            ));
        }
        Ok(())
    }

    pub fn send_frame(&self, req: SendFrameRequest) -> Result<(), String> {
        let workers = self
            .workers
            .as_ref()
            .ok_or_else(|| "channels are not running".to_string())?;
        let frame = req.to_can_frame()?;
        self.validate_tx_capabilities(&frame)?;
        let count = req.count.clamp(1, 100_000);
        workers
            .tx_sender
            .send(TxCmd::SendBurst {
                frame,
                count,
                interval_ms: req.interval_ms,
                data_rule: req.data_rule,
            })
            .map_err(|_| "TX worker channel closed".to_string())
    }

    pub fn send_raw_frame(&self, frame: CanFrame) -> Result<(), String> {
        let workers = self
            .workers
            .as_ref()
            .ok_or_else(|| "通道未启动，无法回放到物理总线".to_string())?;
        self.validate_tx_capabilities(&frame)?;
        workers
            .tx_sender
            .send(TxCmd::SendBurst {
                frame,
                count: 1,
                interval_ms: 0,
                data_rule: DataRule::Static,
            })
            .map_err(|_| "TX worker channel closed".to_string())
    }

    pub fn start_recording(&self, path: String, format: LogFormat) -> Result<RecorderStatusDto, String> {
        self.reader().start_recording(path, format)
    }

    pub fn stop_recording(&self) -> RecorderStatusDto {
        self.reader().stop_recording()
    }

    pub fn recorder_status(&self) -> RecorderStatusDto {
        self.reader().recorder_status()
    }

    pub fn set_periodic_tasks(&mut self, tasks: Vec<PeriodicTxTask>) -> Result<(), String> {
        self.periodic_tasks = tasks.clone();
        if let Some(w) = &self.workers {
            w.tx_sender
                .send(TxCmd::SetPeriodic(tasks))
                .map_err(|_| "TX worker channel closed".to_string())?;
        }
        Ok(())
    }

    pub fn set_trigger_rules(&mut self, rules: Vec<TriggerRule>) {
        *self.trigger_rules.lock().unwrap() = rules;
    }

    pub fn get_trigger_rules(&self) -> Vec<TriggerRule> {
        self.trigger_rules.lock().unwrap().clone()
    }

    pub fn set_mock_traffic_fps(&self, fps: u32) {
        self.mock_traffic_fps.store(fps.min(50_000), Ordering::Relaxed);
    }

    pub fn clear_trace(&self) {
        self.store.write().unwrap().clear();
        self.stats.lock().unwrap().load_history.clear();
    }

    pub fn stats_snapshot(&self) -> StatsSnapshotDto {
        let mut st = self.stats.lock().unwrap();
        st.maybe_roll_window();
        let store = self.store.read().unwrap();
        let visible = (self.channel_count as usize).clamp(2, MAX_CHANNELS);
        StatsSnapshotDto {
            channels: st.channels[..visible].to_vec(),
            breakdown: store.breakdown()[..visible].to_vec(),
            load_history: st.load_history.iter().copied().collect(),
            top_ids: store.top_active_ids(24),
            dropped_bytes: st.dropped_bytes,
            heartbeat_count: st.heartbeat_count,
        }
    }

    pub fn status(&self) -> SessionStatusDto {
        let mut st = self.stats.lock().unwrap();
        st.maybe_roll_window();
        let store = self.store.read().unwrap();
        let visible = (self.channel_count as usize).clamp(2, MAX_CHANNELS);
        SessionStatusDto {
            connected: st.connected,
            running: st.running,
            is_mock: self.port_name.as_deref() == Some(MOCK_PORT_ID),
            port_name: self.port_name.clone(),
            device_info: self.device_info.clone(),
            hw_serial: self.hw_serial.clone(),
            channel_count: self.channel_count,
            supports_fd: self.supports_fd,
            channel_configs: self.channel_configs[..visible].to_vec(),
            channels: st.channels[..visible].to_vec(),
            total_stored: store.len(),
            total_rx: store.total_rx,
            total_tx: store.total_tx,
            dropped_bytes: st.dropped_bytes,
            heartbeat_count: st.heartbeat_count,
            mock_traffic_fps: self.mock_traffic_fps.load(Ordering::Relaxed),
            last_error: st.last_error.clone(),
        }
    }
}

impl Drop for CanSession {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn evaluate_triggers(
    frame: &CanFrame,
    triggers: &Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: &Sender<TxCmd>,
) {
    let mut guard = triggers.lock().unwrap();
    if guard.is_empty() {
        return;
    }
    let now = Instant::now();
    for rule in guard.iter_mut() {
        if rule.matches_rx(frame)
            && let Some(reply) = rule.build_reply_frame()
        {
            rule.hit_count += 1;
            let due = now + Duration::from_millis(rule.delay_ms as u64);
            let _ = tx_sender.send(TxCmd::SendTriggerReply { frame: reply, due });
        }
    }
}

fn configure_real_port(
    port: &mut ZqwlPort,
    configs: &[CanChannelConfig; MAX_CHANNELS],
    enabled: [bool; 2],
    save_to_flash: bool,
) -> Result<(), DriverError> {
    port.stop_all_channels()?;
    for ch in 0..2 {
        if enabled[ch] {
            port.write_can_params(&configs[ch])?;
        }
    }
    port.set_system_control(&SystemControl {
        save_to_flash,
        reset: false,
        channel_enable: [enabled[0], enabled[1], false, false],
    })?;
    Ok(())
}

fn fanout_frame(
    frame: &CanFrame,
    dbc: &Arc<RwLock<DbcManager>>,
    plot: &Arc<RwLock<PlotStore>>,
    proto: &Arc<ProtoHub>,
    recorder: &Arc<Mutex<Option<StreamRecorder>>>,
) {
    if let Some(rec) = recorder.lock().unwrap().as_ref() {
        rec.try_record(*frame);
    }
    proto.observe(frame);
    let dbc_guard = dbc.read().unwrap();
    plot.write().unwrap().ingest_frame(frame, &dbc_guard);
}

fn fanout_batch(
    batch: &[CanFrame],
    dbc: &Arc<RwLock<DbcManager>>,
    plot: &Arc<RwLock<PlotStore>>,
    proto: &Arc<ProtoHub>,
    recorder: &Arc<Mutex<Option<StreamRecorder>>>,
) {
    {
        let rec_guard = recorder.lock().unwrap();
        if let Some(rec) = rec_guard.as_ref() {
            for f in batch {
                rec.try_record(*f);
            }
        }
    }
    proto.observe_batch(batch);
    let dbc_guard = dbc.read().unwrap();
    let mut plot_guard = plot.write().unwrap();
    for f in batch {
        plot_guard.ingest_frame(f, &dbc_guard);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_real_rx(
    mut port: ZqwlPort,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    let mut events = Vec::with_capacity(256);
    while !stop.load(Ordering::Acquire) {
        events.clear();
        match port.poll_events(&mut events) {
            Ok(0) => {
                stats.lock().unwrap().maybe_roll_window();
            }
            Ok(_) => {
                let mut frames_batch = Vec::with_capacity(events.len());
                {
                    let mut st = stats.lock().unwrap();
                    st.dropped_bytes = port.dropped_bytes();
                    for ev in events.drain(..) {
                        match ev {
                            WireEvent::CanFrame(mut f) => {
                                f.timestamp_us = started_at.elapsed().as_micros() as u64;
                                f.direction = FrameDirection::Rx;
                                st.record_frame(&f);
                                frames_batch.push(f);
                            }
                            WireEvent::Heartbeat { heartbeat, .. } => {
                                st.heartbeat_count += 1;
                                for ch in 0..2 {
                                    let hc = heartbeat.channels[ch];
                                    st.channels[ch].enabled = hc.enabled;
                                    if let Some(bs) = hc.bus_state {
                                        st.channels[ch].bus_state = bs;
                                    }
                                    st.channels[ch].tec = hc.tec;
                                    st.channels[ch].rec = hc.rec;
                                }
                            }
                            WireEvent::Config(_) => {}
                        }
                    }
                    st.maybe_roll_window();
                }
                if !frames_batch.is_empty() {
                    for f in &frames_batch {
                        evaluate_triggers(f, &triggers, &tx_sender);
                        if let Some(fwd) = proto.maybe_relay_target(f) {
                            let _ = tx_sender.send(TxCmd::SendTriggerReply {
                                frame: fwd,
                                due: Instant::now(),
                            });
                        }
                    }
                    fanout_batch(&frames_batch, &dbc, &plot, &proto, &recorder);
                    let mut guard = store.write().unwrap();
                    for f in frames_batch {
                        guard.push(f);
                    }
                }
            }
            Err(e) => {
                let mut st = stats.lock().unwrap();
                st.connected = false;
                st.running = false;
                st.last_error = Some(format!("USB 接收中断（设备可能已断开）: {e}"));
                stop.store(true, Ordering::Release);
                break;
            }
        }
    }
}

struct ScheduledPeriodic {
    frame: CanFrame,
    period: Duration,
    next_due: Instant,
    data_rule: DataRule,
    step: u32,
}

fn compile_periodic(tasks: Vec<PeriodicTxTask>, now: Instant) -> Vec<ScheduledPeriodic> {
    tasks
        .into_iter()
        .filter(|t| t.enabled && t.period_ms > 0)
        .filter_map(|t| {
            let mut f = CanFrame::new(t.channel, t.id, &t.data).ok()?;
            f.is_extended = t.is_extended;
            f.is_remote = t.is_remote;
            f.is_fd = t.is_fd || t.data.len() > 8;
            f.is_brs = f.is_fd && t.is_brs;
            f.single_shot = t.single_shot;
            f.direction = FrameDirection::Tx;
            let period = Duration::from_millis(t.period_ms.max(1) as u64);
            Some(ScheduledPeriodic {
                frame: f,
                period,
                next_due: now,
                data_rule: t.data_rule,
                step: 0,
            })
        })
        .collect()
}

trait FrameSender {
    fn send_one(&mut self, frame: &CanFrame) -> Result<(), String>;
    fn flush_tx(&mut self) {}
}

impl FrameSender for ZqwlPort {
    fn send_one(&mut self, frame: &CanFrame) -> Result<(), String> {
        self.send_frame(frame).map_err(|e| e.to_string())
    }

    fn flush_tx(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(target_os = "linux")]
impl FrameSender for Arc<SocketCanSocket> {
    fn send_one(&mut self, frame: &CanFrame) -> Result<(), String> {
        SocketCanSocket::send_frame(self, frame)
    }
}

impl FrameSender for Arc<PcanChannel> {
    fn send_one(&mut self, frame: &CanFrame) -> Result<(), String> {
        PcanChannel::send_frame(self, frame)
    }
}

impl FrameSender for Arc<TsMasterDevice> {
    fn send_one(&mut self, frame: &CanFrame) -> Result<(), String> {
        TsMasterDevice::send_frame(self, frame)
    }
}

impl FrameSender for Arc<H7ToolDevice> {
    fn send_one(&mut self, frame: &CanFrame) -> Result<(), String> {
        H7ToolDevice::send_frame(self, frame)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_h7tool_rx(
    dev: Arc<H7ToolDevice>,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    let mut events = Vec::with_capacity(256);
    while !stop.load(Ordering::Acquire) {
        events.clear();
        let ts = started_at.elapsed().as_micros() as u64;
        match dev.receive_batch(ts, &mut events) {
            Ok(0) => {
                stats.lock().unwrap().maybe_roll_window();
                let sleep_ms = if dev.has_pending_tx() { 1 } else { 2 };
                thread::sleep(Duration::from_millis(sleep_ms));
            }
            Ok(_) => {
                let mut frames_batch = Vec::with_capacity(events.len());
                {
                    let mut st = stats.lock().unwrap();
                    for ev in events.drain(..) {
                        match ev {
                            H7ToolEvent::Frame(f) => {
                                st.record_frame(&f);
                                frames_batch.push(f);
                            }
                            H7ToolEvent::BusStatus {
                                channel,
                                bus_state,
                                tec,
                                rec,
                            } => {
                                let ch = channel as usize;
                                if ch < MAX_CHANNELS {
                                    st.channels[ch].bus_state = bus_state;
                                    st.channels[ch].tec = tec;
                                    st.channels[ch].rec = rec;
                                }
                            }
                        }
                    }
                    st.maybe_roll_window();
                }
                if !frames_batch.is_empty() {
                    for f in &frames_batch {
                        evaluate_triggers(f, &triggers, &tx_sender);
                        if let Some(fwd) = proto.maybe_relay_target(f) {
                            let _ = tx_sender.send(TxCmd::SendTriggerReply {
                                frame: fwd,
                                due: Instant::now(),
                            });
                        }
                    }
                    fanout_batch(&frames_batch, &dbc, &plot, &proto, &recorder);
                    let mut guard = store.write().unwrap();
                    for f in frames_batch {
                        guard.push(f);
                    }
                }
            }
            Err(e) => {
                let mut st = stats.lock().unwrap();
                st.connected = false;
                st.running = false;
                st.last_error = Some(e);
                stop.store(true, Ordering::Release);
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_tsmaster_rx(
    dev: Arc<TsMasterDevice>,
    enabled: [bool; MAX_CHANNELS],
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    let mut events = Vec::with_capacity(256);
    while !stop.load(Ordering::Acquire) {
        events.clear();
        let ts = started_at.elapsed().as_micros() as u64;
        match dev.receive_batch(&enabled, ts, &mut events) {
            Ok(0) => {
                stats.lock().unwrap().maybe_roll_window();
                thread::sleep(Duration::from_millis(1));
            }
            Ok(_) => {
                let mut frames_batch = Vec::with_capacity(events.len());
                {
                    let mut st = stats.lock().unwrap();
                    for ev in events.drain(..) {
                        match ev {
                            TsMasterEvent::Frame(f) => {
                                let ch = f.channel as usize;
                                if ch < MAX_CHANNELS {
                                    st.channels[ch].bus_state = BusState::Normal;
                                }
                                st.record_frame(&f);
                                frames_batch.push(f);
                            }
                            TsMasterEvent::BusError { channel, bus_state } => {
                                let ch = channel as usize;
                                if ch < MAX_CHANNELS {
                                    st.channels[ch].bus_state = bus_state;
                                }
                            }
                        }
                    }
                    st.maybe_roll_window();
                }
                if !frames_batch.is_empty() {
                    for f in &frames_batch {
                        evaluate_triggers(f, &triggers, &tx_sender);
                        if let Some(fwd) = proto.maybe_relay_target(f) {
                            let _ = tx_sender.send(TxCmd::SendTriggerReply {
                                frame: fwd,
                                due: Instant::now(),
                            });
                        }
                    }
                    fanout_batch(&frames_batch, &dbc, &plot, &proto, &recorder);
                    let mut guard = store.write().unwrap();
                    for f in frames_batch {
                        guard.push(f);
                    }
                }
            }
            Err(e) => {
                let mut st = stats.lock().unwrap();
                st.connected = false;
                st.running = false;
                st.last_error = Some(e);
                stop.store(true, Ordering::Release);
                break;
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn run_socketcan_rx(
    sock: Arc<SocketCanSocket>,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    while !stop.load(Ordering::Acquire) {
        let ts = started_at.elapsed().as_micros() as u64;
        match sock.poll_read(10, 0, ts) {
            Ok(None) => {
                stats.lock().unwrap().maybe_roll_window();
            }
            Ok(Some(SocketCanEvent::BusError { bus_state, tec, rec })) => {
                let mut st = stats.lock().unwrap();
                st.channels[0].bus_state = bus_state;
                if let Some(t) = tec {
                    st.channels[0].tec = t;
                }
                if let Some(r) = rec {
                    st.channels[0].rec = r;
                }
                st.maybe_roll_window();
            }
            Ok(Some(SocketCanEvent::Frame(f))) => {
                {
                    let mut st = stats.lock().unwrap();
                    st.record_frame(&f);
                }
                evaluate_triggers(&f, &triggers, &tx_sender);
                fanout_frame(&f, &dbc, &plot, &proto, &recorder);
                store.write().unwrap().push(f);
            }
            Err(e) => {
                let mut st = stats.lock().unwrap();
                st.connected = false;
                st.running = false;
                st.last_error = Some(e);
                stop.store(true, Ordering::Release);
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_pcan_rx(
    pcan: Arc<PcanChannel>,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    let mut last_status_check = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let ts = started_at.elapsed().as_micros() as u64;
        match pcan.try_read(ts) {
            Ok(Some(f)) => {
                stats.lock().unwrap().record_frame(&f);
                evaluate_triggers(&f, &triggers, &tx_sender);
                fanout_frame(&f, &dbc, &plot, &proto, &recorder);
                store.write().unwrap().push(f);
            }
            Ok(None) => {
                if last_status_check.elapsed() >= Duration::from_millis(500) {
                    let mut st = stats.lock().unwrap();
                    st.channels[0].bus_state = pcan.bus_state();
                    st.maybe_roll_window();
                    last_status_check = Instant::now();
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => {
                let mut st = stats.lock().unwrap();
                st.connected = false;
                st.running = false;
                st.last_error = Some(e);
                stop.store(true, Ordering::Release);
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_hw_tx<S: FrameSender>(
    mut sender: S,
    rx: Receiver<TxCmd>,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    configs: [CanChannelConfig; MAX_CHANNELS],
    initial_periodic: Vec<PeriodicTxTask>,
    started_at: Instant,
) -> S {
    let mut periodic = compile_periodic(initial_periodic, Instant::now());
    let mut delayed_replies: Vec<(Instant, CanFrame)> = Vec::new();
    let mut rng_state: u64 = 0x9E37_79B9_7F4A_7C15;

    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        let next_periodic = periodic
            .iter()
            .map(|p| p.next_due.saturating_duration_since(now))
            .min();
        let next_reply = delayed_replies
            .iter()
            .map(|(due, _)| due.saturating_duration_since(now))
            .min();
        let next_wait = match (next_periodic, next_reply) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => Duration::from_millis(10),
        }
        .min(Duration::from_millis(10));

        match rx.recv_timeout(next_wait) {
            Ok(TxCmd::SetPeriodic(tasks)) => {
                periodic = compile_periodic(tasks, Instant::now());
            }
            Ok(TxCmd::SendTriggerReply { frame, due }) => {
                delayed_replies.push((due, frame));
            }
            Ok(TxCmd::SendBurst {
                mut frame,
                count,
                interval_ms,
                data_rule,
            }) => {
                let ch = (frame.channel as usize).min(MAX_CHANNELS - 1);
                let pace_us = if interval_ms > 0 {
                    (interval_ms as f64) * 1000.0
                } else {
                    frame.estimate_airtime_us(
                        configs[ch].effective_arb_kbps(),
                        configs[ch].effective_data_kbps(),
                    )
                };
                let burst_start = Instant::now();
                for seq in 0..count {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    mutate_payload(&mut frame, data_rule, seq, &mut rng_state);
                    frame.timestamp_us = started_at.elapsed().as_micros() as u64;
                    frame.direction = FrameDirection::Tx;
                    if let Err(e) = sender.send_one(&frame) {
                        let mut st = stats.lock().unwrap();
                        st.connected = false;
                        st.running = false;
                        st.last_error = Some(format!("发送失败: {e}"));
                        stop.store(true, Ordering::Release);
                        return sender;
                    }
                    {
                        stats.lock().unwrap().record_frame(&frame);
                        fanout_frame(&frame, &dbc, &plot, &proto, &recorder);
                        store.write().unwrap().push(frame);
                    }
                    if seq % 16 == 15 || seq + 1 == count {
                        sender.flush_tx();
                    }
                    if count > 1 && (interval_ms > 0 || seq >= 64) {
                        let idx = if interval_ms > 0 { seq + 1 } else { seq - 64 };
                        let target_us = (idx as f64) * pace_us;
                        while !stop.load(Ordering::Acquire)
                            && (burst_start.elapsed().as_micros() as f64) < target_us
                        {
                            if interval_ms >= 5 {
                                thread::sleep(Duration::from_millis(1));
                            } else {
                                thread::yield_now();
                            }
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        let mut flushed = false;

        // Dispatch due trigger replies
        let mut idx = 0;
        while idx < delayed_replies.len() {
            if now >= delayed_replies[idx].0 {
                let (_, mut reply) = delayed_replies.swap_remove(idx);
                reply.timestamp_us = started_at.elapsed().as_micros() as u64;
                reply.direction = FrameDirection::Tx;
                if sender.send_one(&reply).is_ok() {
                    stats.lock().unwrap().record_frame(&reply);
                    fanout_frame(&reply, &dbc, &plot, &proto, &recorder);
                    store.write().unwrap().push(reply);
                    flushed = true;
                }
            } else {
                idx += 1;
            }
        }

        // Dispatch due periodic tasks
        for item in &mut periodic {
            if now >= item.next_due {
                mutate_payload(&mut item.frame, item.data_rule, item.step, &mut rng_state);
                item.step = item.step.wrapping_add(1);
                item.frame.timestamp_us = started_at.elapsed().as_micros() as u64;
                if let Err(e) = sender.send_one(&item.frame) {
                    let mut st = stats.lock().unwrap();
                    st.connected = false;
                    st.running = false;
                    st.last_error = Some(format!("周期发送失败: {e}"));
                    stop.store(true, Ordering::Release);
                    return sender;
                }
                stats.lock().unwrap().record_frame(&item.frame);
                fanout_frame(&item.frame, &dbc, &plot, &proto, &recorder);
                store.write().unwrap().push(item.frame);
                flushed = true;
                item.next_due += item.period;
                if item.next_due < now {
                    item.next_due = now + item.period;
                }
            }
        }
        if flushed {
            sender.flush_tx();
        }
    }
    sender
}

#[allow(clippy::too_many_arguments)]
fn run_mock_tx(
    rx: Receiver<TxCmd>,
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    enabled: [bool; 2],
    initial_periodic: Vec<PeriodicTxTask>,
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    let mut periodic = compile_periodic(initial_periodic, Instant::now());
    let mut delayed_replies: Vec<(Instant, CanFrame)> = Vec::new();
    let mut rng_state: u64 = 0x9E37_79B9_7F4A_7C15;

    let emit_tx_and_loopback = |mut frame: CanFrame, fire_triggers: bool| {
        frame.timestamp_us = started_at.elapsed().as_micros() as u64;
        frame.direction = FrameDirection::Tx;
        let mut loopback = None;
        if enabled[0] && enabled[1] {
            let mut rx_f = frame;
            rx_f.channel = if frame.channel == 0 { 1 } else { 0 };
            rx_f.direction = FrameDirection::Rx;
            rx_f.timestamp_us = started_at.elapsed().as_micros() as u64;
            loopback = Some(rx_f);
        }
        {
            let mut st = stats.lock().unwrap();
            st.record_frame(&frame);
            if let Some(ref rx_f) = loopback {
                st.record_frame(rx_f);
            }
        }
        {
            fanout_frame(&frame, &dbc, &plot, &proto, &recorder);
            if let Some(ref rx_f) = loopback {
                fanout_frame(rx_f, &dbc, &plot, &proto, &recorder);
            }
            let mut g = store.write().unwrap();
            g.push(frame);
            if let Some(rx_f) = loopback {
                g.push(rx_f);
            }
        }
        if fire_triggers
            && let Some(ref rx_f) = loopback
        {
            evaluate_triggers(rx_f, &triggers, &tx_sender);
        }
    };

    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        let next_wait = periodic
            .iter()
            .map(|p| p.next_due.saturating_duration_since(now))
            .chain(
                delayed_replies
                    .iter()
                    .map(|(d, _)| d.saturating_duration_since(now)),
            )
            .min()
            .unwrap_or(Duration::from_millis(10))
            .min(Duration::from_millis(10));

        match rx.recv_timeout(next_wait) {
            Ok(TxCmd::SetPeriodic(tasks)) => {
                periodic = compile_periodic(tasks, Instant::now());
            }
            Ok(TxCmd::SendTriggerReply { frame, due }) => {
                delayed_replies.push((due, frame));
            }
            Ok(TxCmd::SendBurst {
                mut frame,
                count,
                interval_ms,
                data_rule,
            }) => {
                for i in 0..count {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    mutate_payload(&mut frame, data_rule, i, &mut rng_state);
                    emit_tx_and_loopback(frame, true);
                    if interval_ms > 0 && i + 1 < count {
                        thread::sleep(Duration::from_millis(interval_ms as u64));
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        let mut idx = 0;
        while idx < delayed_replies.len() {
            if now >= delayed_replies[idx].0 {
                let (_, reply) = delayed_replies.swap_remove(idx);
                // Avoid infinite ping-pong loops on mock loopback replies
                emit_tx_and_loopback(reply, false);
            } else {
                idx += 1;
            }
        }

        for item in &mut periodic {
            if now >= item.next_due {
                mutate_payload(&mut item.frame, item.data_rule, item.step, &mut rng_state);
                item.step = item.step.wrapping_add(1);
                emit_tx_and_loopback(item.frame, true);
                item.next_due += item.period;
                if item.next_due < now {
                    item.next_due = now + item.period;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_mock_generator(
    stop: Arc<AtomicBool>,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    recorder: Arc<Mutex<Option<StreamRecorder>>>,
    stats: Arc<Mutex<LiveStats>>,
    fps_atomic: Arc<AtomicU32>,
    enabled: [bool; 2],
    triggers: Arc<Mutex<Vec<TriggerRule>>>,
    tx_sender: Sender<TxCmd>,
    started_at: Instant,
) {
    let mut seq = 0u32;
    let mut last_hb = Instant::now();
    let sample_ids: [u32; 6] = [0x100, 0x181, 0x201, 0x310, 0x18FE_F100, 0x7E8];

    while !stop.load(Ordering::Acquire) {
        let target_fps = fps_atomic.load(Ordering::Relaxed);
        if last_hb.elapsed() >= Duration::from_secs(1) {
            let mut st = stats.lock().unwrap();
            st.heartbeat_count += 1;
            st.maybe_roll_window();
            last_hb = Instant::now();
        }
        if target_fps == 0 {
            thread::sleep(Duration::from_millis(20));
            continue;
        }

        let batch_n = ((target_fps as f64) / 100.0).ceil().max(1.0) as usize;
        let tick_start = Instant::now();
        let mut batch = Vec::with_capacity(batch_n);
        for _ in 0..batch_n {
            let ch = match (enabled[0], enabled[1]) {
                (true, true) => (seq % 2) as u8,
                (true, false) => 0,
                (false, true) => 1,
                (false, false) => break,
            };
            let id = sample_ids[(seq as usize) % sample_ids.len()];
            let is_fd = seq % 3 != 0;
            let len: usize = if is_fd { 16 } else { 8 };
            let mut data = [0u8; 64];
            data[0..4].copy_from_slice(&seq.to_be_bytes());
            for (k, b) in data[4..len].iter_mut().enumerate() {
                *b = ((seq as usize + k * 17) & 0xFF) as u8;
            }
            let f = CanFrame {
                timestamp_us: started_at.elapsed().as_micros() as u64,
                id,
                channel: ch,
                len: len as u8,
                is_extended: id > 0x7FF,
                is_remote: false,
                is_fd,
                is_brs: is_fd,
                single_shot: false,
                direction: FrameDirection::Rx,
                data,
            };
            batch.push(f);
            seq = seq.wrapping_add(1);
        }
        {
            let mut st = stats.lock().unwrap();
            for f in &batch {
                st.record_frame(f);
            }
            st.maybe_roll_window();
        }
        for f in &batch {
            evaluate_triggers(f, &triggers, &tx_sender);
            if let Some(fwd) = proto.maybe_relay_target(f) {
                let _ = tx_sender.send(TxCmd::SendTriggerReply {
                    frame: fwd,
                    due: Instant::now(),
                });
            }
        }
        fanout_batch(&batch, &dbc, &plot, &proto, &recorder);
        {
            let mut g = store.write().unwrap();
            for f in batch {
                g.push(f);
            }
        }
        let elapsed = tick_start.elapsed();
        if elapsed < Duration::from_millis(10) {
            thread::sleep(Duration::from_millis(10) - elapsed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_monitor_core::store::TraceFilter;

    #[test]
    fn mock_session_loopback_triggers_and_high_rate_stream() {
        let mut session = CanSession::new();
        let st = session.connect(MOCK_PORT_ID).unwrap();
        assert!(st.connected);
        assert!(st.is_mock);

        // Configure Trigger: when CAN1 receives 0x123, auto-reply 0x456 on CAN1
        session.set_trigger_rules(vec![TriggerRule {
            rule_id: "t1".into(),
            name: "AutoAck".into(),
            enabled: true,
            rx_channel: 1,
            rx_id: 0x123,
            rx_id_mask: 0x7FF,
            rx_data_prefix: vec![0xAA],
            reply_channel: 1,
            reply_id: 0x456,
            reply_is_extended: false,
            reply_is_fd: true,
            reply_is_brs: true,
            reply_data: vec![0xDE, 0xAD, 0xBE, 0xEF],
            delay_ms: 0,
            hit_count: 0,
        }]);

        session
            .configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(0, ArbBaud::Kbps1000, DataBaud::Kbps5000),
                    CanChannelConfig::preset(1, ArbBaud::Kbps1000, DataBaud::Kbps5000),
                ],
                enabled: vec![true, true],
                save_to_flash: false,
            })
            .unwrap();

        session
            .send_frame(SendFrameRequest {
                channel: 0,
                id: 0x123,
                is_extended: false,
                is_remote: false,
                is_fd: true,
                is_brs: true,
                single_shot: false,
                data: vec![0xAA; 16],
                count: 5,
                interval_ms: 0,
                data_rule: DataRule::IncrementByte { byte_index: 1 },
            })
            .unwrap();
        let wait_deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < wait_deadline {
            let hits = session.get_trigger_rules()[0].hit_count;
            let replies = {
                let store = session.store.read().unwrap();
                let reply_flt = TraceFilter {
                    id_query: Some("456".into()),
                    ..Default::default()
                };
                store.query_window(0, 20, &reply_flt).total
            };
            if hits >= 5 && replies >= 5 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let rules = session.get_trigger_rules();
        assert_eq!(rules[0].hit_count, 5);
        {
            let store = session.store.read().unwrap();
            let reply_flt = TraceFilter {
                id_query: Some("456".into()),
                ..Default::default()
            };
            assert!(store.query_window(0, 20, &reply_flt).total >= 5);
        }

        // Exercise 20k fps generator briefly (poll with deadline for Windows 15.6 ms timer tick)
        session.set_mock_traffic_fps(20_000);
        let stream_deadline = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < stream_deadline && session.status().total_stored <= 500 {
            thread::sleep(Duration::from_millis(15));
        }
        session.set_mock_traffic_fps(0);
        let st2 = session.status();
        assert!(st2.total_stored > 500, "expected >500 frames, got {}", st2.total_stored);

        session.disconnect();
        assert!(!session.status().connected);
    }

    #[test]
    #[ignore = "requires live ZQWL-UCANFD-200U with CAN0 shorted to CAN1"]
    fn real_hardware_phase2_filter_and_trigger_smoke() {
        let devs = CanSession::list_devices();
        let real = devs
            .into_iter()
            .find(|d| !d.is_mock)
            .expect("no live ZQWL device found");

        let mut session = CanSession::new();
        session.connect(&real.port_name).expect("connect failed");

        // 1. Hardware filter on CAN1: accept ONLY standard ID 0x200..0x20F (mask 0x7F0)
        session
            .apply_hw_filters(HwFilterConfigDto {
                channel: 1,
                master_enable: true,
                filters: vec![HardwareFilter {
                    channel: 1,
                    group: 0,
                    enabled: true,
                    is_extended: false,
                    acceptance_id: 0x200,
                    mask: 0x7F0,
                }],
            })
            .expect("apply_hw_filters failed");

        // 2. Trigger rule: when CAN1 receives 0x205, auto-reply 0x705 on CAN1 -> CAN0
        session.set_trigger_rules(vec![TriggerRule {
            rule_id: "hw-trig".into(),
            name: "HwEcho".into(),
            enabled: true,
            rx_channel: 1,
            rx_id: 0x205,
            rx_id_mask: 0x7FF,
            rx_data_prefix: vec![],
            reply_channel: 1,
            reply_id: 0x705,
            reply_is_extended: false,
            reply_is_fd: true,
            reply_is_brs: true,
            reply_data: vec![0xCA, 0xFE, 0xBA, 0xBE],
            delay_ms: 0,
            hit_count: 0,
        }]);

        session
            .configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(0, ArbBaud::Kbps1000, DataBaud::Kbps5000),
                    CanChannelConfig::preset(1, ArbBaud::Kbps1000, DataBaud::Kbps5000),
                ],
                enabled: vec![true, true],
                save_to_flash: false,
            })
            .expect("start channels failed");

        // Send blocked ID 0x333 on CAN0 (should be filtered out by CAN1 HW filter)
        session
            .send_frame(SendFrameRequest {
                channel: 0,
                id: 0x333,
                is_extended: false,
                is_remote: false,
                is_fd: true,
                is_brs: true,
                single_shot: false,
                data: vec![0x11; 8],
                count: 10,
                interval_ms: 2,
                data_rule: DataRule::Static,
            })
            .unwrap();

        // Send allowed ID 0x205 on CAN0 (passes CAN1 HW filter + triggers 0x705 back to CAN0)
        session
            .send_frame(SendFrameRequest {
                channel: 0,
                id: 0x205,
                is_extended: false,
                is_remote: false,
                is_fd: true,
                is_brs: true,
                single_shot: false,
                data: vec![0x22; 8],
                count: 10,
                interval_ms: 2,
                data_rule: DataRule::IncrementByte { byte_index: 0 },
            })
            .unwrap();

        thread::sleep(Duration::from_millis(120));

        let store = session.store.read().unwrap();
        let blocked_rx = store
            .query_window(
                0,
                50,
                &TraceFilter {
                    channel: Some(1),
                    direction: Some(FrameDirection::Rx),
                    id_query: Some("0x333".into()),
                    ..Default::default()
                },
            )
            .total;
        let allowed_rx = store
            .query_window(
                0,
                50,
                &TraceFilter {
                    channel: Some(1),
                    direction: Some(FrameDirection::Rx),
                    id_query: Some("0x205".into()),
                    ..Default::default()
                },
            )
            .total;
        let triggered_on_can0 = store
            .query_window(
                0,
                50,
                &TraceFilter {
                    channel: Some(0),
                    direction: Some(FrameDirection::Rx),
                    id_query: Some("0x705".into()),
                    ..Default::default()
                },
            )
            .total;
        drop(store);

        println!(
            "HW Phase 2 test: blocked_0x333_on_CAN1={blocked_rx}, allowed_0x205_on_CAN1={allowed_rx}, triggered_0x705_on_CAN0={triggered_on_can0}"
        );
        assert_eq!(blocked_rx, 0, "HW filter should block 0x333 on CAN1");
        assert_eq!(allowed_rx, 10, "HW filter should pass all 10 frames of 0x205 on CAN1");
        assert_eq!(triggered_on_can0, 10, "Trigger rule should reply 10x 0x705 back to CAN0");

        // Cleanly disable HW filter before exiting so device isn't left filtering traffic
        session.stop_channels();
        session
            .apply_hw_filters(HwFilterConfigDto {
                channel: 1,
                master_enable: false,
                filters: vec![],
            })
            .expect("clear hw filters failed");
        session.disconnect();
    }

    #[test]
    fn phase3_dbc_plot_record_and_offline_log_e2e() {
        use std::collections::HashMap;
        use std::sync::atomic::AtomicBool;
        use can_monitor_dbc::{BUILTIN_DEMO_DBC, RawBitSpec};
        use can_monitor_log::{OfflineLogStore, OfflineSort};
        use crate::plotting::{PlotSeriesDef, PlotSource};

        let mut session = CanSession::new();
        let db_id = {
            let mut dbc = session.dbc.write().unwrap();
            dbc.add_dbc("demo.dbc".into(), None, BUILTIN_DEMO_DBC)
                .unwrap()
                .db_id
        };

        let series_defs = vec![
            PlotSeriesDef {
                series_id: "dbc:vbus".into(),
                label: "BusVoltageV".into(),
                color: "#38bdf8".into(),
                unit: "V".into(),
                channel: None,
                msg_id: 0x100,
                is_extended: false,
                source: PlotSource::DbcSignal {
                    signal_name: "BusVoltageV".into(),
                },
            },
            PlotSeriesDef {
                series_id: "dbc:torque".into(),
                label: "MotorTorqueNm".into(),
                color: "#34d399".into(),
                unit: "Nm".into(),
                channel: None,
                msg_id: 0x100,
                is_extended: false,
                source: PlotSource::DbcSignal {
                    signal_name: "MotorTorqueNm".into(),
                },
            },
            PlotSeriesDef {
                series_id: "raw:rpm".into(),
                label: "RawRPM".into(),
                color: "#fbbf24".into(),
                unit: "rpm".into(),
                channel: None,
                msg_id: 0x100,
                is_extended: false,
                source: PlotSource::RawBits(RawBitSpec {
                    start_bit: 0,
                    length: 16,
                    is_big_endian: false,
                    is_signed: false,
                    factor: 0.5,
                    offset: 0.0,
                }),
            },
        ];

        // Encode VCU_DriveCmd (0x100) using DBC encoder
        let mut vals = HashMap::new();
        vals.insert("MotorSpeedRpm".into(), 3250.5);
        vals.insert("MotorTorqueNm".into(), -45.5);
        vals.insert("BusVoltageV".into(), 385.2);
        vals.insert("DriveMode".into(), 2.0);
        let (msg, payload) = session
            .dbc
            .read()
            .unwrap()
            .encode_message(&db_id, 0x100, false, &vals)
            .unwrap();
        assert_eq!(msg.name, "VCU_DriveCmd");

        // Record live mock traffic to temp .asc
        let asc_path = std::env::temp_dir().join(format!(
            "can_monitor_phase3_e2e_{}.asc",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&asc_path);

        session.connect(MOCK_PORT_ID).unwrap();
        session
            .configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(0, ArbBaud::Kbps500, DataBaud::Kbps2000),
                    CanChannelConfig::preset(1, ArbBaud::Kbps500, DataBaud::Kbps2000),
                ],
                enabled: vec![true, true],
                save_to_flash: false,
            })
            .unwrap();

        let rec_st = session
            .start_recording(asc_path.to_string_lossy().into_owned(), LogFormat::Asc)
            .unwrap();
        assert!(rec_st.active);

        session
            .send_frame(SendFrameRequest {
                channel: 0,
                id: 0x100,
                is_extended: false,
                is_remote: false,
                is_fd: false,
                is_brs: false,
                single_shot: false,
                data: payload,
                count: 5,
                interval_ms: 5,
                data_rule: DataRule::Static,
            })
            .unwrap();

        // Wait until all 5 burst frames have been sent and recorded (accounts for Windows 15.6 ms sleep granularity)
        let rec_deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < rec_deadline && session.recorder_status().frames_written < 5 {
            thread::sleep(Duration::from_millis(10));
        }
        let stopped = session.stop_recording();
        assert!(!stopped.active);
        assert!(stopped.frames_written >= 5, "expected >=5 recorded frames, got {}", stopped.frames_written);
        session.disconnect();

        // Load directly into columnar OfflineLogStore and verify trace window + DBC decode + full offline Plot ingest
        let cancel = AtomicBool::new(false);
        let offline = OfflineLogStore::load_file(&asc_path, &mut |_| {}, &cancel).unwrap();
        assert!(offline.len() >= 5, "expected >=5 offline frames");

        let win = offline.query_window(0, 10, &TraceFilter::default(), OfflineSort::default());
        let first = &win.rows[0];
        let dbc_guard = session.dbc.read().unwrap();
        let dec = dbc_guard
            .decode_frame(first.channel, first.id, first.is_extended, &first.data)
            .expect("offline 0x100 frame should decode");
        assert_eq!(dec.message_name, "VCU_DriveCmd");
        let sig_map: HashMap<&str, &can_monitor_dbc::DecodedSignalDto> =
            dec.signals.iter().map(|s| (s.name.as_str(), s)).collect();
        assert!((sig_map["MotorSpeedRpm"].physical_value - 3250.5).abs() < 1e-6);
        assert!((sig_map["MotorTorqueNm"].physical_value - (-45.5)).abs() < 1e-6);
        assert!((sig_map["BusVoltageV"].physical_value - 385.2).abs() < 1e-3);
        assert_eq!(sig_map["DriveMode"].enum_label.as_deref(), Some("Reverse"));

        {
            let mut plot = session.plot.write().unwrap();
            for def in series_defs {
                plot.ingest_offline_series(def, &offline, &dbc_guard).unwrap();
            }
        }

        // Verify PlotStore sampled both DBC & RawBits series and exports CSV
        let snap = session.plot.read().unwrap().snapshot(0.0, 500);
        assert_eq!(snap.series.len(), 3);
        assert!((snap.series[0].latest.unwrap() - 385.2).abs() < 1e-3);
        assert!((snap.series[1].latest.unwrap() - (-45.5)).abs() < 1e-6);
        assert!((snap.series[2].latest.unwrap() - 3250.5).abs() < 1e-6);
        let csv = session.plot.read().unwrap().export_csv();
        assert!(csv.contains("BusVoltageV") && csv.contains("RawRPM"));

        let _ = std::fs::remove_file(&asc_path);
    }

    #[test]
    fn phase4_uds_canopen_j1939_and_relay_e2e() {
        use can_monitor_proto::uds::{IsoTpConfig, UdsStepDto};

        let session = CanSession::new();

        // 1) UDS Virtual ECU multi-step sequence (10 03 + 22 F1 90 17B multi-frame VIN + 19 02 FF DTCs)
        let cfg = IsoTpConfig::default();
        assert!(session.proto.set_virtual_ecu(&cfg, true));
        let steps = vec![
            UdsStepDto {
                name: "ExtSession".into(),
                payload: vec![0x10, 0x03],
                delay_after_ms: 0,
            },
            UdsStepDto {
                name: "ReadVIN".into(),
                payload: vec![0x22, 0xF1, 0x90],
                delay_after_ms: 0,
            },
            UdsStepDto {
                name: "ReadDTC".into(),
                payload: vec![0x19, 0x02, 0xFF],
                delay_after_ms: 0,
            },
        ];
        let results = session
            .proto
            .uds_run_sequence(&cfg, &steps, &session.store, |_| Ok(()));
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|r| r.result.ok && r.result.is_positive));
        assert_eq!(
            results[1].result.ascii_preview.as_deref(),
            Some("CANMON00000000001")
        );
        assert_eq!(results[2].result.dtcs.len(), 3);
        // Raw ISO-TP frames must also be visible in FrameStore!
        assert!(session.store.read().unwrap().len() >= 6);

        // 2) CANopen EDS + Demo Traffic Observation
        let eds = session.proto.canopen_load_demo_eds().unwrap();
        assert!(eds.loaded && eds.entries.len() >= 8);
        session.proto.inject_demo_canopen(0, &session.store);
        let co_snap = session.proto.canopen_snapshot();
        assert_eq!(co_snap.nodes.len(), 2);
        assert!(co_snap.events.iter().any(|e| e.summary.contains("Statusword")));

        // 3) SAE J1939 Demo Traffic + Multi-packet BAM DM1 Reassembly
        session.proto.inject_demo_j1939(0, &session.store);
        let j_snap = session.proto.j1939_snapshot();
        assert!(j_snap.pgns.iter().any(|p| p.pgn == 61444));
        assert_eq!(j_snap.multipackets.len(), 1);
        assert_eq!(j_snap.dtcs.len(), 2);

        // 4) CAN0 -> CAN1 Relay config & forwarding target
        session.proto.set_relay(true, false);
        let mut rx_c0 = CanFrame::new(0, 0x321, &[1, 2, 3, 4]).unwrap();
        rx_c0.direction = FrameDirection::Rx;
        let fwd = session.proto.maybe_relay_target(&rx_c0).expect("should relay CH0->CH1");
        assert_eq!(fwd.channel, 1);
        assert_eq!(fwd.direction, FrameDirection::Tx);
        assert_eq!(session.proto.relay_config().relayed_count, 1);
    }

    #[test]
    fn stress_sustained_20k_fps_full_stack() {
        use can_monitor_dbc::BUILTIN_DEMO_DBC;
        use crate::plotting::{PlotSeriesDef, PlotSource};

        let mut session = CanSession::new();
        session
            .dbc
            .write()
            .unwrap()
            .add_dbc("demo.dbc".into(), None, BUILTIN_DEMO_DBC)
            .unwrap();
        session
            .plot
            .write()
            .unwrap()
            .add_series(PlotSeriesDef {
                series_id: "stress:rpm".into(),
                label: "MotorSpeedRpm".into(),
                color: "#38bdf8".into(),
                unit: "rpm".into(),
                channel: None,
                msg_id: 0x100,
                is_extended: false,
                source: PlotSource::DbcSignal {
                    signal_name: "MotorSpeedRpm".into(),
                },
            })
            .unwrap();

        let zlog_path = std::env::temp_dir().join(format!(
            "can_monitor_stress_20k_{}.zlog",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&zlog_path);

        session.connect(MOCK_PORT_ID).unwrap();
        session
            .configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(0, ArbBaud::Kbps1000, DataBaud::Kbps5000),
                    CanChannelConfig::preset(1, ArbBaud::Kbps1000, DataBaud::Kbps5000),
                ],
                enabled: vec![true, true],
                save_to_flash: false,
            })
            .unwrap();
        session
            .start_recording(zlog_path.to_string_lossy().into_owned(), LogFormat::Zlog)
            .unwrap();
        session.set_mock_traffic_fps(20_000);

        // Run for at least 350 ms, extending up to 1.5 s on slower/coarse-timer CI runners (Windows 15.6 ms tick)
        thread::sleep(Duration::from_millis(350));
        let stress_deadline = Instant::now() + Duration::from_millis(1150);
        while Instant::now() < stress_deadline
            && (session.status().total_rx < 3_000
                || session.recorder_status().frames_written < 3_000)
        {
            thread::sleep(Duration::from_millis(20));
        }

        session.set_mock_traffic_fps(0);
        let rec_done = session.stop_recording();
        let st = session.status();
        let snap = session.plot.read().unwrap().snapshot(5.0, 1200);
        let co = session.proto.canopen_snapshot();
        let j1939 = session.proto.j1939_snapshot();
        session.disconnect();

        assert!(st.total_rx >= 3_000, "expected high-rate sustained stream, got {}", st.total_rx);
        assert!(rec_done.frames_written >= 3_000, "zlog recorder should keep up cleanly");
        assert!(snap.series[0].times.len() <= 1200, "plot downsampler must bound returned points");
        assert!(!co.nodes.is_empty() && !j1939.pgns.is_empty());

        let _ = std::fs::remove_file(&zlog_path);
    }
}
