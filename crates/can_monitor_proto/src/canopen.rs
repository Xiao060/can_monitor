use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use can_monitor_core::{CanFrame, FrameDirection};

const MAX_EVENTS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanOpenService {
    Nmt,
    Sync,
    Emcy,
    Time,
    Tpdo1,
    Rpdo1,
    Tpdo2,
    Rpdo2,
    Tpdo3,
    Rpdo3,
    Tpdo4,
    Rpdo4,
    SdoTx,
    SdoRx,
    Heartbeat,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdsEntryDto {
    pub index: u16,
    pub sub_index: u8,
    pub name: String,
    pub data_type: String,
    pub access_type: String,
    pub default_value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdsSummaryDto {
    pub loaded: bool,
    pub file_name: String,
    pub product_name: String,
    pub vendor_name: String,
    pub entries: Vec<EdsEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanOpenNodeDto {
    pub node_id: u8,
    pub channel: u8,
    pub nmt_state: String,
    pub last_seen_us: u64,
    pub heartbeat_period_ms: f64,
    pub heartbeat_count: u64,
    pub emcy_count: u64,
    pub last_emcy: Option<String>,
    pub pdo_count: u64,
    pub sdo_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanOpenEventDto {
    pub timestamp_us: u64,
    pub channel: u8,
    pub direction: FrameDirection,
    pub cob_id: u32,
    pub service: CanOpenService,
    pub node_id: Option<u8>,
    pub summary: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanOpenSnapshotDto {
    pub nodes: Vec<CanOpenNodeDto>,
    pub events: Vec<CanOpenEventDto>,
    pub eds: EdsSummaryDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SdoResultDto {
    pub ok: bool,
    pub node_id: u8,
    pub index: u16,
    pub sub_index: u8,
    pub object_name: Option<String>,
    pub data: Vec<u8>,
    pub formatted: String,
    pub abort_code: Option<u32>,
    pub abort_desc: Option<String>,
    pub elapsed_ms: f64,
    pub error: Option<String>,
}

pub fn classify_cob_id(id: u32) -> (CanOpenService, Option<u8>) {
    match id {
        0x000 => (CanOpenService::Nmt, None),
        0x080 => (CanOpenService::Sync, None),
        0x081..=0x0FF => (CanOpenService::Emcy, Some((id - 0x080) as u8)),
        0x100 => (CanOpenService::Time, None),
        0x181..=0x1FF => (CanOpenService::Tpdo1, Some((id - 0x180) as u8)),
        0x201..=0x27F => (CanOpenService::Rpdo1, Some((id - 0x200) as u8)),
        0x281..=0x2FF => (CanOpenService::Tpdo2, Some((id - 0x280) as u8)),
        0x301..=0x37F => (CanOpenService::Rpdo2, Some((id - 0x300) as u8)),
        0x381..=0x3FF => (CanOpenService::Tpdo3, Some((id - 0x380) as u8)),
        0x401..=0x47F => (CanOpenService::Rpdo3, Some((id - 0x400) as u8)),
        0x481..=0x4FF => (CanOpenService::Tpdo4, Some((id - 0x480) as u8)),
        0x501..=0x57F => (CanOpenService::Rpdo4, Some((id - 0x500) as u8)),
        0x581..=0x5FF => (CanOpenService::SdoTx, Some((id - 0x580) as u8)),
        0x601..=0x67F => (CanOpenService::SdoRx, Some((id - 0x600) as u8)),
        0x701..=0x77F => (CanOpenService::Heartbeat, Some((id - 0x700) as u8)),
        _ => (CanOpenService::Unknown, None),
    }
}

pub fn nmt_cmd_name(cmd: u8) -> &'static str {
    match cmd {
        0x01 => "Start Remote Node (启动节点)",
        0x02 => "Stop Remote Node (停止节点)",
        0x80 => "Enter Pre-Operational (预操作)",
        0x81 => "Reset Node (复位节点)",
        0x82 => "Reset Communication (复位通信)",
        _ => "Unknown NMT Cmd",
    }
}

pub fn nmt_state_name(state: u8) -> &'static str {
    match state & 0x7F {
        0x00 => "Boot-up (0x00)",
        0x04 => "Stopped (0x04)",
        0x05 => "Operational (0x05)",
        0x7F => "Pre-Operational (0x7F)",
        _ => "Unknown",
    }
}

pub fn sdo_abort_desc(code: u32) -> &'static str {
    match code {
        0x0503_0000 => "Toggle bit 未翻转 (Toggle bit not alternated)",
        0x0504_0000 => "SDO 协议超时 (SDO protocol timed out)",
        0x0504_0001 => "无效或未知 SDO 命令字 (Command specifier invalid)",
        0x0504_0005 => "内存不足 (Out of memory)",
        0x0601_0000 => "不支持访问该对象 (Unsupported access to an object)",
        0x0601_0001 => "尝试读取只写对象 (Read a write-only object)",
        0x0601_0002 => "尝试写入只读对象 (Write a read-only object)",
        0x0602_0000 => "对象字典中不存在该索引 (Object does not exist)",
        0x0604_0041 => "对象不可映射到 PDO (Cannot be mapped to PDO)",
        0x0604_0042 => "映射对象超出 PDO 长度 (Exceeds PDO length)",
        0x0607_0010 => "数据类型或长度不匹配 (Data type/length mismatch)",
        0x0607_0012 => "参数长度过长 (Length too high)",
        0x0607_0013 => "参数长度过短 (Length too low)",
        0x0609_0011 => "子索引不存在 (Sub-index does not exist)",
        0x0609_0030 => "写入值超出有效范围 (Invalid value for parameter)",
        0x0609_0031 => "写入值过大 (Value too high)",
        0x0609_0032 => "写入值过小 (Value too low)",
        0x0800_0000 => "一般性错误 (General error)",
        0x0800_0020 => "数据无法传输或保存 (Cannot transfer/store)",
        0x0800_0022 => "当前设备状态禁止该操作 (Device state forbids access)",
        _ => "未知 SDO 中止码 (Unknown Abort Code)",
    }
}

fn eds_datatype_name(code: &str) -> String {
    let trimmed = code.trim().trim_start_matches("0x").trim_start_matches("0X");
    match u16::from_str_radix(trimmed, 16).ok() {
        Some(0x0001) => "BOOLEAN".into(),
        Some(0x0002) => "INT8".into(),
        Some(0x0003) => "INT16".into(),
        Some(0x0004) => "INT32".into(),
        Some(0x0005) => "UINT8".into(),
        Some(0x0006) => "UINT16".into(),
        Some(0x0007) => "UINT32".into(),
        Some(0x0008) => "REAL32".into(),
        Some(0x0009) => "VISIBLE_STRING".into(),
        Some(0x000A) => "OCTET_STRING".into(),
        Some(0x001B) => "UINT64".into(),
        _ => code.trim().to_string(),
    }
}

#[derive(Debug, Default)]
pub struct EdsDictionary {
    pub loaded: bool,
    pub file_name: String,
    pub product_name: String,
    pub vendor_name: String,
    pub entries: BTreeMap<(u16, u8), EdsEntryDto>,
}

impl EdsDictionary {
    pub fn parse(file_name: String, text: &str) -> Result<Self, String> {
        let mut dict = Self {
            loaded: true,
            file_name,
            ..Default::default()
        };
        let mut section = String::new();
        let mut cur_entry: Option<EdsEntryDto> = None;

        let flush = |cur: &mut Option<EdsEntryDto>, map: &mut BTreeMap<(u16, u8), EdsEntryDto>| {
            if let Some(e) = cur.take() {
                if !e.name.is_empty() {
                    map.insert((e.index, e.sub_index), e);
                }
            }
        };

        for raw_line in text.lines() {
            let line = raw_line.split(';').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                flush(&mut cur_entry, &mut dict.entries);
                section = line[1..line.len() - 1].trim().to_string();
                let lower = section.to_ascii_lowercase();
                if let Some((idx_str, sub_str)) = lower.split_once("sub") {
                    if let (Ok(idx), Ok(sub)) = (
                        u16::from_str_radix(idx_str, 16),
                        u8::from_str_radix(sub_str, 16),
                    ) {
                        cur_entry = Some(EdsEntryDto {
                            index: idx,
                            sub_index: sub,
                            name: String::new(),
                            data_type: String::new(),
                            access_type: String::new(),
                            default_value: String::new(),
                        });
                    }
                } else if section.len() == 4 {
                    if let Ok(idx) = u16::from_str_radix(&section, 16) {
                        cur_entry = Some(EdsEntryDto {
                            index: idx,
                            sub_index: 0,
                            name: String::new(),
                            data_type: String::new(),
                            access_type: String::new(),
                            default_value: String::new(),
                        });
                    }
                }
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                if section.eq_ignore_ascii_case("DeviceInfo") {
                    match key.as_str() {
                        "productname" => dict.product_name = val.to_string(),
                        "vendorname" => dict.vendor_name = val.to_string(),
                        _ => {}
                    }
                } else if let Some(entry) = cur_entry.as_mut() {
                    match key.as_str() {
                        "parametername" => entry.name = val.to_string(),
                        "datatype" => entry.data_type = eds_datatype_name(val),
                        "accesstype" => entry.access_type = val.to_string(),
                        "defaultvalue" => entry.default_value = val.to_string(),
                        _ => {}
                    }
                }
            }
        }
        flush(&mut cur_entry, &mut dict.entries);
        if dict.entries.is_empty() {
            return Err("EDS/DCF 文件中未解析到有效的对象字典项".into());
        }
        Ok(dict)
    }

    pub fn lookup(&self, index: u16, sub_index: u8) -> Option<&EdsEntryDto> {
        self.entries
            .get(&(index, sub_index))
            .or_else(|| self.entries.get(&(index, 0)))
    }

    pub fn summary(&self) -> EdsSummaryDto {
        EdsSummaryDto {
            loaded: self.loaded,
            file_name: self.file_name.clone(),
            product_name: self.product_name.clone(),
            vendor_name: self.vendor_name.clone(),
            entries: self.entries.values().cloned().collect(),
        }
    }
}

pub fn build_nmt_frame(channel: u8, cmd: u8, node_id: u8) -> Result<CanFrame, String> {
    let mut f = CanFrame::new(channel, 0x000, &[cmd, node_id]).map_err(|e| e.to_string())?;
    f.direction = FrameDirection::Tx;
    Ok(f)
}

pub fn build_sync_frame(channel: u8) -> Result<CanFrame, String> {
    let mut f = CanFrame::new(channel, 0x080, &[]).map_err(|e| e.to_string())?;
    f.direction = FrameDirection::Tx;
    Ok(f)
}

fn format_sdo_bytes(data: &[u8]) -> String {
    let hex: Vec<String> = data.iter().map(|b| format!("{b:02X}")).collect();
    let mut out = hex.join(" ");
    match data.len() {
        1 => out.push_str(&format!("  (u8={})", data[0])),
        2 => out.push_str(&format!(
            "  (u16={}, i16={})",
            u16::from_le_bytes([data[0], data[1]]),
            i16::from_le_bytes([data[0], data[1]])
        )),
        4 => out.push_str(&format!(
            "  (u32={}, i32={})",
            u32::from_le_bytes([data[0], data[1], data[2], data[3]]),
            i32::from_le_bytes([data[0], data[1], data[2], data[3]])
        )),
        _ => {
            if !data.is_empty() && data.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
                out.push_str(&format!("  (\"{}\")", String::from_utf8_lossy(data)));
            }
        }
    }
    out
}

/// Blocking SDO Upload (Read) supporting Expedited and Segmented transfers.
pub fn sdo_upload<F>(
    channel: u8,
    node_id: u8,
    index: u16,
    sub_index: u8,
    timeout_ms: u32,
    object_name: Option<String>,
    rx: &Receiver<CanFrame>,
    mut send_frame: F,
) -> SdoResultDto
where
    F: FnMut(CanFrame) -> Result<(), String>,
{
    let started = Instant::now();
    if !(1..=127).contains(&node_id) {
        return SdoResultDto::err(node_id, index, sub_index, object_name, "Node-ID 必须在 1..127 之间".into(), 0.0);
    }
    let tx_cob = 0x600 + node_id as u32;
    let rx_cob = 0x580 + node_id as u32;
    let idx_le = index.to_le_bytes();
    let init_req = [0x40, idx_le[0], idx_le[1], sub_index, 0, 0, 0, 0];

    let mut f = CanFrame::new(channel, tx_cob, &init_req).unwrap();
    f.direction = FrameDirection::Tx;
    if let Err(e) = send_frame(f) {
        return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
    }

    let first = match wait_sdo_reply(channel, rx_cob, timeout_ms, rx) {
        Ok(b) => b,
        Err(e) => {
            return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
        }
    };

    let cmd = first[0];
    let scs = cmd >> 5;
    if scs == 4 {
        let code = u32::from_le_bytes([first[4], first[5], first[6], first[7]]);
        return SdoResultDto::abort(node_id, index, sub_index, object_name, code, started.elapsed().as_secs_f64() * 1000.0);
    }
    if scs != 2 {
        return SdoResultDto::err(
            node_id,
            index,
            sub_index,
            object_name,
            format!("非预期 SDO Upload 响应命令字 0x{cmd:02X}"),
            started.elapsed().as_secs_f64() * 1000.0,
        );
    }

    let expedited = (cmd & 0x02) != 0;
    let size_indicated = (cmd & 0x01) != 0;
    if expedited {
        let valid_len = if size_indicated {
            4usize.saturating_sub(((cmd >> 2) & 0x03) as usize)
        } else {
            4
        };
        let data = first[4..4 + valid_len].to_vec();
        let formatted = format_sdo_bytes(&data);
        return SdoResultDto {
            ok: true,
            node_id,
            index,
            sub_index,
            object_name,
            data,
            formatted,
            abort_code: None,
            abort_desc: None,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            error: None,
        };
    }

    // Segmented Upload
    let mut assembled = Vec::new();
    let mut toggle: u8 = 0;
    for _ in 0..512 {
        let seg_req = [0x60 | (toggle << 4), 0, 0, 0, 0, 0, 0, 0];
        let mut sf = CanFrame::new(channel, tx_cob, &seg_req).unwrap();
        sf.direction = FrameDirection::Tx;
        if let Err(e) = send_frame(sf) {
            return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
        }
        let seg = match wait_sdo_reply(channel, rx_cob, timeout_ms, rx) {
            Ok(b) => b,
            Err(e) => {
                return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
            }
        };
        let sc = seg[0];
        if (sc >> 5) == 4 {
            let code = u32::from_le_bytes([seg[4], seg[5], seg[6], seg[7]]);
            return SdoResultDto::abort(node_id, index, sub_index, object_name, code, started.elapsed().as_secs_f64() * 1000.0);
        }
        if (sc >> 5) != 0 {
            return SdoResultDto::err(
                node_id,
                index,
                sub_index,
                object_name,
                format!("分段响应命令字异常 0x{sc:02X}"),
                started.elapsed().as_secs_f64() * 1000.0,
            );
        }
        let rx_toggle = (sc >> 4) & 1;
        if rx_toggle != toggle {
            return SdoResultDto::err(
                node_id,
                index,
                sub_index,
                object_name,
                "SDO 分段 Toggle bit 校验失败".into(),
                started.elapsed().as_secs_f64() * 1000.0,
            );
        }
        let unused = ((sc >> 1) & 0x07) as usize;
        let valid = 7usize.saturating_sub(unused);
        assembled.extend_from_slice(&seg[1..1 + valid]);
        let complete = (sc & 0x01) != 0;
        if complete {
            let formatted = format_sdo_bytes(&assembled);
            return SdoResultDto {
                ok: true,
                node_id,
                index,
                sub_index,
                object_name,
                data: assembled,
                formatted,
                abort_code: None,
                abort_desc: None,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                error: None,
            };
        }
        toggle ^= 1;
    }

    SdoResultDto::err(node_id, index, sub_index, object_name, "SDO 分段超出上限".into(), started.elapsed().as_secs_f64() * 1000.0)
}

/// Blocking SDO Download (Write) supporting Expedited (1..4B) and Segmented (>4B).
pub fn sdo_download<F>(
    channel: u8,
    node_id: u8,
    index: u16,
    sub_index: u8,
    payload: &[u8],
    timeout_ms: u32,
    object_name: Option<String>,
    rx: &Receiver<CanFrame>,
    mut send_frame: F,
) -> SdoResultDto
where
    F: FnMut(CanFrame) -> Result<(), String>,
{
    let started = Instant::now();
    if !(1..=127).contains(&node_id) {
        return SdoResultDto::err(node_id, index, sub_index, object_name, "Node-ID 必须在 1..127 之间".into(), 0.0);
    }
    if payload.is_empty() {
        return SdoResultDto::err(node_id, index, sub_index, object_name, "写入数据不能为空".into(), 0.0);
    }
    let tx_cob = 0x600 + node_id as u32;
    let rx_cob = 0x580 + node_id as u32;
    let idx_le = index.to_le_bytes();

    if payload.len() <= 4 {
        let n = (4 - payload.len()) as u8;
        let mut req = [0x23 | (n << 2), idx_le[0], idx_le[1], sub_index, 0, 0, 0, 0];
        req[4..4 + payload.len()].copy_from_slice(payload);
        let mut f = CanFrame::new(channel, tx_cob, &req).unwrap();
        f.direction = FrameDirection::Tx;
        if let Err(e) = send_frame(f) {
            return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
        }
        let reply = match wait_sdo_reply(channel, rx_cob, timeout_ms, rx) {
            Ok(b) => b,
            Err(e) => {
                return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
            }
        };
        if (reply[0] >> 5) == 4 {
            let code = u32::from_le_bytes([reply[4], reply[5], reply[6], reply[7]]);
            return SdoResultDto::abort(node_id, index, sub_index, object_name, code, started.elapsed().as_secs_f64() * 1000.0);
        }
        return SdoResultDto {
            ok: (reply[0] >> 5) == 3,
            node_id,
            index,
            sub_index,
            object_name,
            data: payload.to_vec(),
            formatted: format!("写入成功: {}", format_sdo_bytes(payload)),
            abort_code: None,
            abort_desc: None,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            error: if (reply[0] >> 5) == 3 {
                None
            } else {
                Some(format!("非预期响应 0x{:02X}", reply[0]))
            },
        };
    }

    // Segmented Download
    let len_le = (payload.len() as u32).to_le_bytes();
    let init_req = [0x21, idx_le[0], idx_le[1], sub_index, len_le[0], len_le[1], len_le[2], len_le[3]];
    let mut f = CanFrame::new(channel, tx_cob, &init_req).unwrap();
    f.direction = FrameDirection::Tx;
    if let Err(e) = send_frame(f) {
        return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
    }
    let init_reply = match wait_sdo_reply(channel, rx_cob, timeout_ms, rx) {
        Ok(b) => b,
        Err(e) => return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0),
    };
    if (init_reply[0] >> 5) == 4 {
        let code = u32::from_le_bytes([init_reply[4], init_reply[5], init_reply[6], init_reply[7]]);
        return SdoResultDto::abort(node_id, index, sub_index, object_name, code, started.elapsed().as_secs_f64() * 1000.0);
    }

    let mut offset = 0usize;
    let mut toggle: u8 = 0;
    while offset < payload.len() {
        let end = (offset + 7).min(payload.len());
        let chunk = &payload[offset..end];
        let is_last = end >= payload.len();
        let unused = (7 - chunk.len()) as u8;
        let cmd = (toggle << 4) | (unused << 1) | u8::from(is_last);
        let mut req = [cmd, 0, 0, 0, 0, 0, 0, 0];
        req[1..1 + chunk.len()].copy_from_slice(chunk);
        let mut sf = CanFrame::new(channel, tx_cob, &req).unwrap();
        sf.direction = FrameDirection::Tx;
        if let Err(e) = send_frame(sf) {
            return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0);
        }
        let ack = match wait_sdo_reply(channel, rx_cob, timeout_ms, rx) {
            Ok(b) => b,
            Err(e) => return SdoResultDto::err(node_id, index, sub_index, object_name, e, started.elapsed().as_secs_f64() * 1000.0),
        };
        if (ack[0] >> 5) == 4 {
            let code = u32::from_le_bytes([ack[4], ack[5], ack[6], ack[7]]);
            return SdoResultDto::abort(node_id, index, sub_index, object_name, code, started.elapsed().as_secs_f64() * 1000.0);
        }
        toggle ^= 1;
        offset = end;
    }

    SdoResultDto {
        ok: true,
        node_id,
        index,
        sub_index,
        object_name,
        data: payload.to_vec(),
        formatted: format!("分段写入成功 ({}B): {}", payload.len(), format_sdo_bytes(payload)),
        abort_code: None,
        abort_desc: None,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        error: None,
    }
}

