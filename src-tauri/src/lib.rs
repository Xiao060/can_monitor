mod files;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{Emitter, Manager, State, WindowEvent};
use can_monitor_core::CustomTiming;
use can_monitor_core::store::{
    FrameStore, MergeRowDto, MergeSnapshotDto, TraceFilter, TraceRowDto, TraceWindowDto,
};
use can_monitor_dbc::{BUILTIN_DEMO_DBC, DbcDatabase, DbcManager, DecodedMessageDto};
use can_monitor_driver::{
    BaudDetectResult, CanSession, CanSessionHandle, DeviceEntry, HwFilterConfigDto, LocalApiInfo,
    LocalApiServer, PeriodicTxTask, PlotSeriesDef, PlotSnapshotDto, PlotStore, ProtoHub,
    RelayConfigDto, ReplayEngine, ReplayStatusDto, SendFrameRequest, SessionReader,
    SessionStatusDto, StartChannelsRequest, StatsSnapshotDto, TesterPresentStatusDto, TriggerRule,
};
use can_monitor_log::{ExportTraceResult, LogFormat, RecorderStatusDto, export_frames_to_file};
use can_monitor_proto::canopen::{
    CanOpenSnapshotDto, EdsSummaryDto, SdoResultDto, build_nmt_frame, build_sync_frame,
};
use can_monitor_proto::j1939::{J1939SnapshotDto, build_bam_frames, build_request_pgn_frame};
use can_monitor_proto::uds::{
    IsoTpConfig, SecurityAlgo, UdsExchangeResultDto, UdsStepDto, UdsStepResultDto,
    compute_security_key,
};

struct AppState {
    session: Arc<Mutex<CanSession>>,
    reader: SessionReader,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    replay: Arc<Mutex<ReplayEngine>>,
    local_api: Mutex<Option<LocalApiServer>>,
}

impl AppState {
    fn new() -> Self {
        let session = CanSession::new();
        let reader = session.reader();
        let store = Arc::clone(&session.store);
        let dbc = Arc::clone(&session.dbc);
        let plot = Arc::clone(&session.plot);
        let proto = Arc::clone(&session.proto);
        let session_arc = Arc::new(Mutex::new(session));

        let api_handle = CanSessionHandle::from_parts(
            Arc::clone(&session_arc),
            reader.clone(),
            Arc::clone(&store),
            Arc::clone(&dbc),
            Arc::clone(&proto),
        );
        let local_api = match LocalApiServer::start_from_env(api_handle) {
            Ok(opt) => opt,
            Err(e) => {
                eprintln!("[can-monitor-api] disabled due to error: {e}");
                None
            }
        };

        Self {
            session: session_arc,
            reader,
            store,
            dbc,
            plot,
            proto,
            replay: Arc::new(Mutex::new(ReplayEngine::new())),
            local_api: Mutex::new(local_api),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SolvedTimingDto {
    timing: CustomTiming,
    actual_baud_hz: f64,
    sample_point_pct: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnrichedTraceRowDto {
    #[serde(flatten)]
    base: TraceRowDto,
    decoded: Option<DecodedMessageDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnrichedTraceWindowDto {
    total: usize,
    total_unfiltered: usize,
    start: usize,
    rows: Vec<EnrichedTraceRowDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnrichedMergeRowDto {
    #[serde(flatten)]
    base: MergeRowDto,
    decoded: Option<DecodedMessageDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnrichedMergeSnapshotDto {
    total: usize,
    current_epoch: u64,
    rows: Vec<EnrichedMergeRowDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EncodedDbcFrameDto {
    id: u32,
    is_extended: bool,
    is_fd: bool,
    dlc: u8,
    data: Vec<u8>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DbcPickResultDto {
    dbcs: Vec<DbcDatabase>,
    file_name: String,
    encoding: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EdsPickResultDto {
    eds: EdsSummaryDto,
    file_name: String,
    encoding: String,
}

async fn run_blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("worker task panicked: {e}"))?
}

#[tauri::command]
async fn scan_devices() -> Result<Vec<DeviceEntry>, String> {
    run_blocking(|| Ok(CanSession::list_devices())).await
}

#[tauri::command]
async fn connect_device(
    state: State<'_, AppState>,
    port_name: String,
) -> Result<SessionStatusDto, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || session.lock().unwrap().connect(&port_name)).await
}

#[tauri::command]
async fn disconnect_device(state: State<'_, AppState>) -> Result<SessionStatusDto, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let mut sess = session.lock().unwrap();
        sess.disconnect();
        Ok(sess.status())
    })
    .await
}

#[tauri::command]
async fn configure_and_start(
    state: State<'_, AppState>,
    req: StartChannelsRequest,
) -> Result<SessionStatusDto, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || session.lock().unwrap().configure_and_start(req)).await
}

#[tauri::command]
async fn stop_channels(state: State<'_, AppState>) -> Result<SessionStatusDto, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let mut sess = session.lock().unwrap();
        sess.stop_channels();
        Ok(sess.status())
    })
    .await
}

