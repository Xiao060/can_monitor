use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use encoding_rs::{GB18030, UTF_16BE, UTF_16LE};
use serde::Serialize;
use serde_json::{Value, json};
use can_monitor_core::store::{
    ChannelFrameBreakdown, FrameKindFilter, FrameStore, TraceFilter, TraceRowDto,
};
use can_monitor_core::{ArbBaud, CanChannelConfig, DataBaud, FrameDirection};
use can_monitor_dbc::{BUILTIN_DEMO_DBC, DbcManager, DecodedMessageDto};
use can_monitor_log::{LogFormat, load_log_file};
use can_monitor_proto::canopen::{
    BUILTIN_DEMO_EDS, CanOpenEventDto, CanOpenNodeDto, build_nmt_frame, build_sync_frame,
};
use can_monitor_proto::j1939::{J1939DtcDto, J1939PgnRowDto, J1939ReassembledDto};
use can_monitor_proto::uds::{IsoTpConfig, UdsStepDto};

use crate::{CanSession, DataRule, ProtoHub, SendFrameRequest, SessionReader, StartChannelsRequest};

/// Lock-safe handle sharing one live `CanSession` between the Tauri GUI, Local API, and CLI/MCP.
///
/// Read-only paths (`reader`, `store`, `dbc`, `proto`) bypass `Mutex<CanSession>` so UI rendering
/// and high-rate RX never stall behind blocking operations like `waitMs`, UDS, or CANopen SDO.
#[derive(Clone)]
pub struct CanSessionHandle {
    pub session: Arc<Mutex<CanSession>>,
    pub reader: SessionReader,
    pub store: Arc<RwLock<FrameStore>>,
    pub dbc: Arc<RwLock<DbcManager>>,
    pub proto: Arc<ProtoHub>,
}

impl CanSessionHandle {
    pub fn from_parts(
        session: Arc<Mutex<CanSession>>,
        reader: SessionReader,
        store: Arc<RwLock<FrameStore>>,
        dbc: Arc<RwLock<DbcManager>>,
        proto: Arc<ProtoHub>,
    ) -> Self {
        Self {
            session,
            reader,
            store,
            dbc,
            proto,
        }
    }

    pub fn new_standalone() -> Self {
        let session = CanSession::new();
        let reader = session.reader();
        let store = Arc::clone(&session.store);
        let dbc = Arc::clone(&session.dbc);
        let proto = Arc::clone(&session.proto);
        Self {
            session: Arc::new(Mutex::new(session)),
            reader,
            store,
            dbc,
            proto,
        }
    }

    pub fn disconnect(&self) {
        self.session.lock().unwrap().disconnect();
    }
}

pub fn decode_text_smart(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF])
        && let Ok(s) = std::str::from_utf8(rest)
    {
        return (s.to_owned(), "UTF-8-BOM");
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(rest);
        return (cow.into_owned(), "UTF-16LE");
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(rest);
        return (cow.into_owned(), "UTF-16BE");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_owned(), "UTF-8");
    }
    let (cow, _, _) = GB18030.decode(bytes);
    (cow.into_owned(), "GB18030/GBK")
}

pub fn read_text_file_smart(path: &Path) -> Result<(String, &'static str), String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    Ok(decode_text_smart(&bytes))
}

pub fn hex_spaced(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_hex_bytes(raw: &str) -> Result<Vec<u8>, String> {
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for tok in cleaned.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let t = tok.trim().trim_start_matches("0x").trim_start_matches("0X");
        if t.is_empty() {
            continue;
        }
        let b = u8::from_str_radix(t, 16)
            .map_err(|_| format!("invalid hex byte '{tok}' in '{raw}'"))?;
        out.push(b);
    }
    Ok(out)
}

pub fn parse_u32_auto(raw: &str) -> Result<u32, String> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid hex number: {raw}"))
    } else {
        s.parse::<u32>()
            .or_else(|_| u32::from_str_radix(s, 16))
            .map_err(|_| format!("invalid number: {raw}"))
    }
}

pub fn parse_kbps(raw: &str) -> Result<u32, String> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(v) = s.strip_suffix('m') {
        let m: f64 = v.parse().map_err(|_| format!("invalid baud: {raw}"))?;
        return Ok((m * 1000.0).round() as u32);
    }
    let trimmed = s
        .strip_suffix("kbps")
        .or_else(|| s.strip_suffix('k'))
        .unwrap_or(&s);
    trimmed
        .parse::<u32>()
        .map_err(|_| format!("invalid baud kbps: {raw}"))
}

pub fn arb_from_kbps(kbps: u32) -> Result<ArbBaud, String> {
    ArbBaud::from_kbps(kbps).ok_or_else(|| {
        format!(
            "unsupported preset arb baud {kbps}k (valid: 1000,800,500,400,250,200,125,100,50,40,25,20,15,10,5)"
        )
    })
}