fn wait_sdo_reply(
    channel: u8,
    rx_cob: u32,
    timeout_ms: u32,
    rx: &Receiver<CanFrame>,
) -> Result<[u8; 8], String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(50) as u64);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(format!("SDO 响应超时 ({timeout_ms} ms, COB-ID=0x{rx_cob:03X})"));
        }
        let frame = rx
            .recv_timeout(rem)
            .map_err(|_| format!("SDO 响应超时 ({timeout_ms} ms, COB-ID=0x{rx_cob:03X})"))?;
        if frame.channel == channel
            && !frame.is_extended
            && frame.id == rx_cob
            && frame.direction == FrameDirection::Rx
            && frame.len >= 8
        {
            let mut b = [0u8; 8];
            b.copy_from_slice(&frame.data[..8]);
            return Ok(b);
        }
    }
}

impl SdoResultDto {
    fn err(
        node_id: u8,
        index: u16,
        sub_index: u8,
        object_name: Option<String>,
        error: String,
        elapsed_ms: f64,
    ) -> Self {
        Self {
            ok: false,
            node_id,
            index,
            sub_index,
            object_name,
            data: Vec::new(),
            formatted: error.clone(),
            abort_code: None,
            abort_desc: None,
            elapsed_ms,
            error: Some(error),
        }
    }