#[tauri::command]
fn get_status(state: State<'_, AppState>) -> SessionStatusDto {
    state.reader.status()
}

#[tauri::command]
fn get_stats(state: State<'_, AppState>) -> StatsSnapshotDto {
    state.reader.stats_snapshot()
}

#[tauri::command]
async fn send_frame(state: State<'_, AppState>, req: SendFrameRequest) -> Result<(), String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || session.lock().unwrap().send_frame(req)).await
}

#[tauri::command]
async fn set_periodic_tasks(
    state: State<'_, AppState>,
    tasks: Vec<PeriodicTxTask>,
) -> Result<(), String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || session.lock().unwrap().set_periodic_tasks(tasks)).await
}

#[tauri::command]
async fn set_trigger_rules(
    state: State<'_, AppState>,
    rules: Vec<TriggerRule>,
) -> Result<Vec<TriggerRule>, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let mut sess = session.lock().unwrap();
        sess.set_trigger_rules(rules);
        Ok(sess.get_trigger_rules())
    })
    .await
}

#[tauri::command]
async fn get_trigger_rules(state: State<'_, AppState>) -> Result<Vec<TriggerRule>, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || Ok(session.lock().unwrap().get_trigger_rules())).await
}

#[tauri::command]
async fn read_hw_filters(
    state: State<'_, AppState>,
    channel: u8,
) -> Result<HwFilterConfigDto, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || session.lock().unwrap().read_hw_filters(channel)).await
}

#[tauri::command]
async fn apply_hw_filters(
    state: State<'_, AppState>,
    cfg: HwFilterConfigDto,
) -> Result<HwFilterConfigDto, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || session.lock().unwrap().apply_hw_filters(cfg)).await
}

#[tauri::command]
async fn detect_baudrate(
    state: State<'_, AppState>,
    channel: u8,
    timeout_per_step_ms: Option<u64>,
) -> Result<BaudDetectResult, String> {
    let session = Arc::clone(&state.session);
    let ms = timeout_per_step_ms.unwrap_or(350);
    run_blocking(move || session.lock().unwrap().detect_baudrate(channel, ms)).await
}

#[tauri::command]
fn set_mock_traffic(state: State<'_, AppState>, fps: u32) -> SessionStatusDto {
    state.reader.set_mock_traffic_fps(fps);
    state.reader.status()
}

#[tauri::command]
fn clear_trace(state: State<'_, AppState>) -> SessionStatusDto {
    state.reader.clear_trace();
    state.plot.write().unwrap().clear_data();
    state.reader.status()
}

#[tauri::command]
fn get_trace_window(
    state: State<'_, AppState>,
    start: usize,
    count: usize,
    filter: Option<TraceFilter>,
) -> EnrichedTraceWindowDto {
    let flt = filter.unwrap_or_default();
    let TraceWindowDto {
        total,
        total_unfiltered,
        start,
        rows,
    } = state.store.read().unwrap().query_window(start, count, &flt);
    let dbc = state.dbc.read().unwrap();
    let enriched = rows
        .into_iter()
        .map(|base| {
            let decoded = dbc.decode_frame(base.channel, base.id, base.is_extended, &base.data);
            EnrichedTraceRowDto { base, decoded }
        })
        .collect();
    EnrichedTraceWindowDto {
        total,
        total_unfiltered,
        start,
        rows: enriched,
    }
}

#[tauri::command]
fn get_merge_rows(
    state: State<'_, AppState>,
    filter: Option<TraceFilter>,
) -> EnrichedMergeSnapshotDto {
    let flt = filter.unwrap_or_default();
    let MergeSnapshotDto {
        total,
        current_epoch,
        rows,
    } = state.store.read().unwrap().query_merge(&flt);
    let dbc = state.dbc.read().unwrap();
    let enriched = rows
        .into_iter()
        .map(|base| {
            let decoded = dbc.decode_frame(base.channel, base.id, base.is_extended, &base.data);
            EnrichedMergeRowDto { base, decoded }
        })
        .collect();
    EnrichedMergeSnapshotDto {
        total,
        current_epoch,
        rows: enriched,
    }
}

