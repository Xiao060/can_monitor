use std::collections::HashMap;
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
use can_monitor_proto::flash::{
    ChecksumPayloadMode, EraseMode, FirmwareImage, FirmwareImageSummaryDto, FlashRunState,
    FlashStepLogDto, UdsFlashConfig, UdsFlashStatusDto, build_demo_firmware_hex,
    encode_alfid_addr_len, parse_firmware_bytes, parse_request_download_resp,
};
use can_monitor_proto::j1939::{J1939Monitor, J1939SnapshotDto, build_demo_j1939_frames};
use can_monitor_proto::uds::{
    IsoTpConfig, UdsExchangeResultDto, UdsStepDto, UdsStepResultDto, VirtualUdsEcu, build_sf_bytes,
    exchange_uds,
};

use crate::seed_key::resolve_security_key;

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

/// Shared lock-safe hub bridging live CAN/CAN-FD frames with UDS, Flasher, CANopen, J1939, and Bridge Relay.
pub struct ProtoHub {
    canopen: RwLock<CanOpenMonitor>,
    j1939: RwLock<J1939Monitor>,
    virtual_ecu: Mutex<VirtualUdsEcu>,
    taps: Mutex<Vec<Sender<CanFrame>>>,
    relay_c0_to_c1: AtomicBool,
    relay_c1_to_c0: AtomicBool,
    relayed_count: AtomicU64,
    tp_worker: Mutex<Option<TesterPresentWorker>>,
    firmware_images: RwLock<HashMap<String, Arc<FirmwareImage>>>,
    next_fw_id: AtomicU64,
    flash_status: Mutex<UdsFlashStatusDto>,
    flash_running: AtomicBool,
    flash_cancel: AtomicBool,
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
            firmware_images: RwLock::new(HashMap::new()),
            next_fw_id: AtomicU64::new(1),
            flash_status: Mutex::new(UdsFlashStatusDto::default()),
            flash_running: AtomicBool::new(false),
            flash_cancel: AtomicBool::new(false),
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

    // ---------- UDS Bootloader Flasher (HEX / S19 / VBF / BIN + 34/36/37 State Machine) ----------

    pub fn load_firmware_bytes(
        &self,
        raw: &[u8],
        file_name: String,
        file_path: Option<String>,
        bin_base_address: u32,
    ) -> Result<FirmwareImageSummaryDto, String> {
        let img = parse_firmware_bytes(raw, file_name, file_path, bin_base_address)?;
        let id_num = self.next_fw_id.fetch_add(1, Ordering::Relaxed);
        let image_id = format!("fw-{id_num}");
        let summary = img.to_summary(image_id.clone());
        self.firmware_images
            .write()
            .unwrap()
            .insert(image_id, Arc::new(img));
        Ok(summary)
    }

    pub fn load_demo_firmware(&self) -> Result<FirmwareImageSummaryDto, String> {
        let hex = build_demo_firmware_hex();
        self.load_firmware_bytes(
            hex.as_bytes(),
            "demo_ecu_app_12kb.hex".into(),
            None,
            0x0800_8000,
        )
    }

    pub fn list_firmwares(&self) -> Vec<FirmwareImageSummaryDto> {
        let guard = self.firmware_images.read().unwrap();
        let mut list: Vec<FirmwareImageSummaryDto> = guard
            .iter()
            .map(|(id, img)| img.to_summary(id.clone()))
            .collect();
        list.sort_by(|a, b| a.image_id.cmp(&b.image_id));
        list
    }

    pub fn remove_firmware(&self, image_id: &str) {
        self.firmware_images.write().unwrap().remove(image_id);
    }

    pub fn flash_status(&self) -> UdsFlashStatusDto {
        self.flash_status.lock().unwrap().clone()
    }

    pub fn cancel_flash(&self) {
        self.flash_cancel.store(true, Ordering::Release);
    }

    pub fn is_flash_running(&self) -> bool {
        self.flash_running.load(Ordering::Acquire)
    }