    fn abort(
        node_id: u8,
        index: u16,
        sub_index: u8,
        object_name: Option<String>,
        code: u32,
        elapsed_ms: f64,
    ) -> Self {
        let desc = sdo_abort_desc(code).to_string();
        Self {
            ok: false,
            node_id,
            index,
            sub_index,
            object_name,
            data: Vec::new(),
            formatted: format!("SDO Abort 0x{code:08X}: {desc}"),
            abort_code: Some(code),
            abort_desc: Some(desc.clone()),
            elapsed_ms,
            error: Some(format!("Abort 0x{code:08X}: {desc}")),
        }
    }
}

/// Passive bus monitor that decodes all CANopen traffic & tracks live nodes.
#[derive(Default)]
pub struct CanOpenMonitor {
    nodes: BTreeMap<(u8, u8), CanOpenNodeDto>,
    events: VecDeque<CanOpenEventDto>,
    pub eds: EdsDictionary,
    // Active passive SDO segmented reassembly per (channel, node_id)
    sdo_seg: HashMap<(u8, u8), (u16, u8, Vec<u8>)>,
}

impl CanOpenMonitor {
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.events.clear();
        self.sdo_seg.clear();
    }

    pub fn load_eds(&mut self, name: String, content: &str) -> Result<EdsSummaryDto, String> {
        self.eds = EdsDictionary::parse(name, content)?;
        Ok(self.eds.summary())
    }

    pub fn observe(&mut self, frame: &CanFrame) {
        if frame.is_extended || frame.id > 0x77F {
            return;
        }
        let (svc, node_id) = classify_cob_id(frame.id);
        if svc == CanOpenService::Unknown {
            return;
        }
        let p = frame.payload();
        let summary = match svc {
            CanOpenService::Nmt => {
                if p.len() >= 2 {
                    let target = if p[1] == 0 {
                        "All Nodes".to_string()
                    } else {
                        format!("Node {}", p[1])
                    };
                    format!("NMT {} -> {}", nmt_cmd_name(p[0]), target)
                } else {
                    "NMT (len < 2)".into()
                }
            }
            CanOpenService::Sync => {
                if p.is_empty() {
                    "SYNC 同步脉冲".into()
                } else {
                    format!("SYNC Counter={}", p[0])
                }
            }
            CanOpenService::Time => "TIME 时间戳广播".into(),
            CanOpenService::Emcy => {
                let txt = if p.len() >= 3 {
                    let err_code = u16::from_le_bytes([p[0], p[1]]);
                    let err_reg = p[2];
                    format!("EMCY Err=0x{err_code:04X}, Reg=0x{err_reg:02X}")
                } else {
                    "EMCY".into()
                };
                if let Some(nid) = node_id {
                    let node = self.touch_node(frame.channel, nid, frame.timestamp_us);
                    node.emcy_count += 1;
                    node.last_emcy = Some(txt.clone());
                }
                txt
            }
            CanOpenService::Heartbeat => {
                let st = p.first().copied().unwrap_or(0xFF);
                let name = nmt_state_name(st).to_string();
                if let Some(nid) = node_id {
                    let node = self.touch_node(frame.channel, nid, frame.timestamp_us);
                    if node.heartbeat_count > 0 && frame.timestamp_us >= node.last_seen_us {
                        node.heartbeat_period_ms =
                            (frame.timestamp_us - node.last_seen_us) as f64 / 1000.0;
                    }
                    node.last_seen_us = frame.timestamp_us;
                    node.heartbeat_count += 1;
                    node.nmt_state = name.clone();
                }
                format!("Heartbeat: {name}")
            }
            CanOpenService::Tpdo1
            | CanOpenService::Tpdo2
            | CanOpenService::Tpdo3
            | CanOpenService::Tpdo4
            | CanOpenService::Rpdo1
            | CanOpenService::Rpdo2
            | CanOpenService::Rpdo3
            | CanOpenService::Rpdo4 => {
                if let Some(nid) = node_id {
                    let node = self.touch_node(frame.channel, nid, frame.timestamp_us);
                    node.pdo_count += 1;
                }
                format!("{svc:?} ({}B)", p.len())
            }
            CanOpenService::SdoRx | CanOpenService::SdoTx => {
                if let Some(nid) = node_id {
                    let node = self.touch_node(frame.channel, nid, frame.timestamp_us);
                    node.sdo_count += 1;
                }
                self.describe_sdo(frame.channel, node_id.unwrap_or(0), svc, p)
            }
            CanOpenService::Unknown => return,
        };

        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(CanOpenEventDto {
            timestamp_us: frame.timestamp_us,
            channel: frame.channel,
            direction: frame.direction,
            cob_id: frame.id,
            service: svc,
            node_id,
            summary,
            data: p.to_vec(),
        });
    }

    fn touch_node(&mut self, channel: u8, node_id: u8, ts_us: u64) -> &mut CanOpenNodeDto {
        self.nodes
            .entry((channel, node_id))
            .or_insert_with(|| CanOpenNodeDto {
                node_id,
                channel,
                nmt_state: "Active (No HB)".into(),
                last_seen_us: ts_us,
                heartbeat_period_ms: 0.0,
                heartbeat_count: 0,
                emcy_count: 0,
                last_emcy: None,
                pdo_count: 0,
                sdo_count: 0,
            })
    }

    fn describe_sdo(&mut self, channel: u8, node_id: u8, svc: CanOpenService, p: &[u8]) -> String {
        if p.len() < 4 {
            return format!("{svc:?} (short)");
        }
        let cmd = p[0];
        let cs = cmd >> 5;
        let idx = u16::from_le_bytes([p[1], p[2]]);
        let sub = p[3];
        let obj_label = self
            .eds
            .lookup(idx, sub)
            .map(|e| format!(" [{}]", e.name))
            .unwrap_or_default();

        if cs == 4 && p.len() >= 8 {
            let code = u32::from_le_bytes([p[4], p[5], p[6], p[7]]);
            return format!(
                "SDO Abort 0x{idx:04X}:{sub:02X}{obj_label} -> 0x{code:08X} ({})",
                sdo_abort_desc(code)
            );
        }

        match svc {
            CanOpenService::SdoRx => match cs {
                2 => format!("SDO Read Req 0x{idx:04X}:{sub:02X}{obj_label}"),
                1 => {
                    if (cmd & 0x02) != 0 && p.len() >= 8 {
                        let valid = 4usize.saturating_sub(((cmd >> 2) & 0x03) as usize);
                        format!(
                            "SDO Write (Exp) 0x{idx:04X}:{sub:02X}{obj_label} = {}",
                            format_sdo_bytes(&p[4..4 + valid])
                        )
                    } else {
                        self.sdo_seg.insert((channel, node_id), (idx, sub, Vec::new()));
                        format!("SDO Write Init (Seg) 0x{idx:04X}:{sub:02X}{obj_label}")
                    }
                }
                3 => "SDO Upload Seg Req".into(),
                0 => "SDO Download Seg Data".into(),
                _ => format!("SDO Client cmd=0x{cmd:02X}"),
            },
            CanOpenService::SdoTx => match cs {
                2 => {
                    if (cmd & 0x02) != 0 && p.len() >= 8 {
                        let valid = 4usize.saturating_sub(((cmd >> 2) & 0x03) as usize);
                        format!(
                            "SDO Read Resp (Exp) 0x{idx:04X}:{sub:02X}{obj_label} = {}",
                            format_sdo_bytes(&p[4..4 + valid])
                        )
                    } else {
                        self.sdo_seg.insert((channel, node_id), (idx, sub, Vec::new()));
                        format!("SDO Read Resp Init (Seg) 0x{idx:04X}:{sub:02X}{obj_label}")
                    }
                }
                3 => format!("SDO Write Ack 0x{idx:04X}:{sub:02X}{obj_label}"),
                0 => {
                    let unused = ((cmd >> 1) & 0x07) as usize;
                    let valid = 7usize.saturating_sub(unused).min(p.len().saturating_sub(1));
                    let last = (cmd & 1) != 0;
                    if let Some((si, ss, buf)) = self.sdo_seg.get_mut(&(channel, node_id)) {
                        buf.extend_from_slice(&p[1..1 + valid]);
                        if last {
                            let (i2, s2, data) = self.sdo_seg.remove(&(channel, node_id)).unwrap();
                            return format!(
                                "SDO Read Seg Done 0x{i2:04X}:{s2:02X} ({}B): {}",
                                data.len(),
                                format_sdo_bytes(&data)
                            );
                        }
                        return format!("SDO Read Seg 0x{si:04X}:{ss:02X} (+{valid}B)");
                    }
                    format!("SDO Upload Seg (+{valid}B)")
                }
                1 => "SDO Download Seg Ack".into(),
                _ => format!("SDO Server cmd=0x{cmd:02X}"),
            },
            _ => String::new(),
        }
    }

    pub fn snapshot(&self) -> CanOpenSnapshotDto {
        CanOpenSnapshotDto {
            nodes: self.nodes.values().cloned().collect(),
            events: self.events.iter().rev().take(300).cloned().collect(),
            eds: self.eds.summary(),
        }
    }
}