#[tauri::command]
fn calc_custom_timing(
    target_baud_hz: u32,
    sample_point_pct: f64,
) -> Result<SolvedTimingDto, String> {
    let timing =
        CustomTiming::solve(target_baud_hz, sample_point_pct).ok_or("no valid 60MHz timing")?;
    Ok(SolvedTimingDto {
        actual_baud_hz: timing.baud_hz().unwrap_or(0.0),
        sample_point_pct: timing.sample_point_pct().unwrap_or(0.0),
        timing,
    })
}

// ---------- Phase 3: DBC Database Commands ----------

#[tauri::command]
fn load_dbc_text(
    state: State<'_, AppState>,
    name: String,
    channel: Option<u8>,
    content: String,
) -> Result<Vec<DbcDatabase>, String> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.add_dbc(name, channel, &content)?;
    Ok(dbc.list())
}

#[tauri::command]
fn load_demo_dbc(
    state: State<'_, AppState>,
    channel: Option<u8>,
) -> Result<Vec<DbcDatabase>, String> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.add_dbc("demo_powertrain_fd.dbc".into(), channel, BUILTIN_DEMO_DBC)?;
    Ok(dbc.list())
}

#[tauri::command]
fn list_dbcs(state: State<'_, AppState>) -> Vec<DbcDatabase> {
    state.dbc.read().unwrap().list()
}

#[tauri::command]
fn remove_dbc(state: State<'_, AppState>, db_id: String) -> Vec<DbcDatabase> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.remove_dbc(&db_id);
    dbc.list()
}

#[tauri::command]
fn set_dbc_channel(
    state: State<'_, AppState>,
    db_id: String,
    channel: Option<u8>,
) -> Vec<DbcDatabase> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.set_channel(&db_id, channel);
    dbc.list()
}

#[tauri::command]
fn encode_dbc_message(
    state: State<'_, AppState>,
    db_id: String,
    id: u32,
    is_extended: bool,
    values: HashMap<String, f64>,
) -> Result<EncodedDbcFrameDto, String> {
    let dbc = state.dbc.read().unwrap();
    let (msg, data) = dbc.encode_message(&db_id, id, is_extended, &values)?;
    Ok(EncodedDbcFrameDto {
        id: msg.id,
        is_extended: msg.is_extended,
        is_fd: msg.is_fd,
        dlc: msg.dlc,
        data,
    })
}

// ---------- Phase 3: Real-time Signal Plot Commands ----------

#[tauri::command]
fn add_plot_series(
    state: State<'_, AppState>,
    def: PlotSeriesDef,
) -> Result<Vec<PlotSeriesDef>, String> {
    state.plot.write().unwrap().add_series(def)
}

#[tauri::command]
fn remove_plot_series(state: State<'_, AppState>, series_id: String) -> Vec<PlotSeriesDef> {
    state.plot.write().unwrap().remove_series(&series_id)
}

#[tauri::command]
fn list_plot_series(state: State<'_, AppState>) -> Vec<PlotSeriesDef> {
    state.plot.read().unwrap().list_defs()
}

#[tauri::command]
fn clear_plot_data(state: State<'_, AppState>) {
    state.plot.write().unwrap().clear_data();
}

#[tauri::command]
fn get_plot_snapshot(
    state: State<'_, AppState>,
    window_sec: f64,
    max_points: Option<usize>,
) -> PlotSnapshotDto {
    state
        .plot
        .read()
        .unwrap()
        .snapshot(window_sec, max_points.unwrap_or(1200))
}

#[tauri::command]
fn export_plot_csv(state: State<'_, AppState>) -> String {
    state.plot.read().unwrap().export_csv()
}

// ---------- Phase 3: Streaming Recorder & Replay Commands ----------

#[tauri::command]
async fn start_recording(
    state: State<'_, AppState>,
    path: Option<String>,
    format: LogFormat,
) -> Result<RecorderStatusDto, String> {
    let reader = state.reader.clone();
    run_blocking(move || {
        let target = path.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("recordings/capture_{ts}.{}", format.extension())
        });
        reader.start_recording(target, format)
    })
    .await
}

#[tauri::command]
async fn stop_recording(state: State<'_, AppState>) -> Result<RecorderStatusDto, String> {
    let reader = state.reader.clone();
    run_blocking(move || Ok(reader.stop_recording())).await
}

#[tauri::command]
fn get_recorder_status(state: State<'_, AppState>) -> RecorderStatusDto {
    state.reader.recorder_status()
}

#[tauri::command]
async fn replay_load_file(
    state: State<'_, AppState>,
    path: String,
) -> Result<ReplayStatusDto, String> {
    let replay = Arc::clone(&state.replay);
    run_blocking(move || replay.lock().unwrap().load_file(&path)).await
}

