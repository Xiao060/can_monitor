use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use can_monitor_core::{CanFrame, FrameDirection};
use can_monitor_core::store::FrameStore;
use can_monitor_proto::canopen::{
    BUILTIN_DEMO_EDS, CanOpenMonitor, CanOpenSnapshotDto, EdsSummaryDto, SdoResultDto,
    sdo_download, sdo_upload,
};
use can_monitor_proto::j1939::{J1939Monitor, J1939SnapshotDto, build_demo_j1939_frames};
use can_monitor_proto::uds::{
    IsoTpConfig, UdsExchangeResultDto, UdsStepDto, UdsStepResultDto, VirtualUdsEcu, build_sf_bytes,
    exchange_uds,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayConfigDto {
    pub can0_to_can1: bool,
    pub can1_to_can0: bool,
    pub relayed_count: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TesterPresentStatusDto {
    pub active: bool,
    pub interval_ms: u32,
    pub sent_count: u64,
}

struct TesterPresentWorker {
    stop: Arc<AtomicBool>,
    interval_ms: u32,
    sent_count: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl TesterPresentWorker {
    fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Shared lock-safe hub bridging live CAN/CAN-FD frames with UDS, CANopen, J1939, and Bridge Relay.
pub struct ProtoHub {
    canopen: RwLock<CanOpenMonitor>,
    j1939: RwLock<J1939Monitor>,
    virtual_ecu: Mutex<VirtualUdsEcu>,
    taps: Mutex<Vec<Sender<CanFrame>>>,
    relay_c0_to_c1: AtomicBool,
    relay_c1_to_c0: AtomicBool,
    relayed_count: AtomicU64,
    tp_worker: Mutex<Option<TesterPresentWorker>>,
}

impl Default for ProtoHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtoHub {
    pub fn new() -> Self {
        Self {
            canopen: RwLock::new(CanOpenMonitor::default()),
            j1939: RwLock::new(J1939Monitor::default()),
            virtual_ecu: Mutex::new(VirtualUdsEcu::default()),
            taps: Mutex::new(Vec::new()),
            relay_c0_to_c1: AtomicBool::new(false),
            relay_c1_to_c0: AtomicBool::new(false),
            relayed_count: AtomicU64::new(0),
            tp_worker: Mutex::new(None),
        }
    }

    pub fn observe(&self, frame: &CanFrame) {
        if !frame.is_extended {
            self.canopen.write().unwrap().observe(frame);
        } else {
            self.j1939.write().unwrap().observe(frame);
        }
        let mut taps = self.taps.lock().unwrap();
        if !taps.is_empty() {
            taps.retain(|tx| tx.send(*frame).is_ok());
        }
    }

    pub fn observe_batch(&self, batch: &[CanFrame]) {
        if batch.is_empty() {
            return;
        }
        let has_std = batch.iter().any(|f| !f.is_extended);
        let has_ext = batch.iter().any(|f| f.is_extended);
        if has_std {
            let mut co = self.canopen.write().unwrap();
            for f in batch {
                if !f.is_extended {
                    co.observe(f);
                }
            }
        }
        if has_ext {
            let mut j = self.j1939.write().unwrap();
            for f in batch {
                if f.is_extended {
                    j.observe(f);
                }
            }
        }
        let mut taps = self.taps.lock().unwrap();
        if !taps.is_empty() {
            for f in batch {
                taps.retain(|tx| tx.send(*f).is_ok());
            }
        }
    }

    pub fn subscribe_tap(&self) -> Receiver<CanFrame> {
        let (tx, rx) = mpsc::channel();
        self.taps.lock().unwrap().push(tx);
        rx
    }

    // ---------- Bridge Relay (CAN0 <-> CAN1) ----------

    pub fn relay_config(&self) -> RelayConfigDto {
        RelayConfigDto {
            can0_to_can1: self.relay_c0_to_c1.load(Ordering::Relaxed),
            can1_to_can0: self.relay_c1_to_c0.load(Ordering::Relaxed),
            relayed_count: self.relayed_count.load(Ordering::Relaxed),
        }
    }

    pub fn set_relay(&self, can0_to_can1: bool, can1_to_can0: bool) -> RelayConfigDto {
        self.relay_c0_to_c1.store(can0_to_can1, Ordering::Release);
        self.relay_c1_to_c0.store(can1_to_can0, Ordering::Release);
        self.relay_config()
    }

    /// Returns a cloned frame targeted to the opposite channel if relay is active for `rx_frame`.
    pub fn maybe_relay_target(&self, rx_frame: &CanFrame) -> Option<CanFrame> {
        if rx_frame.direction != FrameDirection::Rx {
            return None;
        }
        let dst_ch = match rx_frame.channel {
            0 if self.relay_c0_to_c1.load(Ordering::Relaxed) => 1u8,
            1 if self.relay_c1_to_c0.load(Ordering::Relaxed) => 0u8,
            _ => return None,
        };
        self.relayed_count.fetch_add(1, Ordering::Relaxed);
        let mut fwd = *rx_frame;
        fwd.channel = dst_ch;
        fwd.direction = FrameDirection::Tx;
        Some(fwd)
    }

    // ---------- UDS Virtual ECU + Exchange + Sequence + TesterPresent ----------

    pub fn set_virtual_ecu(&self, cfg: &IsoTpConfig, enabled: bool) -> bool {
        let mut ecu = self.virtual_ecu.lock().unwrap();
        ecu.configure(cfg, enabled);
        ecu.enabled
    }

    pub fn virtual_ecu_enabled(&self) -> bool {
        self.virtual_ecu.lock().unwrap().enabled
    }

    pub fn uds_exchange<F>(
        &self,
        cfg: &IsoTpConfig,
        payload: &[u8],
        store: &Arc<RwLock<FrameStore>>,
        mut bus_send: F,
    ) -> UdsExchangeResultDto
    where
        F: FnMut(CanFrame) -> Result<(), String>,
    {
        let use_virtual = self.virtual_ecu_enabled();
        if use_virtual {
            let (tx_loop, rx_loop) = mpsc::channel();
            return exchange_uds(cfg, payload, &rx_loop, |mut frame| {
                frame.timestamp_us = Instant::now().elapsed().as_micros() as u64;
                frame.direction = FrameDirection::Tx;
                self.observe(&frame);
                store.write().unwrap().push(frame);
                let replies = self.virtual_ecu.lock().unwrap().on_tx_frame(&frame);
                for rf in replies {
                    self.observe(&rf);
                    store.write().unwrap().push(rf);
                    let _ = tx_loop.send(rf);
                }
                Ok(())
            });
        }

        let rx_tap = self.subscribe_tap();
        exchange_uds(cfg, payload, &rx_tap, move |frame| bus_send(frame))
    }

    pub fn uds_run_sequence<F>(
        &self,
        cfg: &IsoTpConfig,
        steps: &[UdsStepDto],
        store: &Arc<RwLock<FrameStore>>,
        mut bus_send: F,
    ) -> Vec<UdsStepResultDto>
    where
        F: FnMut(CanFrame) -> Result<(), String>,
    {
        let mut out = Vec::with_capacity(steps.len());
        for step in steps {
            let res = self.uds_exchange(cfg, &step.payload, store, &mut bus_send);
            let ok = res.ok && res.is_positive;
            out.push(UdsStepResultDto {
                name: step.name.clone(),
                result: res,
            });
            if !ok {
                break;
            }
            if step.delay_after_ms > 0 {
                thread::sleep(Duration::from_millis(step.delay_after_ms.min(5000) as u64));
            }
        }
        out
    }

    pub fn set_tester_present<F>(
        &self,
        cfg: IsoTpConfig,
        enabled: bool,
        interval_ms: u32,
        bus_send: F,
    ) -> Result<TesterPresentStatusDto, String>
    where
        F: Fn(CanFrame) -> Result<(), String> + Send + 'static,
    {
        let mut guard = self.tp_worker.lock().unwrap();
        if let Some(prev) = guard.take() {
            prev.stop();
        }
        if !enabled {
            return Ok(TesterPresentStatusDto::default());
        }
        let interval = interval_ms.clamp(200, 10_000);
        let sf = build_sf_bytes(&[0x3E, 0x80], cfg.is_fd, cfg.tx_dl, cfg.pad_enabled, cfg.pad_byte)?;
        let mut frame = CanFrame::new(cfg.channel, cfg.tx_id, &sf).map_err(|e| e.to_string())?;
        frame.is_extended = cfg.is_extended;
        frame.is_fd = cfg.is_fd || sf.len() > 8;
        frame.is_brs = frame.is_fd && cfg.is_brs;
        frame.direction = FrameDirection::Tx;

        let stop = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicU64::new(0));
        let stop_bg = Arc::clone(&stop);
        let sent_bg = Arc::clone(&sent);
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                if bus_send(frame).is_ok() {
                    sent_bg.fetch_add(1, Ordering::Relaxed);
                }
                let deadline = Instant::now() + Duration::from_millis(interval as u64);
                while Instant::now() < deadline && !stop_bg.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(25));
                }
            }
        });
        *guard = Some(TesterPresentWorker {
            stop,
            interval_ms: interval,
            sent_count: sent,
            handle: Some(handle),
        });
        Ok(TesterPresentStatusDto {
            active: true,
            interval_ms: interval,
            sent_count: 0,
        })
    }

    pub fn tester_present_status(&self) -> TesterPresentStatusDto {
        let guard = self.tp_worker.lock().unwrap();
        if let Some(w) = guard.as_ref() {
            TesterPresentStatusDto {
                active: !w.stop.load(Ordering::Relaxed),
                interval_ms: w.interval_ms,
                sent_count: w.sent_count.load(Ordering::Relaxed),
            }
        } else {
            TesterPresentStatusDto::default()
        }
    }

    // ---------- CANopen ----------

    pub fn canopen_snapshot(&self) -> CanOpenSnapshotDto {
        self.canopen.read().unwrap().snapshot()
    }

    pub fn canopen_clear(&self) {
        self.canopen.write().unwrap().clear();
    }

    pub fn canopen_load_eds(&self, name: String, content: &str) -> Result<EdsSummaryDto, String> {
        self.canopen.write().unwrap().load_eds(name, content)
    }

    pub fn canopen_load_demo_eds(&self) -> Result<EdsSummaryDto, String> {
        self.canopen
            .write()
            .unwrap()
            .load_eds("demo_cia402_servo.eds".into(), BUILTIN_DEMO_EDS)
    }

    pub fn canopen_sdo_upload<F>(
        &self,
        channel: u8,
        node_id: u8,
        index: u16,
        sub_index: u8,
        timeout_ms: u32,
        bus_send: F,
    ) -> SdoResultDto
    where
        F: FnMut(CanFrame) -> Result<(), String>,
    {
        let obj_name = self
            .canopen
            .read()
            .unwrap()
            .eds
            .lookup(index, sub_index)
            .map(|e| e.name.clone());
        let rx_tap = self.subscribe_tap();
        sdo_upload(channel, node_id, index, sub_index, timeout_ms, obj_name, &rx_tap, bus_send)
    }

    pub fn canopen_sdo_download<F>(
        &self,
        channel: u8,
        node_id: u8,
        index: u16,
        sub_index: u8,
        payload: &[u8],
        timeout_ms: u32,
        bus_send: F,
    ) -> SdoResultDto
    where
        F: FnMut(CanFrame) -> Result<(), String>,
    {
        let obj_name = self
            .canopen
            .read()
            .unwrap()
            .eds
            .lookup(index, sub_index)
            .map(|e| e.name.clone());
        let rx_tap = self.subscribe_tap();
        sdo_download(
            channel,
            node_id,
            index,
            sub_index,
            payload,
            timeout_ms,
            obj_name,
            &rx_tap,
            bus_send,
        )
    }

    pub fn inject_demo_canopen(&self, channel: u8, store: &Arc<RwLock<FrameStore>>) {
        let mut frames = Vec::new();
        // Node 1 Boot-up -> Operational Heartbeat + TPDO1 + SDO Read (0x1008 Segmented)
        if let Ok(mut f) = CanFrame::new(channel, 0x701, &[0x05]) {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = 100_000;
            frames.push(f);
        }
        if let Ok(mut f) = CanFrame::new(channel, 0x701, &[0x05]) {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = 1_100_000;
            frames.push(f);
        }
        if let Ok(mut f) = CanFrame::new(channel, 0x181, &[0x37, 0x06, 0x10, 0x27, 0x00, 0x00, 0xE8, 0x03]) {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = 1_120_000;
            frames.push(f);
        }
        // Node 2 Pre-Op + EMCY (Overcurrent 0x2310)
        if let Ok(mut f) = CanFrame::new(channel, 0x702, &[0x7F]) {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = 1_150_000;
            frames.push(f);
        }
        if let Ok(mut f) = CanFrame::new(channel, 0x082, &[0x10, 0x23, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00]) {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = 1_180_000;
            frames.push(f);
        }
        // Observed SDO Expedited Read of 0x6041 Statusword = 0x0250
        if let Ok(mut f) = CanFrame::new(channel, 0x601, &[0x40, 0x41, 0x60, 0x00, 0, 0, 0, 0]) {
            f.direction = FrameDirection::Tx;
            f.timestamp_us = 1_200_000;
            frames.push(f);
        }
        if let Ok(mut f) = CanFrame::new(channel, 0x581, &[0x4B, 0x41, 0x60, 0x00, 0x50, 0x02, 0, 0]) {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = 1_202_000;
            frames.push(f);
        }
        self.observe_batch(&frames);
        let mut st = store.write().unwrap();
        for f in frames {
            st.push(f);
        }
    }

    // ---------- SAE J1939 ----------

    pub fn j1939_snapshot(&self) -> J1939SnapshotDto {
        self.j1939.read().unwrap().snapshot()
    }

    pub fn j1939_clear(&self) {
        self.j1939.write().unwrap().clear();
    }

    pub fn inject_demo_j1939(&self, channel: u8, store: &Arc<RwLock<FrameStore>>) {
        let mut frames = build_demo_j1939_frames(channel);
        for (i, f) in frames.iter_mut().enumerate() {
            f.direction = FrameDirection::Rx;
            f.timestamp_us = (i as u64 + 1) * 50_000;
        }
        self.observe_batch(&frames);
        let mut st = store.write().unwrap();
        for f in frames {
            st.push(f);
        }
    }
}

impl Drop for ProtoHub {
    fn drop(&mut self) {
        if let Ok(mut g) = self.tp_worker.lock()
            && let Some(w) = g.take()
        {
            w.stop();
        }
    }
}