pub const BUILTIN_DEMO_EDS: &str = r#"[DeviceInfo]
VendorName=CAN Monitor
ProductName=CanMonitor-CiA402-ServoDemo

[1000]
ParameterName=Device Type
DataType=0x0007
AccessType=ro
DefaultValue=0x00020192

[1001]
ParameterName=Error Register
DataType=0x0005
AccessType=ro
DefaultValue=0

[1008]
ParameterName=Manufacturer Device Name
DataType=0x0009
AccessType=const
DefaultValue=CANM-SERVO-402

[1017]
ParameterName=Producer Heartbeat Time
DataType=0x0006
AccessType=rw
DefaultValue=1000

[1018sub1]
ParameterName=Vendor-ID
DataType=0x0007
AccessType=ro
DefaultValue=0x00003562

[1018sub2]
ParameterName=Product Code
DataType=0x0007
AccessType=ro
DefaultValue=0x00000200

[6040]
ParameterName=Controlword
DataType=0x0006
AccessType=rw
DefaultValue=0

[6041]
ParameterName=Statusword
DataType=0x0006
AccessType=ro
DefaultValue=0x0250

[6064]
ParameterName=Position Actual Value
DataType=0x0004
AccessType=ro
DefaultValue=0

[606C]
ParameterName=Velocity Actual Value
DataType=0x0004
AccessType=ro
DefaultValue=0
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn canopen_eds_classify_and_segmented_sdo_upload() {
        let mut mon = CanOpenMonitor::default();
        let eds = mon.load_eds("demo.eds".into(), BUILTIN_DEMO_EDS).unwrap();
        assert_eq!(eds.product_name, "CanMonitor-CiA402-ServoDemo");
        assert!(mon.eds.lookup(0x6040, 0).unwrap().name == "Controlword");
        assert!(mon.eds.lookup(0x1018, 1).unwrap().name == "Vendor-ID");

        // Heartbeat + EMCY observation
        let mut hb = CanFrame::new(0, 0x705, &[0x05]).unwrap();
        hb.timestamp_us = 100_000;
        mon.observe(&hb);
        let mut emcy = CanFrame::new(0, 0x085, &[0x10, 0x23, 0x01, 0, 0, 0, 0, 0]).unwrap();
        emcy.timestamp_us = 200_000;
        mon.observe(&emcy);
        let snap = mon.snapshot();
        assert_eq!(snap.nodes.len(), 1);
        assert_eq!(snap.nodes[0].node_id, 5);
        assert_eq!(snap.nodes[0].emcy_count, 1);

        // Segmented SDO upload of 14-byte device name "CANM-SERVO-402" from Node 5 (0x1008:00)
        let (tx, rx) = mpsc::channel();
        let mut step = 0u8;
        let res = sdo_upload(0, 5, 0x1008, 0, 300, Some("Manufacturer Device Name".into()), &rx, |_f| {
            let reply_bytes = match step {
                0 => [0x41, 0x08, 0x10, 0x00, 14, 0, 0, 0], // Segmented init, 14B
                1 => [0x00, b'C', b'A', b'N', b'M', b'-', b'S', b'E'], // toggle=0, 7B
                _ => [0x11, b'R', b'V', b'O', b'-', b'4', b'0', b'2'], // toggle=1, 7B, last=1
            };
            step += 1;
            let mut rf = CanFrame::new(0, 0x585, &reply_bytes).unwrap();
            rf.direction = FrameDirection::Rx;
            tx.send(rf).unwrap();
            Ok(())
        });
        assert!(res.ok);
        assert_eq!(res.data, b"CANM-SERVO-402");
        assert!(res.formatted.contains("CANM-SERVO-402"));
    }
}