#[tauri::command]
async fn replay_load_text(
    state: State<'_, AppState>,
    filename: String,
    content: String,
) -> Result<ReplayStatusDto, String> {
    let replay = Arc::clone(&state.replay);
    run_blocking(move || replay.lock().unwrap().load_text(&filename, &content)).await
}

#[tauri::command]
fn replay_get_status(state: State<'_, AppState>) -> ReplayStatusDto {
    state.replay.lock().unwrap().status()
}

#[tauri::command]
fn replay_set_options(
    state: State<'_, AppState>,
    speed: f64,
    loop_enabled: bool,
    send_to_bus: bool,
) -> ReplayStatusDto {
    state
        .replay
        .lock()
        .unwrap()
        .set_options(speed, loop_enabled, send_to_bus)
}

#[tauri::command]
fn replay_start(state: State<'_, AppState>) -> Result<ReplayStatusDto, String> {
    let store = Arc::clone(&state.store);
    let dbc = Arc::clone(&state.dbc);
    let plot = Arc::clone(&state.plot);
    let proto = Arc::clone(&state.proto);
    let session = Arc::clone(&state.session);
    state.replay.lock().unwrap().start(store, dbc, plot, proto, move |frame| {
        session.lock().unwrap().send_raw_frame(frame)
    })
}

#[tauri::command]
fn replay_pause(state: State<'_, AppState>) -> ReplayStatusDto {
    state.replay.lock().unwrap().pause()
}

#[tauri::command]
fn replay_stop(state: State<'_, AppState>) -> ReplayStatusDto {
    state.replay.lock().unwrap().stop()
}

#[tauri::command]
fn replay_seek(state: State<'_, AppState>, index: usize) -> ReplayStatusDto {
    state.replay.lock().unwrap().seek(index)
}

#[tauri::command]
fn replay_step(state: State<'_, AppState>) -> Result<ReplayStatusDto, String> {
    let session = Arc::clone(&state.session);
    state
        .replay
        .lock()
        .unwrap()
        .step_one(&state.store, &state.dbc, &state.plot, &state.proto, move |frame| {
            session.lock().unwrap().send_raw_frame(frame)
        })
}

// ---------- Phase 4: CAN0 <-> CAN1 Bridge Relay ----------

#[tauri::command]
fn get_relay_config(state: State<'_, AppState>) -> RelayConfigDto {
    state.proto.relay_config()
}

#[tauri::command]
fn set_relay_config(
    state: State<'_, AppState>,
    can0_to_can1: bool,
    can1_to_can0: bool,
) -> RelayConfigDto {
    state.proto.set_relay(can0_to_can1, can1_to_can0)
}

// ---------- Phase 4: UDS Diagnostics (ISO 15765-2 + ISO 14229) ----------

#[tauri::command]
fn uds_set_virtual_ecu(state: State<'_, AppState>, cfg: IsoTpConfig, enabled: bool) -> bool {
    state.proto.set_virtual_ecu(&cfg, enabled)
}

#[tauri::command]
fn uds_get_virtual_ecu(state: State<'_, AppState>) -> bool {
    state.proto.virtual_ecu_enabled()
}

#[tauri::command]
async fn uds_exchange(
    state: State<'_, AppState>,
    cfg: IsoTpConfig,
    payload: Vec<u8>,
) -> Result<UdsExchangeResultDto, String> {
    let proto = Arc::clone(&state.proto);
    let store = Arc::clone(&state.store);
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        Ok(proto.uds_exchange(&cfg, &payload, &store, move |frame| {
            session.lock().unwrap().send_raw_frame(frame)
        }))
    })
    .await
}

#[tauri::command]
async fn uds_run_sequence(
    state: State<'_, AppState>,
    cfg: IsoTpConfig,
    steps: Vec<UdsStepDto>,
) -> Result<Vec<UdsStepResultDto>, String> {
    let proto = Arc::clone(&state.proto);
    let store = Arc::clone(&state.store);
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        Ok(proto.uds_run_sequence(&cfg, &steps, &store, move |frame| {
            session.lock().unwrap().send_raw_frame(frame)
        }))
    })
    .await
}

#[tauri::command]
fn uds_compute_key(seed: Vec<u8>, algo: SecurityAlgo, mask: u32) -> Vec<u8> {
    compute_security_key(&seed, algo, mask)
}