    /// Executes a complete ISO 14229 UDS ECU Bootloader Flash cycle (Pre-Programming ->
    /// Programming Session & 0x27 Seed-Key -> Optional Flash Driver -> Erase & 0x34/0x36/0x37 ->
    /// Integrity & Dependency Check -> Post-Programming Reset).
    pub fn run_uds_flash<F, P>(
        &self,
        cfg: UdsFlashConfig,
        store: &Arc<RwLock<FrameStore>>,
        bus_send: Arc<F>,
        mut on_progress: P,
    ) -> Result<UdsFlashStatusDto, String>
    where
        F: Fn(CanFrame) -> Result<(), String> + Send + Sync + 'static,
        P: FnMut(&UdsFlashStatusDto),
    {
        if self
            .flash_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err("已有 UDS 刷写任务正在运行，请等待完成或先取消".into());
        }
        self.flash_cancel.store(false, Ordering::Release);

        struct RunningGuard<'a> {
            hub: &'a ProtoHub,
            started_tp: bool,
        }
        impl Drop for RunningGuard<'_> {
            fn drop(&mut self) {
                if self.started_tp
                    && let Ok(mut g) = self.hub.tp_worker.lock()
                    && let Some(w) = g.take()
                {
                    w.stop();
                }
                self.hub.flash_running.store(false, Ordering::Release);
            }
        }
        let mut guard = RunningGuard {
            hub: self,
            started_tp: false,
        };

        let app_img = self
            .firmware_images
            .read()
            .unwrap()
            .get(&cfg.app_image_id)
            .cloned()
            .ok_or_else(|| "未找到目标应用固件，请先加载 .hex / .s19 / .vbf / .bin 文件".to_string())?;

        let driver_img = match cfg.driver_image_id.as_deref() {
            Some(id) if !id.trim().is_empty() => Some(
                self.firmware_images
                    .read()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .ok_or_else(|| format!("未找到 Flash Driver 固件 ({id})"))?,
            ),
            _ => None,
        };

        let app_seg_indices: Vec<usize> = if cfg.selected_segments.is_empty() {
            (0..app_img.segments.len()).collect()
        } else {
            let mut valid: Vec<usize> = cfg
                .selected_segments
                .iter()
                .copied()
                .filter(|&i| i < app_img.segments.len())
                .collect();
            valid.sort_unstable();
            valid.dedup();
            if valid.is_empty() {
                return Err("至少需要勾选一个有效的固件内存段".into());
            }
            valid
        };

        let driver_bytes: usize = driver_img
            .as_ref()
            .map(|d| d.segments.iter().map(|s| s.data.len()).sum())
            .unwrap_or(0);
        let app_bytes: usize = app_seg_indices
            .iter()
            .map(|&i| app_img.segments[i].data.len())
            .sum();
        let total_bytes = driver_bytes + app_bytes;
        let total_segments = driver_img.as_ref().map(|d| d.segments.len()).unwrap_or(0)
            + app_seg_indices.len();

        let started = Instant::now();
        {
            let mut st = self.flash_status.lock().unwrap();
            *st = UdsFlashStatusDto {
                state: FlashRunState::Running,
                phase: "初始化刷写任务".into(),
                current_segment: 0,
                total_segments,
                current_block: 0,
                total_blocks: 0,
                bytes_sent: 0,
                total_bytes,
                progress_pct: 0.0,
                speed_kbps: 0.0,
                elapsed_ms: 0,
                eta_ms: None,
                error: None,
                steps: Vec::new(),
            };
            on_progress(&st);
        }

        let phys_cfg = IsoTpConfig {
            channel: cfg.channel,
            tx_id: cfg.tx_id,
            rx_id: cfg.rx_id,
            is_extended: cfg.is_extended,
            is_fd: cfg.is_fd,
            is_brs: cfg.is_brs,
            tx_dl: if cfg.is_fd { cfg.tx_dl.max(8) } else { 8 },
            pad_enabled: cfg.pad_enabled,
            pad_byte: cfg.pad_byte,
            block_size: cfg.block_size,
            st_min: cfg.st_min,
            p2_ms: cfg.p2_ms.max(100),
            p2_star_ms: cfg.p2_star_ms.max(1000),
            n_cr_ms: cfg.n_cr_ms.max(200),
        };
        let mut func_cfg = phys_cfg.clone();
        func_cfg.tx_id = cfg.func_tx_id;

        if self.virtual_ecu_enabled() {
            self.set_virtual_ecu(&phys_cfg, true);
        }

        let fmt_preview = |data: &[u8]| -> String {
            if data.is_empty() {
                return "-".into();
            }
            let take = data.len().min(16);
            let mut s: String = data[..take]
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            if data.len() > take {
                s.push_str(&format!(" ... ({}B)", data.len()));
            }
            s
        };

        let check_cancel = || -> Result<(), FlashAbort> {
            if self.flash_cancel.load(Ordering::Acquire) {
                Err(FlashAbort::Cancelled)
            } else {
                Ok(())
            }
        };

        let sleep_interruptible = |ms: u32| -> Result<(), FlashAbort> {
            let until = Instant::now() + Duration::from_millis(ms as u64);
            while Instant::now() < until {
                check_cancel()?;
                thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        };

        let set_phase = |phase: &str, on_progress: &mut P| {
            let mut st = self.flash_status.lock().unwrap();
            st.phase = phase.into();
            st.elapsed_ms = started.elapsed().as_millis() as u64;
            on_progress(&st);
        };

        let push_step = |phase: &str,
                         name: String,
                         req_preview: String,
                         resp_preview: String,
                         ok: bool,
                         elapsed_ms: f64,
                         detail: String,
                         on_progress: &mut P| {
            let mut st = self.flash_status.lock().unwrap();
            let index = st.steps.len() + 1;
            let ts_ms = started.elapsed().as_millis() as u64;
            st.elapsed_ms = ts_ms;
            st.steps.push(FlashStepLogDto {
                index,
                timestamp_ms: ts_ms,
                phase: phase.into(),
                name,
                req_preview,
                resp_preview,
                ok,
                elapsed_ms,
                detail,
            });
            on_progress(&st);
        };

        let run_step = |phase: &str,
                        name: &str,
                        functional: bool,
                        payload: &[u8],
                        on_progress: &mut P|
         -> Result<UdsExchangeResultDto, FlashAbort> {
            check_cancel()?;
            let target_cfg = if functional { &func_cfg } else { &phys_cfg };
            let send_ref = Arc::clone(&bus_send);
            let res = self.uds_exchange(target_cfg, payload, store, move |f| send_ref(f));
            let ok = res.ok && res.is_positive;
            let detail = if ok {
                res.summary.clone()
            } else if let Some(nrc) = res.nrc {
                format!(
                    "NRC 0x{nrc:02X} {} ({})",
                    res.nrc_name.as_deref().unwrap_or("NegativeResponse"),
                    res.nrc_desc.as_deref().unwrap_or("")
                )
            } else {
                res.error
                    .clone()
                    .unwrap_or_else(|| res.summary.clone())
            };
            push_step(
                phase,
                name.into(),
                fmt_preview(payload),
                fmt_preview(&res.resp_data),
                ok,
                res.elapsed_ms,
                detail.clone(),
                on_progress,
            );
            if !ok {
                return Err(FlashAbort::Failed(format!("[{phase}] {name} 失败: {detail}")));
            }
            Ok(res)
        };

        let mut bytes_sent_total = 0usize;
        let mut completed_segments = 0usize;
        let mut last_emit = Instant::now();

        let flash_res: Result<(), FlashAbort> = (|| {
            // ── Phase 1: Pre-Programming ──
            if cfg.enter_extended_session
                || cfg.check_preconditions
                || cfg.disable_dtc
                || cfg.disable_comm
            {
                set_phase("1. 预编程准备", &mut on_progress);
            }
            if cfg.enter_extended_session {
                run_step("预编程", "进入扩展会话 (10 03)", false, &[0x10, 0x03], &mut on_progress)?;
            }
            if cfg.check_preconditions {
                let rid = cfg.precondition_rid.to_be_bytes();
                run_step(
                    "预编程",
                    &format!("检查编程条件 (31 01 {:04X})", cfg.precondition_rid),
                    false,
                    &[0x31, 0x01, rid[0], rid[1]],
                    &mut on_progress,
                )?;
            }
            if cfg.disable_dtc {
                let sub = if cfg.disable_dtc_functional { 0x82 } else { 0x02 };
                run_step(
                    "预编程",
                    "关闭 DTC 记录 (85 02)",
                    cfg.disable_dtc_functional,
                    &[0x85, sub],
                    &mut on_progress,
                )?;
            }
            if cfg.disable_comm {
                let sub = if cfg.disable_comm_functional { 0x83 } else { 0x03 };
                run_step(
                    "预编程",
                    "关闭应用报文通信 (28 03)",
                    cfg.disable_comm_functional,
                    &[0x28, sub, cfg.disable_comm_type],
                    &mut on_progress,
                )?;
            }

            // Optional background TesterPresent (0x3E 0x80) on real bus
            if cfg.keep_tester_present && !self.virtual_ecu_enabled() {
                let tp_cfg = func_cfg.clone();
                let tp_send = Arc::clone(&bus_send);
                if self
                    .set_tester_present(tp_cfg, true, cfg.tester_present_interval_ms, move |f| {
                        tp_send(f)
                    })
                    .is_ok()
                {
                    guard.started_tp = true;
                }
            }

            // ── Phase 2: Programming Session, Security Unlock & Fingerprint ──
            if cfg.enter_programming_session || cfg.security_unlock || cfg.write_fingerprint {
                set_phase("2. 编程会话与安全解锁", &mut on_progress);
            }
            if cfg.enter_programming_session {
                run_step(
                    "编程会话",
                    "进入编程会话 (10 02)",
                    false,
                    &[0x10, 0x02],
                    &mut on_progress,
                )?;
                if cfg.programming_delay_ms > 0 {
                    sleep_interruptible(cfg.programming_delay_ms)?;
                }
            }

            if cfg.security_unlock {
                let seed_level = if cfg.security_level % 2 == 1 {
                    cfg.security_level
                } else {
                    cfg.security_level.saturating_sub(1).max(1)
                };
                let key_level = seed_level.saturating_add(1);
                let seed_res = run_step(
                    "安全解锁",
                    &format!("请求 Seed (27 {seed_level:02X})"),
                    false,
                    &[0x27, seed_level],
                    &mut on_progress,
                )?;
                if seed_res.resp_data.len() < 3 {
                    return Err(FlashAbort::Failed(
                        "0x27 RequestSeed 响应不包含 Seed 字节".into(),
                    ));
                }
                let seed = &seed_res.resp_data[2..];
                if seed.iter().all(|&b| b == 0) {
                    push_step(
                        "安全解锁",
                        "安全级别已解锁".into(),
                        "-".into(),
                        fmt_preview(seed),
                        true,
                        0.0,
                        "ECU 返回全 0 Seed（已处于解锁状态），跳过 SendKey".into(),
                        &mut on_progress,
                    );
                } else {
                    let key_t0 = Instant::now();
                    let key = resolve_security_key(&cfg.seed_key, seed, seed_level)
                        .map_err(|e| FlashAbort::Failed(format!("Seed-Key 算法计算失败: {e}")))?;
                    push_step(
                        "安全解锁",
                        "Seed-Key 算法计算".into(),
                        fmt_preview(seed),
                        fmt_preview(&key),
                        true,
                        key_t0.elapsed().as_secs_f64() * 1000.0,
                        format!("Level 0x{seed_level:02X} 计算得到 {}B Key", key.len()),
                        &mut on_progress,
                    );
                    let mut send_key_pdu = Vec::with_capacity(2 + key.len());
                    send_key_pdu.push(0x27);
                    send_key_pdu.push(key_level);
                    send_key_pdu.extend_from_slice(&key);
                    run_step(
                        "安全解锁",
                        &format!("发送 Key 解锁 (27 {key_level:02X})"),
                        false,
                        &send_key_pdu,
                        &mut on_progress,
                    )?;
                }
            }

            if cfg.write_fingerprint && !cfg.fingerprint_data.is_empty() {
                let did = cfg.fingerprint_did.to_be_bytes();
                let mut fp_pdu = Vec::with_capacity(3 + cfg.fingerprint_data.len());
                fp_pdu.push(0x2E);
                fp_pdu.push(did[0]);
                fp_pdu.push(did[1]);
                fp_pdu.extend_from_slice(&cfg.fingerprint_data);
                run_step(
                    "编程会话",
                    &format!("写入刷写指纹 (2E {:04X})", cfg.fingerprint_did),
                    false,
                    &fp_pdu,
                    &mut on_progress,
                )?;
            }

            // Helper closure to download all segments of an image (Flash Driver or Application)
            let mut download_segments = |phase_tag: &str,
                                         img: &FirmwareImage,
                                         indices: &[usize],
                                         do_erase: bool,
                                         do_verify: bool|
             -> Result<(), FlashAbort> {
                let encode_erase_range = |addr: u32, len: u32| -> Result<Vec<u8>, FlashAbort> {
                    let rid = cfg.erase_rid.to_be_bytes();
                    let mut pdu = vec![0x31, 0x01, rid[0], rid[1]];
                    let enc = encode_alfid_addr_len(cfg.addr_len_format_id, addr, len)
                        .map_err(FlashAbort::Failed)?;
                    if cfg.erase_include_alfid {
                        pdu.extend_from_slice(&enc);
                    } else {
                        pdu.extend_from_slice(&enc[1..]);
                    }
                    Ok(pdu)
                };

                if do_erase && cfg.erase_enabled {
                    match cfg.erase_mode {
                        EraseMode::OnceCustom => {
                            set_phase(&format!("{phase_tag} · 擦除 Flash"), &mut on_progress);
                            let rid = cfg.erase_rid.to_be_bytes();
                            let mut pdu = vec![0x31, 0x01, rid[0], rid[1]];
                            pdu.extend_from_slice(&cfg.erase_custom_payload);
                            run_step(
                                phase_tag,
                                &format!("整片擦除 (31 01 {:04X})", cfg.erase_rid),
                                false,
                                &pdu,
                                &mut on_progress,
                            )?;
                        }
                        EraseMode::VbfRanges if !img.vbf_erase_ranges.is_empty() => {
                            set_phase(&format!("{phase_tag} · 按 VBF 列表擦除"), &mut on_progress);
                            for (ri, r) in img.vbf_erase_ranges.iter().enumerate() {
                                let pdu = encode_erase_range(r.address, r.length)?;
                                run_step(
                                    phase_tag,
                                    &format!(
                                        "VBF 擦除段 #{} (0x{:08X}, {}B)",
                                        ri + 1,
                                        r.address,
                                        r.length
                                    ),
                                    false,
                                    &pdu,
                                    &mut on_progress,
                                )?;
                            }
                        }
                        _ => {}
                    }
                }

                for &seg_idx in indices {
                    check_cancel()?;
                    let seg = &img.segments[seg_idx];
                    completed_segments += 1;
                    let seg_num = completed_segments;

                    {
                        let mut st = self.flash_status.lock().unwrap();
                        st.current_segment = seg_num;
                        st.current_block = 0;
                        st.total_blocks = 0;
                        st.phase = format!(
                            "{phase_tag} · 段 {seg_num}/{total_segments} (0x{:08X}, {}B)",
                            seg.address,
                            seg.data.len()
                        );
                        on_progress(&st);
                    }

                    // Per-segment erase
                    if do_erase
                        && cfg.erase_enabled
                        && (cfg.erase_mode == EraseMode::PerSegment
                            || (cfg.erase_mode == EraseMode::VbfRanges
                                && img.vbf_erase_ranges.is_empty()))
                    {
                        let pdu = encode_erase_range(seg.address, seg.data.len() as u32)?;
                        run_step(
                            phase_tag,
                            &format!(
                                "擦除段 #{seg_num} (0x{:08X}, {}B)",
                                seg.address,
                                seg.data.len()
                            ),
                            false,
                            &pdu,
                            &mut on_progress,
                        )?;
                    }

                    // 0x34 RequestDownload
                    let mut req_dl = vec![0x34, cfg.data_format_id];
                    let alfid_bytes = encode_alfid_addr_len(
                        cfg.addr_len_format_id,
                        seg.address,
                        seg.data.len() as u32,
                    )
                    .map_err(FlashAbort::Failed)?;
                    req_dl.extend_from_slice(&alfid_bytes);

                    let dl_res = run_step(
                        phase_tag,
                        &format!(
                            "请求下载 0x34 (0x{:08X}, {}B)",
                            seg.address,
                            seg.data.len()
                        ),
                        false,
                        &req_dl,
                        &mut on_progress,
                    )?;
                    let ecu_max_block = parse_request_download_resp(&dl_res.resp_data)
                        .map_err(FlashAbort::Failed)?;
                    let mut block_payload = if cfg.max_block_includes_header {
                        ecu_max_block.saturating_sub(2)
                    } else {
                        ecu_max_block
                    };
                    if cfg.max_block_payload_override > 0 {
                        block_payload = block_payload.min(cfg.max_block_payload_override);
                    }
                    block_payload = block_payload.clamp(1, 65_533);

                    // 0x36 TransferData loop
                    let seg_blocks = seg.data.len().div_ceil(block_payload);
                    let seg_t0 = Instant::now();
                    let mut bsc: u8 = 1;
                    let mut tx_buf = Vec::with_capacity(2 + block_payload);

                    for (blk_idx, chunk) in seg.data.chunks(block_payload).enumerate() {
                        check_cancel()?;
                        tx_buf.clear();
                        tx_buf.push(0x36);
                        tx_buf.push(bsc);
                        tx_buf.extend_from_slice(chunk);

                        let send_ref = Arc::clone(&bus_send);
                        let res = self.uds_exchange(&phys_cfg, &tx_buf, store, move |f| send_ref(f));
                        if !res.ok || !res.is_positive {
                            let detail = if let Some(nrc) = res.nrc {
                                format!(
                                    "NRC 0x{nrc:02X} {} ({})",
                                    res.nrc_name.as_deref().unwrap_or("NegativeResponse"),
                                    res.nrc_desc.as_deref().unwrap_or("")
                                )
                            } else {
                                res.error.clone().unwrap_or(res.summary.clone())
                            };
                            push_step(
                                phase_tag,
                                format!("传输块 0x36 #{}/{} (BSC=0x{bsc:02X})", blk_idx + 1, seg_blocks),
                                fmt_preview(&tx_buf),
                                fmt_preview(&res.resp_data),
                                false,
                                res.elapsed_ms,
                                detail.clone(),
                                &mut on_progress,
                            );
                            return Err(FlashAbort::Failed(format!(
                                "[{phase_tag}] 块 #{}/{seg_blocks} (BSC=0x{bsc:02X}) 传输失败: {detail}",
                                blk_idx + 1
                            )));
                        }
                        if res.resp_data.len() >= 2 && res.resp_data[1] != bsc {
                            let msg = format!(
                                "ECU 返回 BSC=0x{:02X} 与发送块序号 0x{bsc:02X} 不一致",
                                res.resp_data[1]
                            );
                            push_step(
                                phase_tag,
                                format!("传输块 0x36 #{}/{}", blk_idx + 1, seg_blocks),
                                fmt_preview(&tx_buf),
                                fmt_preview(&res.resp_data),
                                false,
                                res.elapsed_ms,
                                msg.clone(),
                                &mut on_progress,
                            );
                            return Err(FlashAbort::Failed(msg));
                        }

                        bytes_sent_total += chunk.len();
                        bsc = bsc.wrapping_add(1);

                        let is_last = blk_idx + 1 == seg_blocks;
                        if is_last || last_emit.elapsed() >= Duration::from_millis(80) {
                            last_emit = Instant::now();
                            let elapsed_ms = started.elapsed().as_millis() as u64;
                            let elapsed_s = started.elapsed().as_secs_f64().max(0.001);
                            let speed_kbps = (bytes_sent_total as f64 / 1024.0 / elapsed_s) as f32;
                            let pct = if total_bytes > 0 {
                                ((bytes_sent_total as f64 / total_bytes as f64) * 100.0)
                                    .clamp(0.0, 99.9) as f32
                            } else {
                                100.0
                            };
                            let eta_ms = if bytes_sent_total > 0 && bytes_sent_total < total_bytes {
                                let rem_bytes = (total_bytes - bytes_sent_total) as f64;
                                let bps = bytes_sent_total as f64 / elapsed_s;
                                Some(((rem_bytes / bps.max(1.0)) * 1000.0) as u64)
                            } else {
                                Some(0)
                            };
                            let mut st = self.flash_status.lock().unwrap();
                            st.current_block = blk_idx + 1;
                            st.total_blocks = seg_blocks;
                            st.bytes_sent = bytes_sent_total;
                            st.progress_pct = pct;
                            st.speed_kbps = speed_kbps;
                            st.elapsed_ms = elapsed_ms;
                            st.eta_ms = eta_ms;
                            on_progress(&st);
                        }
                    }

                    push_step(
                        phase_tag,
                        format!(
                            "数据传输完成 0x36 ({seg_blocks} 块 × ≤{block_payload}B)"
                        ),
                        format!("36 01.. ({}B)", seg.data.len()),
                        format!("76 OK ({seg_blocks} blocks)"),
                        true,
                        seg_t0.elapsed().as_secs_f64() * 1000.0,
                        format!(
                            "段 #{seg_num} 0x{:08X} 共传输 {} 字节 (CRC32={:08X})",
                            seg.address,
                            seg.data.len(),
                            seg.crc32
                        ),
                        &mut on_progress,
                    );

                    // 0x37 RequestTransferExit
                    run_step(
                        phase_tag,
                        &format!("退出传输 0x37 (段 #{seg_num})"),
                        false,
                        &[0x37],
                        &mut on_progress,
                    )?;

                    // 0x31 Segment Checksum Verification
                    if do_verify && cfg.verify_checksum_enabled {
                        let rid = cfg.verify_checksum_rid.to_be_bytes();
                        let mut chk_pdu = vec![0x31, 0x01, rid[0], rid[1]];
                        match cfg.verify_checksum_mode {
                            ChecksumPayloadMode::Crc32Be => {
                                chk_pdu.extend_from_slice(&seg.crc32.to_be_bytes());
                            }
                            ChecksumPayloadMode::Crc32Le => {
                                chk_pdu.extend_from_slice(&seg.crc32.to_le_bytes());
                            }
                            ChecksumPayloadMode::Crc16Be => {
                                chk_pdu.extend_from_slice(&seg.crc16.to_be_bytes());
                            }
                            ChecksumPayloadMode::CustomHex => {
                                chk_pdu.extend_from_slice(&cfg.verify_checksum_custom_payload);
                            }
                            ChecksumPayloadMode::None => {}
                        }
                        run_step(
                            phase_tag,
                            &format!(
                                "完整性校验 (31 01 {:04X}, 段 #{seg_num})",
                                cfg.verify_checksum_rid
                            ),
                            false,
                            &chk_pdu,
                            &mut on_progress,
                        )?;
                    }
                }
                Ok(())
            };

            // ── Phase 3a: Optional Flash Driver (RAM download, no Flash erase) ──
            if let Some(ref drv) = driver_img {
                let all_drv: Vec<usize> = (0..drv.segments.len()).collect();
                download_segments("Flash Driver", drv, &all_drv, false, false)?;
            }

            // ── Phase 3b: Application Firmware Download ──
            download_segments("固件下载", &app_img, &app_seg_indices, true, true)?;

            // ── Phase 3c: Check Programming Dependencies ──
            if cfg.check_dependencies_enabled {
                set_phase("3. 检查编程依赖性", &mut on_progress);
                let rid = cfg.check_dependencies_rid.to_be_bytes();
                run_step(
                    "依赖校验",
                    &format!("检查编程依赖性 (31 01 {:04X})", cfg.check_dependencies_rid),
                    false,
                    &[0x31, 0x01, rid[0], rid[1]],
                    &mut on_progress,
                )?;
            }

            // ── Phase 4: Post-Programming Reset & Restore ──
            if guard.started_tp {
                if let Ok(mut g) = self.tp_worker.lock()
                    && let Some(w) = g.take()
                {
                    w.stop();
                }
                guard.started_tp = false;
            }
            if cfg.ecu_reset_enabled || cfg.restore_comm_and_dtc || cfg.clear_dtc_after_flash {
                set_phase("4. 复位与恢复通信", &mut on_progress);
            }
            if cfg.ecu_reset_enabled {
                run_step(
                    "后编程",
                    &format!("ECU 复位 (11 {:02X})", cfg.ecu_reset_sub),
                    false,
                    &[0x11, cfg.ecu_reset_sub],
                    &mut on_progress,
                )?;
                if cfg.ecu_reset_delay_ms > 0 {
                    sleep_interruptible(cfg.ecu_reset_delay_ms)?;
                }
            }
            if cfg.restore_comm_and_dtc {
                run_step(
                    "后编程",
                    "恢复应用报文通信 (28 00)",
                    false,
                    &[0x28, 0x00, cfg.disable_comm_type],
                    &mut on_progress,
                )?;
                run_step(
                    "后编程",
                    "恢复 DTC 记录 (85 01)",
                    false,
                    &[0x85, 0x01],
                    &mut on_progress,
                )?;
            }
            if cfg.clear_dtc_after_flash {
                run_step(
                    "后编程",
                    "清除故障码 (14 FF FF FF)",
                    false,
                    &[0x14, 0xFF, 0xFF, 0xFF],
                    &mut on_progress,
                )?;
            }

            Ok(())
        })();

        let final_status = {
            let mut st = self.flash_status.lock().unwrap();
            st.elapsed_ms = started.elapsed().as_millis() as u64;
            let elapsed_s = started.elapsed().as_secs_f64().max(0.001);
            st.speed_kbps = (bytes_sent_total as f64 / 1024.0 / elapsed_s) as f32;
            st.bytes_sent = bytes_sent_total;
            match flash_res {
                Ok(()) => {
                    st.state = FlashRunState::Succeeded;
                    st.phase = "刷写完成".into();
                    st.progress_pct = 100.0;
                    st.eta_ms = Some(0);
                    st.error = None;
                }
                Err(FlashAbort::Cancelled) => {
                    st.state = FlashRunState::Cancelled;
                    st.phase = "用户已取消".into();
                    st.eta_ms = None;
                    st.error = Some("刷写已由用户手动中止".into());
                }
                Err(FlashAbort::Failed(msg)) => {
                    st.state = FlashRunState::Failed;
                    st.phase = "刷写失败".into();
                    st.eta_ms = None;
                    st.error = Some(msg);
                }
            }
            on_progress(&st);
            st.clone()
        };

        Ok(final_status)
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
        self.flash_cancel.store(true, Ordering::Release);
        if let Ok(mut g) = self.tp_worker.lock()
            && let Some(w) = g.take()
        {
            w.stop();
        }
    }
}