pub fn data_from_kbps(kbps: u32) -> Result<DataBaud, String> {
    DataBaud::from_kbps(kbps).ok_or_else(|| {
        format!(
            "unsupported preset data baud {kbps}k (valid: 5000,4000,2000,1000,800,500,400,250,200,125,100)"
        )
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiUniqueIdDto {
    pub channel: u8,
    pub direction: String,
    pub id_hex: String,
    pub id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub len: u8,
    pub count: u64,
    pub period_ms: f64,
    pub min_period_ms: f64,
    pub max_period_ms: f64,
    pub latest_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoded: Option<DecodedMessageDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSignalStatDto {
    pub message: String,
    pub signal: String,
    pub unit: String,
    pub samples: u64,
    pub min: f64,
    pub max: f64,
    pub latest: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_enum: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiFrameSampleDto {
    pub seq: u64,
    pub timestamp_s: f64,
    pub delta_ms: f64,
    pub channel: u8,
    pub direction: String,
    pub id_hex: String,
    pub is_extended: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub len: u8,
    pub data_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoded: Option<DecodedMessageDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCanOpenSummaryDto {
    pub nodes: Vec<CanOpenNodeDto>,
    pub recent_events: Vec<CanOpenEventDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiJ1939SummaryDto {
    pub pgns: Vec<J1939PgnRowDto>,
    pub dtcs: Vec<J1939DtcDto>,
    pub multipackets: Vec<J1939ReassembledDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiBusSummaryDto {
    pub total_stored: usize,
    pub total_matched: usize,
    pub total_rx: u64,
    pub total_tx: u64,
    pub breakdown: Vec<ChannelFrameBreakdown>,
    pub unique_ids: Vec<AiUniqueIdDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dbc_signal_stats: Vec<AiSignalStatDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canopen: Option<AiCanOpenSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub j1939: Option<AiJ1939SummaryDto>,
    pub recent_frames: Vec<AiFrameSampleDto>,
}

pub fn format_id_hex(id: u32, is_extended: bool) -> String {
    if is_extended {
        format!("0x{id:08X}")
    } else {
        format!("0x{id:03X}")
    }
}

pub fn enrich_trace_row(row: &TraceRowDto, dbc: &DbcManager) -> AiFrameSampleDto {
    AiFrameSampleDto {
        seq: row.seq,
        timestamp_s: row.timestamp_us as f64 / 1_000_000.0,
        delta_ms: row.delta_us as f64 / 1000.0,
        channel: row.channel,
        direction: format!("{:?}", row.direction),
        id_hex: format_id_hex(row.id, row.is_extended),
        is_extended: row.is_extended,
        is_fd: row.is_fd,
        is_brs: row.is_brs,
        len: row.len.min(255) as u8,
        data_hex: hex_spaced(&row.data),
        decoded: dbc.decode_frame(row.channel, row.id, row.is_extended, &row.data),
    }
}

/// Builds a compact, information-dense JSON report optimized for LLM CAN bus analysis.
pub fn build_ai_bus_summary(
    store: &FrameStore,
    dbc: &DbcManager,
    proto: &ProtoHub,
    filter: &TraceFilter,
    sample_limit: usize,
) -> AiBusSummaryDto {
    let merge = store.query_merge(filter);
    let unique_ids: Vec<AiUniqueIdDto> = merge
        .rows
        .iter()
        .map(|r| AiUniqueIdDto {
            channel: r.channel,
            direction: format!("{:?}", r.direction),
            id_hex: format_id_hex(r.id, r.is_extended),
            id: r.id,
            is_extended: r.is_extended,
            is_fd: r.is_fd,
            is_brs: r.is_brs,
            len: r.len,
            count: r.count,
            period_ms: (r.period_us as f64 / 1000.0 * 100.0).round() / 100.0,
            min_period_ms: (r.min_period_us as f64 / 1000.0 * 100.0).round() / 100.0,
            max_period_ms: (r.max_period_us as f64 / 1000.0 * 100.0).round() / 100.0,
            latest_hex: hex_spaced(&r.data),
            decoded: dbc.decode_frame(r.channel, r.id, r.is_extended, &r.data),
        })
        .collect();

    let probe_win = store.query_window(0, 1, filter);
    let total_matched = probe_win.total;
    let stat_window_size = 500usize.min(total_matched);
    let stat_start = total_matched.saturating_sub(stat_window_size);
    let tail_win = if stat_window_size > 0 {
        store.query_window(stat_start, stat_window_size, filter)
    } else {
        probe_win
    };

    let mut sig_acc: BTreeMap<(String, String), AiSignalStatDto> = BTreeMap::new();
    if !dbc.list().is_empty() {
        for r in &tail_win.rows {
            if let Some(dec) = dbc.decode_frame(r.channel, r.id, r.is_extended, &r.data) {
                for s in dec.signals {
                    let key = (dec.message_name.clone(), s.name.clone());
                    sig_acc
                        .entry(key)
                        .and_modify(|st| {
                            st.samples += 1;
                            if s.physical_value < st.min {
                                st.min = s.physical_value;
                            }
                            if s.physical_value > st.max {
                                st.max = s.physical_value;
                            }
                            st.latest = s.physical_value;
                            st.latest_enum = s.enum_label.clone();
                        })
                        .or_insert_with(|| AiSignalStatDto {
                            message: dec.message_name.clone(),
                            signal: s.name,
                            unit: s.unit,
                            samples: 1,
                            min: s.physical_value,
                            max: s.physical_value,
                            latest: s.physical_value,
                            latest_enum: s.enum_label,
                        });
                }
            }
        }
    }

    let take_recent = sample_limit.min(200);
    let recent_slice_start = tail_win.rows.len().saturating_sub(take_recent);
    let recent_frames: Vec<AiFrameSampleDto> = tail_win.rows[recent_slice_start..]
        .iter()
        .map(|r| enrich_trace_row(r, dbc))
        .collect();

    let co_snap = proto.canopen_snapshot();
    let canopen = if !co_snap.nodes.is_empty() || !co_snap.events.is_empty() {
        Some(AiCanOpenSummaryDto {
            nodes: co_snap.nodes,
            recent_events: co_snap.events.into_iter().take(sample_limit.min(15)).collect(),
        })
    } else {
        None
    };

    let j_snap = proto.j1939_snapshot();
    let j1939 = if !j_snap.pgns.is_empty() || !j_snap.dtcs.is_empty() {
        Some(AiJ1939SummaryDto {
            pgns: j_snap.pgns,
            dtcs: j_snap.dtcs,
            multipackets: j_snap.multipackets.into_iter().take(sample_limit.min(10)).collect(),
        })
    } else {
        None
    };

    AiBusSummaryDto {
        total_stored: store.len(),
        total_matched,
        total_rx: store.total_rx,
        total_tx: store.total_tx,
        breakdown: store.breakdown().to_vec(),
        unique_ids,
        dbc_signal_stats: sig_acc.into_values().collect(),
        canopen,
        j1939,
        recent_frames,
    }
}

pub fn load_dbcs_into(
    dbc: &mut DbcManager,
    dbc_paths: &[String],
    use_demo_dbc: bool,
) -> Result<Vec<(String, String)>, String> {
    let mut loaded = Vec::new();
    if use_demo_dbc {
        dbc.add_dbc("demo_powertrain_fd.dbc".into(), None, BUILTIN_DEMO_DBC)?;
        loaded.push(("demo_powertrain_fd.dbc".into(), "UTF-8".into()));
    }
    for p in dbc_paths {
        let path = Path::new(p);
        let (text, enc) = read_text_file_smart(path)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(p)
            .to_string();
        dbc.add_database(name.clone(), None, &text)?;
        loaded.push((name, enc.to_string()));
    }
    Ok(loaded)
}

pub fn load_eds_into(
    proto: &ProtoHub,
    eds_path: Option<&str>,
    use_demo_eds: bool,
) -> Result<(), String> {
    if use_demo_eds {
        proto.canopen_load_eds("demo_cia402_servo.eds".into(), BUILTIN_DEMO_EDS)?;
    }
    if let Some(p) = eds_path {
        let path = Path::new(p);
        let (text, _) = read_text_file_smart(path)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(p)
            .to_string();
        proto.canopen_load_eds(name, &text)?;
    }
    Ok(())
}

/// Offline analysis of any `.asc` / `.csv` / `.zlog` file without hardware.
pub fn analyze_log_file(
    log_path: &str,
    dbc_paths: &[String],
    use_demo_dbc: bool,
    eds_path: Option<&str>,
    filter: &TraceFilter,
    sample_limit: usize,
) -> Result<AiBusSummaryDto, String> {
    let (_fmt, frames) = load_log_file(Path::new(log_path))?;
    let mut store = FrameStore::new(frames.len().max(10_000));
    let mut dbc = DbcManager::new();
    let proto = ProtoHub::new();

    load_dbcs_into(&mut dbc, dbc_paths, use_demo_dbc)?;
    load_eds_into(&proto, eds_path, false)?;

    proto.observe_batch(&frames);
    for f in frames {
        store.push(f);
    }
    if dbc.has_arxml() {
        dbc.auto_map_arxml_channels(&store.observed_ids_by_channel());
    }
    Ok(build_ai_bus_summary(&store, &dbc, &proto, filter, sample_limit))
}

fn parse_json_id(v: &Value) -> Result<u32, String> {
    if let Some(n) = v.as_u64() {
        Ok(n as u32)
    } else if let Some(s) = v.as_str() {
        parse_u32_auto(s)
    } else {
        Err("ID 必须是整数或十六进制字符串".into())
    }
}

pub fn parse_filter_from_json(args: &Value) -> TraceFilter {
    let channel = args
        .get("channel")
        .and_then(Value::as_u64)
        .map(|v| v as u8);
    let direction = match args
        .get("direction")
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("rx") => Some(FrameDirection::Rx),
        Some("tx") => Some(FrameDirection::Tx),
        _ => None,
    };
    let frame_kind = match args.get("frameKind").and_then(Value::as_str) {
        Some("Can20") => FrameKindFilter::Can20,
        Some("CanFd") => FrameKindFilter::CanFd,
        Some("BrsOnly") => FrameKindFilter::BrsOnly,
        Some("ExtendedOnly") => FrameKindFilter::ExtendedOnly,
        Some("RemoteOnly") => FrameKindFilter::RemoteOnly,
        Some("ErrorOnly") => FrameKindFilter::ErrorOnly,
        Some("DiagOnly") => FrameKindFilter::DiagOnly,
        Some("UdsOnly") => FrameKindFilter::UdsOnly,
        Some("TpOnly") => FrameKindFilter::TpOnly,
        _ => FrameKindFilter::All,
    };
    TraceFilter {
        channel,
        direction,
        frame_kind,
        id_query: args
            .get("idQuery")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from),
        id_exclude: args
            .get("idExclude")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        data_pattern: args
            .get("dataPattern")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from),
        start_sec: args.get("startSec").and_then(Value::as_f64),
        end_sec: args.get("endSec").and_then(Value::as_f64),
    }
}

/// Dispatches any of the 14 standard CAN/DBC/UDS/CANopen/J1939 tools against a shared `CanSessionHandle`.
pub fn dispatch_tool(
    handle: &CanSessionHandle,
    name: &str,
    args: &Value,
    backend_label: &str,
) -> Result<Value, String> {
    match name {
        "can_scan_devices" => {
            let devices = CanSession::list_devices();
            Ok(json!({ "devices": devices }))
        }
        "can_connect" => {
            let port_name = if let Some(p) = args.get("portName").and_then(Value::as_str) {
                p.to_string()
            } else {
                let devs = CanSession::list_devices();
                devs.into_iter()
                    .find(|d| !d.is_mock)
                    .map(|d| d.port_name)
                    .ok_or_else(|| {
                        "未发现实机 CAN 分析仪（TSMaster / PCAN / SocketCAN / ZQWL）；可显式传 portName=\"mock://virtual-200u\" 使用虚拟模式".to_string()
                    })?
            };
            let st = handle.session.lock().unwrap().connect(&port_name)?;
            Ok(serde_json::to_value(st).unwrap())
        }
        "can_start_channels" => {
            let arb_kbps = args.get("arbKbps").and_then(Value::as_u64).unwrap_or(500) as u32;
            let data_kbps = args
                .get("dataKbps")
                .and_then(Value::as_u64)
                .unwrap_or(2000) as u32;
            let ch0 = args
                .get("can0Enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let ch1 = args
                .get("can1Enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let ch2 = args
                .get("can2Enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let ch3 = args
                .get("can3Enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let arb = arb_from_kbps(arb_kbps)?;
            let data = data_from_kbps(data_kbps)?;
            let mut sess = handle.session.lock().unwrap();
            let st = sess.configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(0, arb, data),
                    CanChannelConfig::preset(1, arb, data),
                    CanChannelConfig::preset(2, arb, data),
                    CanChannelConfig::preset(3, arb, data),
                ],
                enabled: vec![ch0, ch1, ch2, ch3],
                save_to_flash: false,
            })?;
            if let Some(fps) = args.get("mockTrafficFps").and_then(Value::as_u64) {
                sess.set_mock_traffic_fps(fps as u32);
            }
            Ok(serde_json::to_value(st).unwrap())
        }
        "can_stop_and_disconnect" => {
            let disconnect = args
                .get("disconnect")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut sess = handle.session.lock().unwrap();
            if disconnect {
                sess.disconnect();
            } else {
                sess.stop_channels();
            }
            Ok(serde_json::to_value(sess.status()).unwrap())
        }
        "can_status" => {
            let session_status = handle.reader.status();
            let recorder = handle.session.lock().unwrap().recorder_status();
            let dbcs: Vec<Value> = handle
                .dbc
                .read()
                .unwrap()
                .list()
                .iter()
                .map(|d| {
                    json!({
                        "dbId": d.db_id,
                        "name": d.name,
                        "channel": d.channel,
                        "messageCount": d.messages.len()
                    })
                })
                .collect();
            Ok(json!({
                "backend": backend_label,
                "session": session_status,
                "recorder": recorder,
                "loadedDbcs": dbcs,
            }))
        }
        "can_load_dbc" => {
            let channel = args
                .get("channel")
                .and_then(Value::as_u64)
                .map(|v| v as u8);
            let clear_existing = args
                .get("clearExisting")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if clear_existing {
                let ids: Vec<String> = handle
                    .dbc
                    .read()
                    .unwrap()
                    .list()
                    .into_iter()
                    .map(|d| d.db_id)
                    .collect();
                let mut mgr = handle.dbc.write().unwrap();
                for id in ids {
                    mgr.remove_dbc(&id);
                }
            }
            let (name, text, enc) = if args.get("demo").and_then(Value::as_bool).unwrap_or(false) {
                (
                    "demo_powertrain_fd.dbc".to_string(),
                    BUILTIN_DEMO_DBC.to_string(),
                    "UTF-8".to_string(),
                )
            } else if let Some(path_str) = args.get("path").and_then(Value::as_str) {
                let p = Path::new(path_str);
                let (t, e) = read_text_file_smart(p)?;
                let fname = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(path_str)
                    .to_string();
                (fname, t, e.to_string())
            } else if let Some(content) = args.get("content").and_then(Value::as_str) {
                let fname = args
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("inline.dbc")
                    .to_string();
                (fname, content.to_string(), "UTF-8".to_string())
            } else {
                return Err("请提供 path、content 或设置 demo: true".into());
            };

            let mut mgr = handle.dbc.write().unwrap();
            let imp = mgr.add_database(name.clone(), channel, &text)?;
            if mgr.has_arxml() {
                let obs = handle.store.read().unwrap().observed_ids_by_channel();
                if !obs.is_empty() {
                    mgr.auto_map_arxml_channels(&obs);
                }
            }
            let added_dbs: Vec<_> = mgr
                .list()
                .into_iter()
                .filter(|d| imp.added_db_ids.contains(&d.db_id))
                .collect();
            let first = added_dbs.first();
            Ok(json!({
                "format": imp.format,
                "clusterCount": imp.cluster_count,
                "warnings": imp.warnings,
                "dbId": first.map(|d| d.db_id.as_str()),
                "name": name,
                "encoding": enc,
                "channel": first.and_then(|d| d.channel),
                "messageCount": added_dbs.iter().map(|d| d.messages.len()).sum::<usize>(),
                "messages": first.map(|d| d.messages.iter().map(|m| json!({
                    "idHex": format!("0x{:X}", m.id),
                    "name": m.name,
                    "dlc": m.dlc,
                    "isFd": m.is_fd,
                    "isExtended": m.is_extended,
                    "signals": m.signals.iter().map(|s| &s.name).collect::<Vec<_>>()
                })).collect::<Vec<_>>()).unwrap_or_default()
            }))
        }
        "can_get_summary" => {
            if let Some(wait_ms) = args.get("waitMs").and_then(Value::as_u64) {
                let clamped = wait_ms.min(30_000);
                if clamped > 0 {
                    // Sleep WITHOUT holding any lock so GUI stays responsive.
                    thread::sleep(Duration::from_millis(clamped));
                }
            }
            let filter = parse_filter_from_json(args);
            let sample_limit = args
                .get("sampleLimit")
                .and_then(Value::as_u64)
                .unwrap_or(30) as usize;
            let store = handle.store.read().unwrap();
            let dbc = handle.dbc.read().unwrap();
            let summary =
                build_ai_bus_summary(&store, &dbc, &handle.proto, &filter, sample_limit);
            Ok(serde_json::to_value(summary).unwrap())
        }
        "can_query_frames" => {
            let filter = parse_filter_from_json(args);
            let count = args
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .min(250) as usize;
            let store = handle.store.read().unwrap();
            let dbc = handle.dbc.read().unwrap();
            let start = if let Some(s) = args.get("start").and_then(Value::as_u64) {
                s as usize
            } else {
                let probe = store.query_window(0, 1, &filter);
                probe.total.saturating_sub(count)
            };
            let win = store.query_window(start, count, &filter);
            let rows: Vec<_> = win.rows.iter().map(|r| enrich_trace_row(r, &dbc)).collect();
            Ok(json!({
                "totalMatched": win.total,
                "totalUnfiltered": win.total_unfiltered,
                "start": win.start,
                "returned": rows.len(),
                "rows": rows
            }))
        }
        "can_clear_buffer" => {
            handle.reader.clear_trace();
            handle.proto.canopen_clear();
            handle.proto.j1939_clear();
            Ok(json!({ "cleared": true }))
        }
        "can_send_frame" => {
            let channel = args.get("channel").and_then(Value::as_u64).unwrap_or(0) as u8;
            let count = args
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 10_000) as u32;
            let interval_ms = args
                .get("intervalMs")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;

            let (id, is_extended, is_fd, is_brs, data) =
                if let Some(msg_name) = args.get("dbcMessage").and_then(Value::as_str) {
                    let sig_obj = args
                        .get("signals")
                        .and_then(Value::as_object)
                        .ok_or("使用 dbcMessage 时需要提供 signals 数值字典")?;
                    let mut values = HashMap::new();
                    for (k, v) in sig_obj {
                        let num = v
                            .as_f64()
                            .ok_or_else(|| format!("信号 '{k}' 的值必须是数字"))?;
                        values.insert(k.clone(), num);
                    }
                    let dbc = handle.dbc.read().unwrap();
                    let found = dbc
                        .list()
                        .into_iter()
                        .find_map(|db| {
                            db.messages
                                .into_iter()
                                .find(|m| m.name.eq_ignore_ascii_case(msg_name))
                                .map(|m| (db.db_id, m))
                        })
                        .ok_or_else(|| format!("已加载的 DBC 中未找到报文 '{msg_name}'"))?;
                    let (msg, bytes) =
                        dbc.encode_message(&found.0, found.1.id, found.1.is_extended, &values)?;
                    let fd = args
                        .get("isFd")
                        .and_then(Value::as_bool)
                        .unwrap_or(msg.is_fd || bytes.len() > 8);
                    let brs = args.get("isBrs").and_then(Value::as_bool).unwrap_or(fd);
                    (msg.id, msg.is_extended, fd, brs, bytes)
                } else {
                    let id_val = if let Some(s) = args.get("id").and_then(Value::as_str) {
                        parse_u32_auto(s)?
                    } else if let Some(n) = args.get("id").and_then(Value::as_u64) {
                        n as u32
                    } else {
                        return Err("请提供 id 或 dbcMessage".into());
                    };
                    let payload_str = args
                        .get("payloadHex")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let bytes = parse_hex_bytes(payload_str)?;
                    let is_ext = args
                        .get("isExtended")
                        .and_then(Value::as_bool)
                        .unwrap_or(id_val > 0x7FF);
                    let fd = args
                        .get("isFd")
                        .and_then(Value::as_bool)
                        .unwrap_or(bytes.len() > 8);
                    let brs = args.get("isBrs").and_then(Value::as_bool).unwrap_or(fd);
                    (id_val, is_ext, fd, brs, bytes)
                };

            handle.session.lock().unwrap().send_frame(SendFrameRequest {
                channel,
                id,
                is_extended,
                is_remote: false,
                is_fd,
                is_brs,
                single_shot: false,
                data: data.clone(),
                count,
                interval_ms,
                data_rule: DataRule::Static,
            })?;

            Ok(json!({
                "sent": true,
                "channel": channel,
                "idHex": format!("0x{:X}", id),
                "isExtended": is_extended,
                "isFd": is_fd,
                "count": count,
                "dataHex": hex_spaced(&data)
            }))
        }
        "can_record" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("status");
            let sess = handle.session.lock().unwrap();
            match action {
                "start" => {
                    let fmt = match args
                        .get("format")
                        .and_then(Value::as_str)
                        .unwrap_or("asc")
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "csv" => LogFormat::Csv,
                        "zlog" => LogFormat::Zlog,
                        _ => LogFormat::Asc,
                    };
                    let path = args
                        .get("path")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| {
                            let ts = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            format!("recordings/mcp_capture_{ts}.{}", fmt.extension())
                        });
                    let st = sess.start_recording(path, fmt)?;
                    Ok(serde_json::to_value(st).unwrap())
                }
                "stop" => Ok(serde_json::to_value(sess.stop_recording()).unwrap()),
                _ => Ok(serde_json::to_value(sess.recorder_status()).unwrap()),
            }
        }
        "can_analyze_log" => {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or("缺少日志文件路径 path")?;
            let dbc_paths: Vec<String> = args
                .get("dbcPaths")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let use_demo_dbc = args
                .get("useDemoDbc")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let eds_path = args.get("edsPath").and_then(Value::as_str);
            let filter = parse_filter_from_json(args);
            let sample_limit = args
                .get("sampleLimit")
                .and_then(Value::as_u64)
                .unwrap_or(30) as usize;
            let summary =
                analyze_log_file(path, &dbc_paths, use_demo_dbc, eds_path, &filter, sample_limit)?;
            Ok(serde_json::to_value(summary).unwrap())
        }
        "can_uds_exchange" => {
            let mut cfg = IsoTpConfig::default();
            if let Some(ch) = args.get("channel").and_then(Value::as_u64) {
                cfg.channel = ch as u8;
            }
            if let Some(tx) = args.get("txId") {
                cfg.tx_id = parse_json_id(tx)?;
            }
            if let Some(rx) = args.get("rxId") {
                cfg.rx_id = parse_json_id(rx)?;
            }
            if let Some(ext) = args.get("isExtended").and_then(Value::as_bool) {
                cfg.is_extended = ext;
            }
            if let Some(fd) = args.get("isFd").and_then(Value::as_bool) {
                cfg.is_fd = fd;
                cfg.is_brs = args.get("isBrs").and_then(Value::as_bool).unwrap_or(fd);
                cfg.tx_dl = args
                    .get("txDl")
                    .and_then(Value::as_u64)
                    .unwrap_or(if fd { 64 } else { 8 }) as u8;
            }
            if let Some(pad) = args.get("padByte").and_then(Value::as_u64) {
                cfg.pad_byte = pad as u8;
            }
            let use_virtual = args
                .get("virtualEcu")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            handle.proto.set_virtual_ecu(&cfg, use_virtual);

            let reqs_arr = args
                .get("requests")
                .and_then(Value::as_array)
                .ok_or("缺少 requests 十六进制请求数组，例如 [\"22 F1 90\", \"19 02 FF\"]")?;
            let mut steps = Vec::with_capacity(reqs_arr.len());
            for (idx, item) in reqs_arr.iter().enumerate() {
                let hex_str = item
                    .as_str()
                    .ok_or("requests 数组元素必须是十六进制字符串")?;
                steps.push(UdsStepDto {
                    name: format!("step_{}", idx + 1),
                    payload: parse_hex_bytes(hex_str)?,
                    delay_after_ms: 20,
                });
            }
            // Acquire session lock only during each TX frame, never across ECU RX wait.
            let results =
                handle
                    .proto
                    .uds_run_sequence(&cfg, &steps, &handle.store, |f| {
                        handle.session.lock().unwrap().send_raw_frame(f)
                    });
            Ok(serde_json::to_value(results).unwrap())
        }
        "can_canopen_sdo" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("read");
            let channel = args.get("channel").and_then(Value::as_u64).unwrap_or(0) as u8;
            match action {
                "load_eds" => {
                    let use_demo = args
                        .get("useDemoEds")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let path = args.get("edsPath").and_then(Value::as_str);
                    load_eds_into(&handle.proto, path, use_demo)?;
                    Ok(serde_json::to_value(handle.proto.canopen_snapshot().eds).unwrap())
                }
                "nmt" => {
                    let cmd = parse_json_id(
                        args.get("nmtCmd")
                            .ok_or("缺少 nmtCmd（0x01 Start / 0x02 Stop / 0x80 PreOp / 0x81 Reset）")?,
                    )? as u8;
                    let node_id = args.get("nodeId").and_then(Value::as_u64).unwrap_or(0) as u8;
                    let f = build_nmt_frame(channel, cmd, node_id)?;
                    handle.session.lock().unwrap().send_raw_frame(f)?;
                    Ok(json!({ "sent": "NMT", "cmd": format!("0x{cmd:02X}"), "nodeId": node_id }))
                }
                "sync" => {
                    let f = build_sync_frame(channel)?;
                    handle.session.lock().unwrap().send_raw_frame(f)?;
                    Ok(json!({ "sent": "SYNC", "channel": channel }))
                }
                "read" | "write" => {
                    let node_id = args
                        .get("nodeId")
                        .and_then(Value::as_u64)
                        .ok_or("缺少 nodeId (1..127)")? as u8;
                    let index = parse_json_id(args.get("index").ok_or("缺少 index")?)? as u16;
                    let sub = args
                        .get("subIndex")
                        .map(parse_json_id)
                        .transpose()?
                        .unwrap_or(0) as u8;
                    let timeout = args
                        .get("timeoutMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(600) as u32;
                    let res = if action == "read" {
                        handle.proto.canopen_sdo_upload(
                            channel,
                            node_id,
                            index,
                            sub,
                            timeout,
                            |f| handle.session.lock().unwrap().send_raw_frame(f),
                        )
                    } else {
                        let hex = args
                            .get("dataHex")
                            .and_then(Value::as_str)
                            .ok_or("SDO write 需要 dataHex")?;
                        let bytes = parse_hex_bytes(hex)?;
                        handle.proto.canopen_sdo_download(
                            channel,
                            node_id,
                            index,
                            sub,
                            &bytes,
                            timeout,
                            |f| handle.session.lock().unwrap().send_raw_frame(f),
                        )
                    };
                    Ok(serde_json::to_value(res).unwrap())
                }
                other => Err(format!("未知 CANopen action: {other}")),
            }
        }
        unknown => Err(format!("未知工具: {unknown}")),
    }
}

/// Evaluates a single MCP JSON-RPC 2.0 request object against a `CanSessionHandle`.
/// Returns `None` for JSON-RPC notifications (messages without an `"id"`).
pub fn handle_mcp_jsonrpc(
    handle: &CanSessionHandle,
    req: &Value,
    backend_label: &str,
) -> Option<Value> {
    let req_id = req.get("id")?.clone();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let resp = match method {
        "initialize" => {
            let proto_ver = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": proto_ver,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "can_monitor_mcp",
                        "version": "1.0.0"
                    }
                }
            })
        }
        "ping" => json!({ "jsonrpc": "2.0", "id": req_id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": { "tools": tool_definitions() }
        }),
        "tools/call" => {
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match dispatch_tool(handle, tool_name, &args, backend_label) {
                Ok(payload) => json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
                        }],
                        "isError": false
                    }
                }),
                Err(err_msg) => json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "content": [{ "type": "text", "text": err_msg }],
                        "isError": true
                    }
                }),
            }
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    };
    Some(resp)
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "can_scan_devices",
            "description": "Scan connected CAN/CAN-FD analyzers (TOSUN TSMaster, Armfly H7-TOOL, PEAK PCAN, SocketCAN, ZQWL) and include the virtual mock device.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "can_connect",
            "description": "Connect to a CAN/CAN-FD analyzer (ZQWL serial, TOSUN TSMaster tsmaster://, Armfly H7-TOOL h7tool://, Linux socketcan://can0 such as PEAK PCAN-USB, Windows pcan://PCAN_USBBUS1, or mock://virtual-200u). Auto-selects first real device if portName omitted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "portName": { "type": "string", "description": "Port/URI (e.g. /dev/ttyACM0, COM3, tsmaster://<serial>, h7tool://<serial>, socketcan://can0, pcan://PCAN_USBBUS1, or mock://virtual-200u)" }
                }
            }
        },
        {
            "name": "can_start_channels",
            "description": "Configure CAN0/CAN1 arbitration & CAN-FD data baud rates (without wearing Flash) and start streaming.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "arbKbps": { "type": "integer", "default": 500 },
                    "dataKbps": { "type": "integer", "default": 2000 },
                    "can0Enabled": { "type": "boolean", "default": true },
                    "can1Enabled": { "type": "boolean", "default": true },
                    "mockTrafficFps": { "type": "integer", "description": "Optional virtual traffic FPS when connected to mock://virtual-200u" }
                }
            }
        },
        {
            "name": "can_stop_and_disconnect",
            "description": "Stop active CAN channels cleanly and optionally disconnect the serial port. Avoid calling this when sharing an active GUI session unless the user explicitly asked to stop the GUI bus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "disconnect": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "can_status",
            "description": "Get live analyzer status (including whether backend is 'gui-shared' or 'standalone'): connection, bus state (Normal/Warning/Passive/BusOff), TEC/REC, FPS, bus load, frame counts, loaded DBCs, and recorder state.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "can_load_dbc",
            "description": "Load a Vector .dbc database (from file path with auto UTF-8/UTF-16/GBK decoding, inline content, or built-in demo DBC).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to local .dbc file" },
                    "content": { "type": "string", "description": "Inline .dbc text content" },
                    "name": { "type": "string", "description": "Optional display name for inline DBC" },
                    "demo": { "type": "boolean", "description": "Set true to load built-in demo powertrain CAN-FD DBC" },
                    "channel": { "type": "integer", "description": "Optional channel binding (0 or 1; omit for all channels)" },
                    "clearExisting": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "can_get_summary",
            "description": "Get a compact AI-ready CAN bus analysis report: per-ID Merge periods/counts, DBC signal min/max/latest stats, CANopen nodes, J1939 PGNs & DM1/DM2 DTCs, and recent decoded frames. Optionally waits waitMs to capture fresh traffic first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "waitMs": { "type": "integer", "description": "Wait duration in ms to collect live frames before summarizing (max 30000)" },
                    "channel": { "type": "integer" },
                    "direction": { "type": "string", "enum": ["Rx", "Tx"] },
                    "frameKind": { "type": "string", "enum": ["All", "Can20", "CanFd", "BrsOnly", "ExtendedOnly", "RemoteOnly"] },
                    "idQuery": { "type": "string", "description": "Hex ID or range filter (e.g. '100-1FF, 7E8')" },
                    "idExclude": { "type": "boolean" },
                    "dataPattern": { "type": "string", "description": "Hex wildcard payload match (e.g. '55 ?? AA')" },
                    "sampleLimit": { "type": "integer", "default": 30 }
                }
            }
        },
        {
            "name": "can_query_frames",
            "description": "Query filtered raw and DBC-decoded frames from the live buffer (defaults to latest frames).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start": { "type": "integer", "description": "Starting filtered index (omit to read latest tail frames)" },
                    "count": { "type": "integer", "default": 50, "description": "Number of frames to return (max 250)" },
                    "channel": { "type": "integer" },
                    "direction": { "type": "string", "enum": ["Rx", "Tx"] },
                    "frameKind": { "type": "string", "enum": ["All", "Can20", "CanFd", "BrsOnly", "ExtendedOnly", "RemoteOnly"] },
                    "idQuery": { "type": "string" },
                    "idExclude": { "type": "boolean" },
                    "dataPattern": { "type": "string" }
                }
            }
        },
        {
            "name": "can_clear_buffer",
            "description": "Clear live frame buffer, CANopen node/event table, and J1939 PGN/DTC table.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "can_send_frame",
            "description": "Transmit raw CAN/CAN-FD frame(s) by ID + hex payload, OR encode & send directly by DBC message name + physical signal values.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": { "type": "integer", "default": 0 },
                    "id": { "description": "Numeric or hex CAN ID (e.g. '0x100' or 256)" },
                    "payloadHex": { "type": "string", "description": "Space-separated hex payload bytes (e.g. '11 22 33 44')" },
                    "dbcMessage": { "type": "string", "description": "Alternative to id/payloadHex: loaded DBC message name" },
                    "signals": { "type": "object", "description": "Physical signal values map when using dbcMessage" },
                    "isExtended": { "type": "boolean" },
                    "isFd": { "type": "boolean" },
                    "isBrs": { "type": "boolean" },
                    "count": { "type": "integer", "default": 1 },
                    "intervalMs": { "type": "integer", "default": 0 }
                }
            }
        },
        {
            "name": "can_record",
            "description": "Start, stop, or query background streaming recording to Vector .asc, .csv, or binary .zlog.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["start", "stop", "status"], "default": "status" },
                    "path": { "type": "string", "description": "Output file path (optional when starting)" },
                    "format": { "type": "string", "enum": ["asc", "csv", "zlog"], "default": "asc" }
                },
                "required": ["action"]
            }
        },
        {
            "name": "can_analyze_log",
            "description": "Offline analyze a recorded .asc, .csv, or binary .zlog file without hardware, with optional .dbc (UTF-8/GBK) & .eds decoding.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .asc, .csv, or .zlog file" },
                    "dbcPaths": { "type": "array", "items": { "type": "string" } },
                    "useDemoDbc": { "type": "boolean", "default": false },
                    "edsPath": { "type": "string" },
                    "channel": { "type": "integer" },
                    "idQuery": { "type": "string" },
                    "dataPattern": { "type": "string" },
                    "sampleLimit": { "type": "integer", "default": 30 }
                },
                "required": ["path"]
            }
        },
        {
            "name": "can_uds_exchange",
            "description": "Execute one or more ISO 15765-2 / ISO 14229 UDS diagnostic requests (8B CAN or 64B CAN-FD) and decode positive responses, NRC meanings, ASCII DIDs, and DTCs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requests": { "type": "array", "items": { "type": "string" }, "description": "Hex UDS requests, e.g. ['10 03', '22 F1 90', '19 02 FF']" },
                    "channel": { "type": "integer", "default": 0 },
                    "txId": { "default": "0x7E0" },
                    "rxId": { "default": "0x7E8" },
                    "isExtended": { "type": "boolean", "default": false },
                    "isFd": { "type": "boolean", "default": false },
                    "isBrs": { "type": "boolean", "default": false },
                    "txDl": { "type": "integer", "default": 8 },
                    "padByte": { "type": "integer", "default": 85 },
                    "virtualEcu": { "type": "boolean", "default": false, "description": "Set true to test against built-in virtual ECU without real hardware" }
                },
                "required": ["requests"]
            }
        },
        {
            "name": "can_canopen_sdo",
            "description": "Perform CANopen SDO upload/download (Expedited & Segmented), send NMT/SYNC commands, or load an EDS dictionary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "write", "nmt", "sync", "load_eds"], "default": "read" },
                    "channel": { "type": "integer", "default": 0 },
                    "nodeId": { "type": "integer", "description": "CANopen Node-ID (1..127, or 0=All for NMT)" },
                    "index": { "description": "16-bit Object Dictionary index (e.g. '0x1008')" },
                    "subIndex": { "default": 0 },
                    "dataHex": { "type": "string", "description": "Little-endian hex bytes for SDO write" },
                    "nmtCmd": { "description": "NMT command byte (0x01 Start, 0x02 Stop, 0x80 PreOp, 0x81 Reset)" },
                    "edsPath": { "type": "string" },
                    "useDemoEds": { "type": "boolean" },
                    "timeoutMs": { "type": "integer", "default": 600 }
                },
                "required": ["action"]
            }
        }
    ])
}