#[tauri::command]
fn uds_set_tester_present(
    state: State<'_, AppState>,
    cfg: IsoTpConfig,
    enabled: bool,
    interval_ms: u32,
) -> Result<TesterPresentStatusDto, String> {
    let session = Arc::clone(&state.session);
    let store = Arc::clone(&state.store);
    let proto = Arc::clone(&state.proto);
    state
        .proto
        .set_tester_present(cfg, enabled, interval_ms, move |frame| {
            if proto.virtual_ecu_enabled() {
                proto.observe(&frame);
                store.write().unwrap().push(frame);
                Ok(())
            } else {
                session.lock().unwrap().send_raw_frame(frame)
            }
        })
}

#[tauri::command]
fn uds_get_tester_present(state: State<'_, AppState>) -> TesterPresentStatusDto {
    state.proto.tester_present_status()
}

// ---------- Phase 4: CANopen (CiA 301 / 302 + EDS) ----------

#[tauri::command]
fn canopen_get_snapshot(state: State<'_, AppState>) -> CanOpenSnapshotDto {
    state.proto.canopen_snapshot()
}

#[tauri::command]
fn canopen_clear(state: State<'_, AppState>) {
    state.proto.canopen_clear();
}

#[tauri::command]
fn canopen_load_eds(
    state: State<'_, AppState>,
    name: String,
    content: String,
) -> Result<EdsSummaryDto, String> {
    state.proto.canopen_load_eds(name, &content)
}

#[tauri::command]
fn canopen_load_demo_eds(state: State<'_, AppState>) -> Result<EdsSummaryDto, String> {
    state.proto.canopen_load_demo_eds()
}

#[tauri::command]
async fn canopen_send_nmt(
    state: State<'_, AppState>,
    channel: u8,
    cmd: u8,
    node_id: u8,
) -> Result<(), String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let frame = build_nmt_frame(channel, cmd, node_id)?;
        session.lock().unwrap().send_raw_frame(frame)
    })
    .await
}

#[tauri::command]
async fn canopen_send_sync(state: State<'_, AppState>, channel: u8) -> Result<(), String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let frame = build_sync_frame(channel)?;
        session.lock().unwrap().send_raw_frame(frame)
    })
    .await
}

#[tauri::command]
async fn canopen_sdo_upload(
    state: State<'_, AppState>,
    channel: u8,
    node_id: u8,
    index: u16,
    sub_index: u8,
    timeout_ms: Option<u32>,
) -> Result<SdoResultDto, String> {
    let proto = Arc::clone(&state.proto);
    let session = Arc::clone(&state.session);
    let timeout = timeout_ms.unwrap_or(500);
    run_blocking(move || {
        Ok(proto.canopen_sdo_upload(channel, node_id, index, sub_index, timeout, move |frame| {
            session.lock().unwrap().send_raw_frame(frame)
        }))
    })
    .await
}

#[tauri::command]
async fn canopen_sdo_download(
    state: State<'_, AppState>,
    channel: u8,
    node_id: u8,
    index: u16,
    sub_index: u8,
    data: Vec<u8>,
    timeout_ms: Option<u32>,
) -> Result<SdoResultDto, String> {
    let proto = Arc::clone(&state.proto);
    let session = Arc::clone(&state.session);
    let timeout = timeout_ms.unwrap_or(500);
    run_blocking(move || {
        Ok(proto.canopen_sdo_download(
            channel,
            node_id,
            index,
            sub_index,
            &data,
            timeout,
            move |frame| session.lock().unwrap().send_raw_frame(frame),
        ))
    })
    .await
}

#[tauri::command]
fn canopen_inject_demo(state: State<'_, AppState>, channel: u8) -> CanOpenSnapshotDto {
    state.proto.inject_demo_canopen(channel, &state.store);
    state.proto.canopen_snapshot()
}

// ---------- Phase 4: SAE J1939 (PGN + BAM/RTS-CTS + DM1/DM2) ----------

#[tauri::command]
fn j1939_get_snapshot(state: State<'_, AppState>) -> J1939SnapshotDto {
    state.proto.j1939_snapshot()
}

#[tauri::command]
fn j1939_clear(state: State<'_, AppState>) {
    state.proto.j1939_clear();
}

#[tauri::command]
async fn j1939_request_pgn(
    state: State<'_, AppState>,
    channel: u8,
    target_pgn: u32,
    sa: u8,
    da: u8,
) -> Result<(), String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let frame = build_request_pgn_frame(channel, target_pgn, sa, da)?;
        session.lock().unwrap().send_raw_frame(frame)
    })
    .await
}

