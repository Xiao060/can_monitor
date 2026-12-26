mod files;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use can_monitor_core::CustomTiming;
use can_monitor_core::store::{
    FrameStore, MergeRowDto, MergeSnapshotDto, TraceFilter, TraceRowDto, TraceWindowDto,
};
use can_monitor_dbc::{
    BUILTIN_DEMO_DBC, ChannelSuggestionDto, DatabaseFormat, DbcDatabase, DbcManager,
    DecodedMessageDto,
};
use can_monitor_driver::{
    BaudDetectResult, CanSession, CanSessionHandle, DeviceEntry, HwFilterConfigDto, LocalApiInfo,
    LocalApiServer, PeriodicTxTask, PlotSeriesDef, PlotSnapshotDto, PlotStore, ProtoHub,
    RelayConfigDto, SendFrameRequest, SessionReader, SessionStatusDto, StartChannelsRequest,
    StatsSnapshotDto, TesterPresentStatusDto, TriggerRule, resolve_security_key,
};
use can_monitor_log::{
    CddDb, CddSummaryDto, ExportTraceResult, LogFormat, OfflineLogMetaDto, OfflineLogStore,
    OfflineSearchResultDto, OfflineSort, export_frames_to_file, parse_cdd,
};
use can_monitor_proto::canopen::{
    CanOpenSnapshotDto, EdsSummaryDto, SdoResultDto, build_nmt_frame, build_sync_frame,
};
use can_monitor_proto::flash::{
    FirmwareImageSummaryDto, SeedKeyProviderConfig, UdsFlashConfig, UdsFlashStatusDto,
};
use can_monitor_proto::j1939::{J1939SnapshotDto, build_bam_frames, build_request_pgn_frame};
use can_monitor_proto::uds::{
    IsoTpConfig, SecurityAlgo, UdsExchangeResultDto, UdsStepDto, UdsStepResultDto,
    compute_security_key,
};