enum FlashAbort {
    Cancelled,
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_monitor_core::store::FrameStore;

    #[test]
    fn uds_flasher_full_cycle_against_virtual_ecu() {
        let hub = ProtoHub::new();
        let store = Arc::new(RwLock::new(FrameStore::new(10_000)));
        let summary = hub.load_demo_firmware().unwrap();
        assert_eq!(summary.segments.len(), 2);
        assert_eq!(summary.total_bytes, 12_288);

        let mut cfg = UdsFlashConfig::default();
        cfg.app_image_id = summary.image_id.clone();
        cfg.programming_delay_ms = 0;
        cfg.ecu_reset_delay_ms = 0;
        cfg.keep_tester_present = false;
        cfg.is_fd = true;
        cfg.is_brs = true;
        cfg.tx_dl = 64;

        hub.set_virtual_ecu(
            &IsoTpConfig {
                is_fd: true,
                is_brs: true,
                tx_dl: 64,
                ..IsoTpConfig::default()
            },
            true,
        );

        let mut progress_events = 0usize;
        let final_st = hub
            .run_uds_flash(
                cfg,
                &store,
                Arc::new(|_| Ok(())),
                |_| {
                    progress_events += 1;
                },
            )
            .unwrap();

        assert_eq!(
            final_st.state,
            FlashRunState::Succeeded,
            "flash failed: {:?}",
            final_st.error
        );
        assert_eq!(final_st.bytes_sent, 12_288);
        assert_eq!(final_st.total_bytes, 12_288);
        assert_eq!(final_st.current_segment, 2);
        assert!(progress_events >= 5);
        assert!(final_st.steps.iter().any(|s| s.name.contains("0x34")));
        assert!(final_st.steps.iter().any(|s| s.name.contains("0x36")));
        assert!(final_st.steps.iter().any(|s| s.name.contains("0x37")));
        // Virtual ECU frames must be captured in FrameStore
        assert!(store.read().unwrap().len() > 200);
    }
}