#[tauri::command]
async fn j1939_send_bam(
    state: State<'_, AppState>,
    channel: u8,
    target_pgn: u32,
    sa: u8,
    payload: Vec<u8>,
) -> Result<usize, String> {
    let session = Arc::clone(&state.session);
    run_blocking(move || {
        let frames = build_bam_frames(channel, target_pgn, sa, &payload)?;
        let count = frames.len();
        let sess = session.lock().unwrap();
        for f in frames {
            sess.send_raw_frame(f)?;
        }
        Ok(count)
    })
    .await
}

#[tauri::command]
fn j1939_inject_demo(state: State<'_, AppState>, channel: u8) -> J1939SnapshotDto {
    state.proto.inject_demo_j1939(channel, &state.store);
    state.proto.j1939_snapshot()
}

// ---------- Native File Dialogs & GBK/UTF-8 Smart Decoding ----------

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[tauri::command]
async fn pick_and_load_dbc(
    state: State<'_, AppState>,
    channel: Option<u8>,
) -> Result<Option<DbcPickResultDto>, String> {
    let Some(path) = files::pick_open_file("选择 DBC 数据库文件", "Vector DBC (*.dbc)", &["dbc", "txt"]).await else {
        return Ok(None);
    };
    let dbc = Arc::clone(&state.dbc);
    run_blocking(move || {
        let (content, encoding) = files::read_text_file_smart(&path)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("imported.dbc")
            .to_string();
        let mut mgr = dbc.write().unwrap();
        mgr.add_dbc(file_name.clone(), channel, &content)?;
        Ok(Some(DbcPickResultDto {
            dbcs: mgr.list(),
            file_name,
            encoding: encoding.to_string(),
        }))
    })
    .await
}

#[tauri::command]
async fn pick_and_load_eds(state: State<'_, AppState>) -> Result<Option<EdsPickResultDto>, String> {
    let Some(path) = files::pick_open_file(
        "选择 CANopen EDS/DCF 文件",
        "CANopen EDS/DCF (*.eds, *.dcf)",
        &["eds", "dcf", "ini", "txt"],
    )
    .await
    else {
        return Ok(None);
    };
    let proto = Arc::clone(&state.proto);
    run_blocking(move || {
        let (content, encoding) = files::read_text_file_smart(&path)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("imported.eds")
            .to_string();
        let eds = proto.canopen_load_eds(file_name.clone(), &content)?;
        Ok(Some(EdsPickResultDto {
            eds,
            file_name,
            encoding: encoding.to_string(),
        }))
    })
    .await
}

#[tauri::command]
async fn pick_and_load_replay(
    state: State<'_, AppState>,
) -> Result<Option<ReplayStatusDto>, String> {
    let Some(path) = files::pick_open_file(
        "选择 CAN/CAN-FD 日志文件",
        "CAN 日志 (*.asc, *.csv, *.zlog)",
        &["asc", "csv", "zlog", "txt"],
    )
    .await
    else {
        return Ok(None);
    };
    let replay = Arc::clone(&state.replay);
    run_blocking(move || {
        let path_str = path.to_string_lossy().into_owned();
        let st = replay.lock().unwrap().load_file(&path_str)?;
        Ok(Some(st))
    })
    .await
}

#[tauri::command]
async fn export_trace_dialog(
    state: State<'_, AppState>,
    format: LogFormat,
    filter: Option<TraceFilter>,
    include_dbc: Option<bool>,
) -> Result<Option<ExportTraceResult>, String> {
    let frames = state.store.read().unwrap().collect_frames(filter.as_ref());
    if frames.is_empty() {
        return Err("当前无可导出的报文（缓存为空或过滤条件无匹配）".into());
    }

    let ext = format.extension();
    let default_name = format!("can_monitor_trace_{}.{ext}", unix_now_secs());
    let filter_label = match format {
        LogFormat::Asc => "Vector ASCII (*.asc)",
        LogFormat::Csv => "CSV 表格 (*.csv)",
        LogFormat::Zlog => "CAN Monitor 二进制日志 (*.zlog)",
    };
    let Some(path) =
        files::pick_save_file("导出监控报文", &default_name, filter_label, &[ext]).await
    else {
        return Ok(None);
    };

    let dbc = Arc::clone(&state.dbc);
    let want_dbc = include_dbc.unwrap_or(true) && format == LogFormat::Csv;
    run_blocking(move || {
        let final_path = if path.extension().is_none() {
            path.with_extension(ext)
        } else {
            path
        };
        let dbc_notes: Option<Vec<String>> = if want_dbc {
            let guard = dbc.read().unwrap();
            if guard.list().is_empty() {
                None
            } else {
                Some(
                    frames
                        .iter()
                        .map(|f| {
                            guard
                                .decode_frame(f.channel, f.id, f.is_extended, f.payload())
                                .map(|m| {
                                    let sigs: Vec<String> = m
                                        .signals
                                        .into_iter()
                                        .map(|s| format!("{}={}", s.name, s.formatted))
                                        .collect();
                                    if sigs.is_empty() {
                                        m.message_name
                                    } else {
                                        format!("{}: {}", m.message_name, sigs.join("; "))
                                    }
                                })
                                .unwrap_or_default()
                        })
                        .collect(),
                )
            }
        } else {
            None
        };
        let res = export_frames_to_file(&final_path, format, &frames, dbc_notes.as_deref())?;
        Ok(Some(res))
    })
    .await
}