#[derive(Default)]
struct OfflineImportState {
    loading: AtomicBool,
    progress_milli: AtomicU32,
    cancel: AtomicBool,
    file_name: Mutex<Option<String>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogImportProgressDto {
    loading: bool,
    progress: f32,
    file_name: Option<String>,
}

struct AppState {
    session: Arc<Mutex<CanSession>>,
    reader: SessionReader,
    store: Arc<RwLock<FrameStore>>,
    dbc: Arc<RwLock<DbcManager>>,
    plot: Arc<RwLock<PlotStore>>,
    proto: Arc<ProtoHub>,
    offline_log: Arc<RwLock<Option<OfflineLogStore>>>,
    offline_import: Arc<OfflineImportState>,
    cdd: Arc<RwLock<Option<CddDb>>>,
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
            offline_log: Arc::new(RwLock::new(None)),
            offline_import: Arc::new(OfflineImportState::default()),
            cdd: Arc::new(RwLock::new(None)),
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
    format: DatabaseFormat,
    cluster_count: usize,
    auto_mapped_channels: usize,
    warnings: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArxmlMapResultDto {
    dbcs: Vec<DbcDatabase>,
    suggestions: Vec<ChannelSuggestionDto>,
    mapped_channels: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CddLoadResultDto {
    cdd: CddSummaryDto,
    offline_meta: Option<OfflineLogMetaDto>,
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

fn enrich_trace_window(win: TraceWindowDto, dbc: &DbcManager) -> EnrichedTraceWindowDto {
    let enriched = win
        .rows
        .into_iter()
        .map(|base| {
            let decoded = if base.is_error || base.diag_type.is_some() {
                None
            } else {
                dbc.decode_frame(base.channel, base.id, base.is_extended, &base.data)
            };
            EnrichedTraceRowDto { base, decoded }
        })
        .collect();
    EnrichedTraceWindowDto {
        total: win.total,
        total_unfiltered: win.total_unfiltered,
        start: win.start,
        rows: enriched,
    }
}

fn enrich_merge_snapshot(snap: MergeSnapshotDto, dbc: &DbcManager) -> EnrichedMergeSnapshotDto {
    let enriched = snap
        .rows
        .into_iter()
        .map(|base| {
            let decoded = dbc.decode_frame(base.channel, base.id, base.is_extended, &base.data);
            EnrichedMergeRowDto { base, decoded }
        })
        .collect();
    EnrichedMergeSnapshotDto {
        total: snap.total,
        current_epoch: snap.current_epoch,
        rows: enriched,
    }
}

#[tauri::command]
fn get_trace_window(
    state: State<'_, AppState>,
    start: usize,
    count: usize,
    filter: Option<TraceFilter>,
) -> EnrichedTraceWindowDto {
    let flt = filter.unwrap_or_default();
    let win = state.store.read().unwrap().query_window(start, count, &flt);
    let dbc = state.dbc.read().unwrap();
    enrich_trace_window(win, &dbc)
}

#[tauri::command]
fn get_merge_rows(
    state: State<'_, AppState>,
    filter: Option<TraceFilter>,
) -> EnrichedMergeSnapshotDto {
    let flt = filter.unwrap_or_default();
    let snap = state.store.read().unwrap().query_merge(&flt);
    let dbc = state.dbc.read().unwrap();
    enrich_merge_snapshot(snap, &dbc)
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

// ---------- Phase 3: DBC & AUTOSAR ARXML Database Commands ----------

fn collect_observed_ids(
    store: &Arc<RwLock<FrameStore>>,
    offline_log: &Arc<RwLock<Option<OfflineLogStore>>>,
    source: Option<&str>,
) -> BTreeMap<u8, HashSet<u32>> {
    match source {
        Some("live") => store.read().unwrap().observed_ids_by_channel(),
        Some("offline") => offline_log
            .read()
            .unwrap()
            .as_ref()
            .map(OfflineLogStore::observed_ids_by_channel)
            .unwrap_or_default(),
        _ => {
            if let Some(ref off) = *offline_log.read().unwrap() {
                let ids = off.observed_ids_by_channel();
                if !ids.is_empty() {
                    return ids;
                }
            }
            store.read().unwrap().observed_ids_by_channel()
        }
    }
}

#[tauri::command]
fn load_dbc_text(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    channel: Option<u8>,
    content: String,
) -> Result<Vec<DbcDatabase>, String> {
    let mut dbc = state.dbc.write().unwrap();
    let imp = dbc.add_database(name, channel, &content)?;
    if imp.format == DatabaseFormat::Arxml {
        let obs = collect_observed_ids(&state.store, &state.offline_log, None);
        if !obs.is_empty() {
            dbc.auto_map_arxml_channels(&obs);
        }
    }
    let list = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    Ok(list)
}

#[tauri::command]
fn load_demo_dbc(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: Option<u8>,
) -> Result<Vec<DbcDatabase>, String> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.add_dbc("demo_powertrain_fd.dbc".into(), channel, BUILTIN_DEMO_DBC)?;
    let list = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    Ok(list)
}

#[tauri::command]
fn list_dbcs(state: State<'_, AppState>) -> Vec<DbcDatabase> {
    state.dbc.read().unwrap().list()
}

#[tauri::command]
fn remove_dbc(app: AppHandle, state: State<'_, AppState>, db_id: String) -> Vec<DbcDatabase> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.remove_dbc(&db_id);
    let list = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    list
}

#[tauri::command]
fn remove_dbc_source_file(
    app: AppHandle,
    state: State<'_, AppState>,
    source_file: String,
) -> Vec<DbcDatabase> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.remove_source_file(&source_file);
    let list = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    list
}

#[tauri::command]
fn set_dbc_channel(
    app: AppHandle,
    state: State<'_, AppState>,
    db_id: String,
    channel: Option<u8>,
) -> Vec<DbcDatabase> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.set_channel(&db_id, channel);
    let list = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    list
}

#[tauri::command]
fn set_dbc_active(
    app: AppHandle,
    state: State<'_, AppState>,
    db_id: String,
    active: bool,
) -> Vec<DbcDatabase> {
    let mut dbc = state.dbc.write().unwrap();
    dbc.set_active(&db_id, active);
    let list = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    list
}

#[tauri::command]
fn get_arxml_channel_suggestions(
    state: State<'_, AppState>,
    source: Option<String>,
) -> Vec<ChannelSuggestionDto> {
    let obs = collect_observed_ids(&state.store, &state.offline_log, source.as_deref());
    state.dbc.read().unwrap().suggest_arxml_channels(&obs)
}

#[tauri::command]
fn auto_map_arxml_channels(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Option<String>,
) -> ArxmlMapResultDto {
    let obs = collect_observed_ids(&state.store, &state.offline_log, source.as_deref());
    let mut dbc = state.dbc.write().unwrap();
    let (suggestions, mapped_channels) = dbc.auto_map_arxml_channels(&obs);
    let dbcs = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    ArxmlMapResultDto {
        dbcs,
        suggestions,
        mapped_channels,
    }
}

#[tauri::command]
fn apply_arxml_channel_map(
    app: AppHandle,
    state: State<'_, AppState>,
    mappings: HashMap<u8, String>,
    source: Option<String>,
) -> ArxmlMapResultDto {
    let obs = collect_observed_ids(&state.store, &state.offline_log, source.as_deref());
    let mut dbc = state.dbc.write().unwrap();
    let btree: BTreeMap<u8, String> = mappings
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .collect();
    let mapped_channels = btree.len();
    dbc.set_arxml_channel_map(btree);
    let suggestions = dbc.suggest_arxml_channels(&obs);
    let dbcs = dbc.list();
    let _ = app.emit("can-monitor:dbcs-changed", true);
    ArxmlMapResultDto {
        dbcs,
        suggestions,
        mapped_channels,
    }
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

// ---------- Offline Log Viewer (BLF / ASC / CSV / ZLOG) Commands ----------

async fn load_offline_path(
    app: AppHandle,
    offline_log: Arc<RwLock<Option<OfflineLogStore>>>,
    import_state: Arc<OfflineImportState>,
    dbc: Arc<RwLock<DbcManager>>,
    cdd: Arc<RwLock<Option<CddDb>>>,
    path: PathBuf,
) -> Result<OfflineLogMetaDto, String> {
    if import_state
        .loading
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("已有日志文件正在导入中，请等待完成或先取消".into());
    }
    import_state.cancel.store(false, Ordering::Release);
    import_state.progress_milli.store(0, Ordering::Release);
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    *import_state.file_name.lock().unwrap() = Some(fname);

    let imp = Arc::clone(&import_state);
    let active_cdd = cdd.read().unwrap().clone().filter(|c| c.active());
    let res = run_blocking(move || {
        let mut on_progress = |p: f32| {
            let m = (p.clamp(0.0, 1.0) * 1000.0).round() as u32;
            imp.progress_milli.store(m, Ordering::Relaxed);
        };
        let mut loaded = OfflineLogStore::load_file(&path, &mut on_progress, &imp.cancel)?;
        if let Some(ref c) = active_cdd {
            let _ = loaded.apply_cdd(c);
        }
        imp.loading.store(false, Ordering::Release);
        Ok(loaded)
    })
    .await;

    match res {
        Ok(store) => {
            let obs = store.observed_ids_by_channel();
            let meta = store.meta();
            *offline_log.write().unwrap() = Some(store);
            // Automatically map ARXML clusters (>90% precision) to the loaded log's channels
            let mapped = {
                let mut mgr = dbc.write().unwrap();
                if mgr.has_arxml() && !obs.is_empty() {
                    let (_, n) = mgr.auto_map_arxml_channels(&obs);
                    n
                } else {
                    0
                }
            };
            if mapped > 0 {
                let _ = app.emit("can-monitor:dbcs-changed", true);
            }
            let _ = app.emit("can-monitor:offline-log-changed", &meta);
            Ok(meta)
        }
        Err(e) => {
            import_state.loading.store(false, Ordering::Release);
            Err(e)
        }
    }
}

#[tauri::command]
async fn import_log_dialog(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<OfflineLogMetaDto>, String> {
    let Some(path) = files::pick_open_file(
        "导入 CAN/CAN-FD 日志文件",
        "CAN 日志 (*.blf, *.asc, *.csv, *.zlog)",
        &["blf", "asc", "csv", "zlog", "txt"],
    )
    .await
    else {
        return Ok(None);
    };
    let meta = load_offline_path(
        app,
        Arc::clone(&state.offline_log),
        Arc::clone(&state.offline_import),
        Arc::clone(&state.dbc),
        Arc::clone(&state.cdd),
        path,
    )
    .await?;
    Ok(Some(meta))
}

#[tauri::command]
async fn import_log_file(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<OfflineLogMetaDto, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("日志路径为空".into());
    }
    load_offline_path(
        app,
        Arc::clone(&state.offline_log),
        Arc::clone(&state.offline_import),
        Arc::clone(&state.dbc),
        Arc::clone(&state.cdd),
        PathBuf::from(trimmed),
    )
    .await
}

#[tauri::command]
fn cancel_log_import(state: State<'_, AppState>) {
    state.offline_import.cancel.store(true, Ordering::Release);
}

#[tauri::command]
fn get_log_import_progress(state: State<'_, AppState>) -> LogImportProgressDto {
    LogImportProgressDto {
        loading: state.offline_import.loading.load(Ordering::Acquire),
        progress: state.offline_import.progress_milli.load(Ordering::Relaxed) as f32 / 1000.0,
        file_name: state.offline_import.file_name.lock().unwrap().clone(),
    }
}

#[tauri::command]
fn get_offline_log_meta(state: State<'_, AppState>) -> Option<OfflineLogMetaDto> {
    state
        .offline_log
        .read()
        .unwrap()
        .as_ref()
        .map(OfflineLogStore::meta)
}

#[tauri::command]
fn close_offline_log(app: AppHandle, state: State<'_, AppState>) {
    *state.offline_log.write().unwrap() = None;
    let _ = app.emit("can-monitor:offline-log-changed", Option::<OfflineLogMetaDto>::None);
}

#[tauri::command]
fn get_offline_trace_window(
    state: State<'_, AppState>,
    start: usize,
    count: usize,
    filter: Option<TraceFilter>,
    sort: Option<OfflineSort>,
) -> EnrichedTraceWindowDto {
    let flt = filter.unwrap_or_default();
    let srt = sort.unwrap_or_default();
    let guard = state.offline_log.read().unwrap();
    let Some(offline) = guard.as_ref() else {
        return EnrichedTraceWindowDto {
            total: 0,
            total_unfiltered: 0,
            start,
            rows: Vec::new(),
        };
    };
    let win = offline.query_window(start, count, &flt, srt);
    let dbc = state.dbc.read().unwrap();
    enrich_trace_window(win, &dbc)
}

#[tauri::command]
fn get_offline_merge_rows(
    state: State<'_, AppState>,
    filter: Option<TraceFilter>,
) -> EnrichedMergeSnapshotDto {
    let flt = filter.unwrap_or_default();
    let guard = state.offline_log.read().unwrap();
    let Some(offline) = guard.as_ref() else {
        return EnrichedMergeSnapshotDto {
            total: 0,
            current_epoch: 0,
            rows: Vec::new(),
        };
    };
    let snap = offline.query_merge(&flt);
    let dbc = state.dbc.read().unwrap();
    enrich_merge_snapshot(snap, &dbc)
}

#[tauri::command]
fn search_offline_trace(
    state: State<'_, AppState>,
    query: String,
    from_pos: usize,
    forward: bool,
    filter: Option<TraceFilter>,
    sort: Option<OfflineSort>,
) -> OfflineSearchResultDto {
    let flt = filter.unwrap_or_default();
    let srt = sort.unwrap_or_default();
    let guard = state.offline_log.read().unwrap();
    let Some(offline) = guard.as_ref() else {
        return OfflineSearchResultDto {
            found: false,
            view_index: None,
            seq: None,
            ordinal: 0,
            total_matches: 0,
        };
    };
    offline.search_in_view(&query, from_pos, forward, &flt, srt)
}

#[tauri::command]
fn jump_offline_time(
    state: State<'_, AppState>,
    target_sec: f64,
    filter: Option<TraceFilter>,
    sort: Option<OfflineSort>,
) -> OfflineSearchResultDto {
    let flt = filter.unwrap_or_default();
    let srt = sort.unwrap_or_default();
    let guard = state.offline_log.read().unwrap();
    let Some(offline) = guard.as_ref() else {
        return OfflineSearchResultDto {
            found: false,
            view_index: None,
            seq: None,
            ordinal: 0,
            total_matches: 0,
        };
    };
    offline.jump_to_time(target_sec, &flt, srt)
}

#[tauri::command]
async fn plot_offline_series(
    app: AppHandle,
    state: State<'_, AppState>,
    def: PlotSeriesDef,
) -> Result<Vec<PlotSeriesDef>, String> {
    let offline_arc = Arc::clone(&state.offline_log);
    let plot_arc = Arc::clone(&state.plot);
    let dbc_arc = Arc::clone(&state.dbc);
    let defs = run_blocking(move || {
        let offline_guard = offline_arc.read().unwrap();
        let Some(offline) = offline_guard.as_ref() else {
            return Err("未加载离线日志".into());
        };
        let dbc_guard = dbc_arc.read().unwrap();
        let mut plot = plot_arc.write().unwrap();
        plot.ingest_offline_series(def, offline, &dbc_guard)
    })
    .await?;
    let _ = app.emit("can-monitor:plot-full-window", true);
    Ok(defs)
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

// ---------- UDS Bootloader Flasher (HEX / S19 / VBF / BIN + 34/36/37 + Seed-Key) ----------

#[tauri::command]
async fn uds_flash_pick_firmware(
    state: State<'_, AppState>,
    bin_base_address: u32,
) -> Result<Option<FirmwareImageSummaryDto>, String> {
    let Some(path) = files::pick_open_file(
        "选择 ECU 固件文件（Intel HEX / S-Record / VBF / BIN）",
        "ECU 固件 (*.hex, *.s19, *.s28, *.s37, *.srec, *.mot, *.vbf, *.bin)",
        &["hex", "ihex", "ihx", "s19", "s28", "s37", "srec", "sre", "mot", "vbf", "bin"],
    )
    .await
    else {
        return Ok(None);
    };
    let proto = Arc::clone(&state.proto);
    run_blocking(move || {
        let raw = std::fs::read(&path)
            .map_err(|e| format!("读取固件文件 {} 失败: {e}", path.display()))?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("firmware.bin")
            .to_string();
        let file_path = Some(path.to_string_lossy().into_owned());
        proto
            .load_firmware_bytes(&raw, file_name, file_path, bin_base_address)
            .map(Some)
    })
    .await
}

#[tauri::command]
fn uds_flash_load_demo_firmware(state: State<'_, AppState>) -> Result<FirmwareImageSummaryDto, String> {
    state.proto.load_demo_firmware()
}

#[tauri::command]
fn uds_flash_list_firmwares(state: State<'_, AppState>) -> Vec<FirmwareImageSummaryDto> {
    state.proto.list_firmwares()
}

#[tauri::command]
fn uds_flash_remove_firmware(state: State<'_, AppState>, image_id: String) {
    state.proto.remove_firmware(&image_id);
}

#[tauri::command]
async fn uds_flash_pick_seed_key_lib() -> Result<Option<String>, String> {
    let path = files::pick_open_file(
        "选择 Vector / TSMaster Seed-Key 算法库 (GenerateKeyEx)",
        "Seed-Key 动态库 (*.dll, *.so, *.dylib)",
        &["dll", "so", "dylib"],
    )
    .await;
    Ok(path.map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
async fn uds_flash_test_seed_key(
    provider: SeedKeyProviderConfig,
    seed: Vec<u8>,
    security_level: u8,
) -> Result<Vec<u8>, String> {
    run_blocking(move || resolve_security_key(&provider, &seed, security_level)).await
}

#[tauri::command]
fn uds_flash_start(
    app: AppHandle,
    state: State<'_, AppState>,
    cfg: UdsFlashConfig,
) -> Result<UdsFlashStatusDto, String> {
    if state.proto.is_flash_running() {
        return Err("已有 UDS 刷写任务正在运行，请先等待完成或点击中止".into());
    }
    if cfg.app_image_id.trim().is_empty() {
        return Err("请先选择或加载目标应用固件".into());
    }
    let proto = Arc::clone(&state.proto);
    let store = Arc::clone(&state.store);
    let session = Arc::clone(&state.session);

    std::thread::Builder::new()
        .name("uds-flasher".into())
        .spawn(move || {
            let bus_send = Arc::new(move |frame| session.lock().unwrap().send_raw_frame(frame));
            let res = proto.run_uds_flash(cfg, &store, bus_send, |st| {
                let _ = app.emit("can-monitor:uds-flash-progress", st);
            });
            if let Err(err_msg) = res {
                let mut st = proto.flash_status();
                st.state = can_monitor_proto::flash::FlashRunState::Failed;
                st.phase = "启动失败".into();
                st.error = Some(err_msg);
                let _ = app.emit("can-monitor:uds-flash-progress", &st);
            }
        })
        .map_err(|e| format!("启动 UDS 刷写后台线程失败: {e}"))?;

    Ok(state.proto.flash_status())
}

#[tauri::command]
fn uds_flash_cancel(state: State<'_, AppState>) -> UdsFlashStatusDto {
    state.proto.cancel_flash();
    state.proto.flash_status()
}

#[tauri::command]
fn uds_flash_get_status(state: State<'_, AppState>) -> UdsFlashStatusDto {
    state.proto.flash_status()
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
    app: AppHandle,
    state: State<'_, AppState>,
    channel: Option<u8>,
) -> Result<Option<DbcPickResultDto>, String> {
    let Some(path) = files::pick_open_file(
        "选择 DBC / AUTOSAR ARXML 数据库文件",
        "CAN 数据库 (*.dbc, *.arxml)",
        &["dbc", "arxml", "txt"],
    )
    .await
    else {
        return Ok(None);
    };
    let dbc = Arc::clone(&state.dbc);
    let store = Arc::clone(&state.store);
    let offline_log = Arc::clone(&state.offline_log);
    let res = run_blocking(move || {
        let (content, encoding) = files::read_text_file_smart(&path)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("imported.dbc")
            .to_string();
        let mut mgr = dbc.write().unwrap();
        let imp = mgr.add_database(file_name.clone(), channel, &content)?;
        let auto_mapped_channels = if imp.format == DatabaseFormat::Arxml {
            let obs = collect_observed_ids(&store, &offline_log, None);
            if !obs.is_empty() {
                mgr.auto_map_arxml_channels(&obs).1
            } else {
                0
            }
        } else {
            0
        };
        Ok(DbcPickResultDto {
            dbcs: mgr.list(),
            file_name,
            encoding: encoding.to_string(),
            format: imp.format,
            cluster_count: imp.cluster_count,
            auto_mapped_channels,
            warnings: imp.warnings,
        })
    })
    .await?;
    let _ = app.emit("can-monitor:dbcs-changed", true);
    Ok(Some(res))
}

#[tauri::command]
async fn pick_and_load_cdd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<CddLoadResultDto>, String> {
    let Some(path) = files::pick_open_file(
        "选择 Vector CANdela CDD 诊断描述文件",
        "CANdela CDD (*.cdd, *.xml)",
        &["cdd", "xml"],
    )
    .await
    else {
        return Ok(None);
    };
    let cdd_arc = Arc::clone(&state.cdd);
    let offline_arc = Arc::clone(&state.offline_log);
    let res = run_blocking(move || {
        let (content, encoding) = files::read_text_file_smart(&path)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("imported.cdd")
            .to_string();
        let db = parse_cdd(&content, &file_name)?;
        *cdd_arc.write().unwrap() = Some(db.clone());
        let mut offline_meta = None;
        let mut uds_count = 0usize;
        let mut tp_count = 0usize;
        if db.active()
            && let Some(ref mut off) = *offline_arc.write().unwrap()
        {
            let meta = off.apply_cdd(&db)?;
            uds_count = meta.diag_frames;
            tp_count = meta.tp_frames;
            offline_meta = Some(meta);
        }
        Ok(CddLoadResultDto {
            cdd: db.summary(uds_count, tp_count),
            offline_meta,
            encoding: encoding.to_string(),
        })
    })
    .await?;
    if let Some(ref meta) = res.offline_meta {
        let _ = app.emit("can-monitor:offline-log-changed", meta);
    }
    Ok(Some(res))
}

#[tauri::command]
async fn configure_passive_uds(
    app: AppHandle,
    state: State<'_, AppState>,
    req_id: u32,
    resp_id: u32,
) -> Result<CddLoadResultDto, String> {
    let cdd_arc = Arc::clone(&state.cdd);
    let offline_arc = Arc::clone(&state.offline_log);
    let res = run_blocking(move || {
        let next_db = {
            let mut guard = cdd_arc.write().unwrap();
            let updated = match guard.as_ref() {
                Some(existing) => existing.with_id_override(Some(req_id), Some(resp_id)),
                None => CddDb::manual_pair(req_id, resp_id),
            };
            *guard = Some(updated.clone());
            updated
        };
        let mut offline_meta = None;
        let mut uds_count = 0usize;
        let mut tp_count = 0usize;
        if let Some(ref mut off) = *offline_arc.write().unwrap() {
            let meta = off.apply_cdd(&next_db)?;
            uds_count = meta.diag_frames;
            tp_count = meta.tp_frames;
            offline_meta = Some(meta);
        }
        Ok(CddLoadResultDto {
            cdd: next_db.summary(uds_count, tp_count),
            offline_meta,
            encoding: "manual".into(),
        })
    })
    .await?;
    if let Some(ref meta) = res.offline_meta {
        let _ = app.emit("can-monitor:offline-log-changed", meta);
    }
    Ok(res)
}

#[tauri::command]
fn get_cdd_summary(state: State<'_, AppState>) -> Option<CddSummaryDto> {
    let guard = state.cdd.read().unwrap();
    let db = guard.as_ref()?;
    let (uds_count, tp_count) = state
        .offline_log
        .read()
        .unwrap()
        .as_ref()
        .map(|o| {
            let m = o.meta();
            (m.diag_frames, m.tp_frames)
        })
        .unwrap_or((0, 0));
    Some(db.summary(uds_count, tp_count))
}

#[tauri::command]
fn clear_cdd(app: AppHandle, state: State<'_, AppState>) -> Option<OfflineLogMetaDto> {
    *state.cdd.write().unwrap() = None;
    let updated = state
        .offline_log
        .write()
        .unwrap()
        .as_mut()
        .map(OfflineLogStore::clear_cdd);
    if let Some(ref meta) = updated {
        let _ = app.emit("can-monitor:offline-log-changed", meta);
    }
    updated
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
async fn export_trace_dialog(
    state: State<'_, AppState>,
    format: LogFormat,
    filter: Option<TraceFilter>,
    include_dbc: Option<bool>,
    source: Option<String>,
) -> Result<Option<ExportTraceResult>, String> {
    let from_offline = source.as_deref() == Some("offline");
    let frames = if from_offline {
        let guard = state.offline_log.read().unwrap();
        let Some(offline) = guard.as_ref() else {
            return Err("当前未加载离线日志文件".into());
        };
        offline.collect_frames(filter.as_ref())
    } else {
        state.store.read().unwrap().collect_frames(filter.as_ref())
    };
    if frames.is_empty() {
        return Err("当前无可导出的报文（缓存为空或过滤条件无匹配）".into());
    }

    let ext = format.extension();
    let default_name = format!(
        "{}_{}.{ext}",
        if from_offline { "can_monitor_offline" } else { "can_monitor_trace" },
        unix_now_secs()
    );
    let filter_label = match format {
        LogFormat::Asc => "Vector ASCII (*.asc)",
        LogFormat::Csv => "CSV 表格 (*.csv)",
        LogFormat::Zlog => "CAN Monitor 二进制日志 (*.zlog)",
        LogFormat::Blf => return Err("暂不支持导出为 .blf 格式，请选择 .asc / .csv / .zlog".into()),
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
            remove_dbc_source_file,
            set_dbc_channel,
            set_dbc_active,
            get_arxml_channel_suggestions,
            auto_map_arxml_channels,
            apply_arxml_channel_map,
            encode_dbc_message,
            add_plot_series,
            remove_plot_series,
            list_plot_series,
            clear_plot_data,
            get_plot_snapshot,
            export_plot_csv,
            import_log_dialog,
            import_log_file,
            cancel_log_import,
            get_log_import_progress,
            get_offline_log_meta,
            close_offline_log,
            get_offline_trace_window,
            get_offline_merge_rows,
            search_offline_trace,
            jump_offline_time,
            plot_offline_series,
            get_relay_config,
            set_relay_config,
            uds_set_virtual_ecu,
            uds_get_virtual_ecu,
            uds_exchange,
            uds_run_sequence,
            uds_compute_key,
            uds_set_tester_present,
            uds_get_tester_present,
            uds_flash_pick_firmware,
            uds_flash_load_demo_firmware,
            uds_flash_list_firmwares,
            uds_flash_remove_firmware,
            uds_flash_pick_seed_key_lib,
            uds_flash_test_seed_key,
            uds_flash_start,
            uds_flash_cancel,
            uds_flash_get_status,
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
            pick_and_load_cdd,
            configure_passive_uds,
            get_cdd_summary,
            clear_cdd,
            pick_and_load_eds,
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
        let blf_fmt: LogFormat = serde_json::from_str("\"blf\"").unwrap();
        assert_eq!(blf_fmt, LogFormat::Blf);

        let sort: OfflineSort = serde_json::from_str(r#"{"col":"time","desc":true}"#).unwrap();
        assert_eq!(sort.col, can_monitor_log::OfflineSortCol::Time);
        assert!(sort.desc);

        let flt: TraceFilter = serde_json::from_str(
            r#"{"channel":null,"direction":null,"frameKind":"ErrorOnly","idQuery":"503@1","startSec":1.25,"endSec":9.5}"#,
        )
        .unwrap();
        assert_eq!(flt.start_sec, Some(1.25));
        assert_eq!(flt.end_sec, Some(9.5));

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