#[tauri::command]
async fn pick_record_save_path(format: LogFormat) -> Result<Option<String>, String> {
    let ext = format.extension();
    let default_name = format!("capture_{}.{ext}", unix_now_secs());
    let filter_label = match format {
        LogFormat::Asc => "Vector ASCII (*.asc)",
        LogFormat::Csv => "CSV 表格 (*.csv)",
        LogFormat::Zlog => "CAN Monitor 二进制日志 (*.zlog)",
    };
    let picked = files::pick_save_file("选择录制日志保存路径", &default_name, filter_label, &[ext]).await;
    Ok(picked.map(|p| {
        if p.extension().is_none() {
            p.with_extension(ext).to_string_lossy().into_owned()
        } else {
            p.to_string_lossy().into_owned()
        }
    }))
}

#[tauri::command]
async fn save_plot_csv_dialog(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let default_name = format!("can_monitor_plot_{}.csv", unix_now_secs());
    let Some(path) = files::pick_save_file("导出曲线数据 (CSV)", &default_name, "CSV (*.csv)", &["csv"]).await else {
        return Ok(None);
    };
    let csv = state.plot.read().unwrap().export_csv();
    run_blocking(move || {
        let final_path = if path.extension().is_none() {
            path.with_extension("csv")
        } else {
            path
        };
        std::fs::write(&final_path, csv.as_bytes())
            .map_err(|e| format!("写入 CSV 失败: {e}"))?;
        Ok(Some(final_path.to_string_lossy().into_owned()))
    })
    .await
}

#[tauri::command]
async fn save_png_dialog(data_url: String) -> Result<Option<String>, String> {
    let default_name = format!("can_monitor_plot_{}.png", unix_now_secs());
    let Some(path) = files::pick_save_file("导出曲线截图 (PNG)", &default_name, "PNG 图像 (*.png)", &["png"]).await else {
        return Ok(None);
    };
    run_blocking(move || {
        let bytes = files::decode_data_url_base64(&data_url)?;
        let final_path = if path.extension().is_none() {
            path.with_extension("png")
        } else {
            path
        };
        std::fs::write(&final_path, &bytes).map_err(|e| format!("写入 PNG 失败: {e}"))?;
        Ok(Some(final_path.to_string_lossy().into_owned()))
    })
    .await
}

#[tauri::command]
async fn save_json_dialog(
    default_name: String,
    json_content: String,
) -> Result<Option<String>, String> {
    let name = if default_name.trim().is_empty() {
        "can_monitor_tx_preset.json".to_string()
    } else {
        default_name
    };
    let Some(path) = files::pick_save_file("保存发送方案 (JSON)", &name, "JSON (*.json)", &["json"]).await else {
        return Ok(None);
    };
    run_blocking(move || {
        let final_path = if path.extension().is_none() {
            path.with_extension("json")
        } else {
            path
        };
        std::fs::write(&final_path, json_content.as_bytes())
            .map_err(|e| format!("保存 JSON 失败: {e}"))?;
        Ok(Some(final_path.to_string_lossy().into_owned()))
    })
    .await
}

#[tauri::command]
async fn open_json_dialog() -> Result<Option<String>, String> {
    let Some(path) = files::pick_open_file("导入发送方案 (JSON)", "JSON (*.json)", &["json"]).await else {
        return Ok(None);
    };
    run_blocking(move || {
        let (content, _enc) = files::read_text_file_smart(&path)?;
        Ok(Some(content))
    })
    .await
}

#[tauri::command]
fn get_local_api_info(state: State<'_, AppState>) -> Option<LocalApiInfo> {
    state
        .local_api
        .lock()
        .unwrap()
        .as_ref()
        .map(LocalApiServer::info)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            scan_devices,
            connect_device,
            disconnect_device,
            configure_and_start,
            stop_channels,
            get_status,
            get_stats,
            send_frame,
            set_periodic_tasks,
            set_trigger_rules,
            get_trigger_rules,
            read_hw_filters,
            apply_hw_filters,
            detect_baudrate,
            set_mock_traffic,
            clear_trace,
            get_trace_window,
            get_merge_rows,
            calc_custom_timing,
            load_dbc_text,
            load_demo_dbc,
            list_dbcs,
            remove_dbc,
            set_dbc_channel,
            encode_dbc_message,
            add_plot_series,
            remove_plot_series,
            list_plot_series,
            clear_plot_data,
            get_plot_snapshot,
            export_plot_csv,
            start_recording,
            stop_recording,
            get_recorder_status,
            replay_load_file,
            replay_load_text,
            replay_get_status,
            replay_set_options,
            replay_start,
            replay_pause,
            replay_stop,
            replay_seek,
            replay_step,
            get_relay_config,
            set_relay_config,
            uds_set_virtual_ecu,
            uds_get_virtual_ecu,
            uds_exchange,
            uds_run_sequence,
            uds_compute_key,
            uds_set_tester_present,
            uds_get_tester_present,
            canopen_get_snapshot,
            canopen_clear,
            canopen_load_eds,
            canopen_load_demo_eds,
            canopen_send_nmt,
            canopen_send_sync,
            canopen_sdo_upload,
            canopen_sdo_download,
            canopen_inject_demo,
            j1939_get_snapshot,
            j1939_clear,
            j1939_request_pgn,
            j1939_send_bam,
            j1939_inject_demo,
            pick_and_load_dbc,
            pick_and_load_eds,
            pick_and_load_replay,
            pick_record_save_path,
            export_trace_dialog,
            save_plot_csv_dialog,
            save_png_dialog,
            save_json_dialog,
            open_json_dialog,
            get_local_api_info,
        ])
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { .. } if window.label() == "main" => {
                if let Some(mut srv) = window.state::<AppState>().local_api.lock().unwrap().take() {
                    srv.stop();
                }
                for (label, w) in window.app_handle().webview_windows() {
                    if label != "main" {
                        let _ = w.close();
                    }
                }
            }
            WindowEvent::Destroyed => {
                if let Some(panel_id) = window.label().strip_prefix("panel-") {
                    let _ = window.app_handle().emit(
                        "can-monitor:detached-changed",
                        serde_json::json!({ "panelId": panel_id, "detached": false }),
                    );
                }
            }
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("error while running can_monitor");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase3_ipc_json_wire_shapes_match_typescript() {
        let raw_json = r##"{
            "seriesId": "raw:100:0:16",
            "label": "RawRPM",
            "color": "#38bdf8",
            "unit": "rpm",
            "channel": null,
            "msgId": 256,
            "isExtended": false,
            "source": {
                "kind": "rawBits",
                "startBit": 0,
                "length": 16,
                "isBigEndian": false,
                "isSigned": false,
                "factor": 0.5,
                "offset": 0.0
            }
        }"##;
        let def: PlotSeriesDef = serde_json::from_str(raw_json).expect("RawBits JSON must deserialize");
        assert_eq!(def.msg_id, 0x100);

        let dbc_json = r##"{
            "seriesId": "dbc:100:BusVoltageV",
            "label": "VCU_DriveCmd.BusVoltageV",
            "color": "#34d399",
            "unit": "V",
            "channel": 0,
            "msgId": 256,
            "isExtended": false,
            "source": {
                "kind": "dbcSignal",
                "signalName": "BusVoltageV"
            }
        }"##;
        let def2: PlotSeriesDef = serde_json::from_str(dbc_json).expect("DbcSignal JSON must deserialize");
        assert_eq!(def2.channel, Some(0));

        let fmt: LogFormat = serde_json::from_str("\"zlog\"").unwrap();
        assert_eq!(fmt, LogFormat::Zlog);

        let isotp_json = r##"{
            "channel": 0,
            "txId": 2016,
            "rxId": 2024,
            "isExtended": false,
            "isFd": true,
            "isBrs": true,
            "txDl": 64,
            "padEnabled": true,
            "padByte": 85,
            "blockSize": 0,
            "stMin": 0,
            "p2Ms": 500,
            "p2StarMs": 5000,
            "nCrMs": 1000
        }"##;
        let cfg: IsoTpConfig = serde_json::from_str(isotp_json).expect("IsoTpConfig JSON must deserialize");
        assert_eq!(cfg.tx_id, 0x7E0);
        assert_eq!(cfg.tx_dl, 64);

        let algo: SecurityAlgo = serde_json::from_str("\"xorMask\"").unwrap();
        assert_eq!(algo, SecurityAlgo::XorMask);
    }
}
