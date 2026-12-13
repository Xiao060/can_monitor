use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SignalValueType {
    #[default]
    Integer,
    Float32,
    Float64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbcSignal {
    pub name: String,
    pub start_bit: u16,
    pub length: u16,
    /// `true` = Motorola (Big-Endian `@0`), `false` = Intel (Little-Endian `@1`).
    pub is_big_endian: bool,
    pub is_signed: bool,
    pub value_type: SignalValueType,
    pub factor: f64,
    pub offset: f64,
    pub min: f64,
    pub max: f64,
    pub unit: String,
    pub is_mux_switch: bool,
    pub mux_value: Option<u64>,
    pub value_table: HashMap<i64, String>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbcMessage {
    pub id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub name: String,
    pub dlc: u8,
    pub transmitter: String,
    pub signals: Vec<DbcSignal>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbcDatabase {
    pub db_id: String,
    pub name: String,
    /// `None` = applies to all channels; `Some(0)` = CAN0; `Some(1)` = CAN1.
    pub channel: Option<u8>,
    pub messages: Vec<DbcMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedSignalDto {
    pub name: String,
    pub raw_value: i64,
    pub physical_value: f64,
    pub formatted: String,
    pub unit: String,
    pub enum_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedMessageDto {
    pub db_name: String,
    pub message_name: String,
    pub signals: Vec<DecodedSignalDto>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawBitSpec {
    pub start_bit: u16,
    pub length: u16,
    pub is_big_endian: bool,
    pub is_signed: bool,
    pub factor: f64,
    pub offset: f64,
}

/// Extracts an unsigned 64-bit value from a CAN / CAN-FD payload (0..=64 bytes).
/// - Intel (`is_big_endian == false`): `start_bit` is the LSB bit index (`byte*8 + bit`).
/// - Motorola (`is_big_endian == true`): `start_bit` is the MSB bit index in DBC sawtooth numbering
///   (walking towards lower bit index within a byte, then wrapping to bit 7 of the next byte).
pub fn extract_raw_bits(
    payload: &[u8],
    start_bit: u16,
    length: u16,
    is_big_endian: bool,
) -> u64 {
    let len = length.min(64) as usize;
    if len == 0 || payload.is_empty() {
        return 0;
    }
    let mut raw = 0u64;
    if !is_big_endian {
        // Intel Little-Endian
        for i in 0..len {
            let bit_pos = start_bit as usize + i;
            let byte_idx = bit_pos / 8;
            let bit_in_byte = bit_pos % 8;
            if byte_idx < payload.len() && ((payload[byte_idx] >> bit_in_byte) & 1) != 0 {
                raw |= 1u64 << i;
            }
        }
    } else {
        // Motorola Big-Endian (DBC sawtooth order starting from MSB)
        let mut byte_idx = (start_bit / 8) as usize;
        let mut bit_in_byte = (start_bit % 8) as i32;
        for _ in 0..len {
            raw <<= 1;
            if byte_idx < payload.len() && ((payload[byte_idx] >> (bit_in_byte as u32)) & 1) != 0 {
                raw |= 1;
            }
            bit_in_byte -= 1;
            if bit_in_byte < 0 {
                byte_idx += 1;
                bit_in_byte = 7;
            }
        }
    }
    raw
}

/// Inserts an unsigned 64-bit value into a CAN / CAN-FD payload using Intel or Motorola bit order.
pub fn insert_raw_bits(
    payload: &mut [u8],
    start_bit: u16,
    length: u16,
    is_big_endian: bool,
    raw: u64,
) {
    let len = length.min(64) as usize;
    if len == 0 || payload.is_empty() {
        return;
    }
    if !is_big_endian {
        for i in 0..len {
            let bit_pos = start_bit as usize + i;
            let byte_idx = bit_pos / 8;
            let bit_in_byte = bit_pos % 8;
            if byte_idx < payload.len() {
                if ((raw >> i) & 1) != 0 {
                    payload[byte_idx] |= 1u8 << bit_in_byte;
                } else {
                    payload[byte_idx] &= !(1u8 << bit_in_byte);
                }
            }
        }
    } else {
        let mut byte_idx = (start_bit / 8) as usize;
        let mut bit_in_byte = (start_bit % 8) as i32;
        for i in 0..len {
            let shift = len - 1 - i;
            if byte_idx < payload.len() {
                if ((raw >> shift) & 1) != 0 {
                    payload[byte_idx] |= 1u8 << (bit_in_byte as u32);
                } else {
                    payload[byte_idx] &= !(1u8 << (bit_in_byte as u32));
                }
            }
            bit_in_byte -= 1;
            if bit_in_byte < 0 {
                byte_idx += 1;
                bit_in_byte = 7;
            }
        }
    }
}

pub fn sign_extend(raw: u64, length: u16) -> i64 {
    if length == 0 || length >= 64 {
        return raw as i64;
    }
    let sign_bit = 1u64 << (length - 1);
    if (raw & sign_bit) != 0 {
        let mask = !((1u64 << length) - 1);
        (raw | mask) as i64
    } else {
        raw as i64
    }
}

pub fn decode_raw_spec(payload: &[u8], spec: RawBitSpec) -> f64 {
    let raw = extract_raw_bits(payload, spec.start_bit, spec.length, spec.is_big_endian);
    let val = if spec.is_signed {
        sign_extend(raw, spec.length) as f64
    } else {
        raw as f64
    };
    val * spec.factor + spec.offset
}

impl DbcSignal {
    pub fn decode(&self, payload: &[u8]) -> (i64, f64) {
        let raw_u64 = extract_raw_bits(payload, self.start_bit, self.length, self.is_big_endian);
        match self.value_type {
            SignalValueType::Float32 if self.length == 32 => {
                let f = f32::from_bits(raw_u64 as u32) as f64;
                (raw_u64 as i64, f * self.factor + self.offset)
            }
            SignalValueType::Float64 if self.length == 64 => {
                let f = f64::from_bits(raw_u64);
                (raw_u64 as i64, f * self.factor + self.offset)
            }
            _ => {
                let raw_i64 = if self.is_signed {
                    sign_extend(raw_u64, self.length)
                } else {
                    raw_u64 as i64
                };
                let phys = if self.is_signed {
                    (raw_i64 as f64) * self.factor + self.offset
                } else {
                    (raw_u64 as f64) * self.factor + self.offset
                };
                (raw_i64, phys)
            }
        }
    }

    pub fn encode(&self, payload: &mut [u8], physical_value: f64) {
        let scaled = if self.factor.abs() > 1e-18 {
            (physical_value - self.offset) / self.factor
        } else {
            physical_value - self.offset
        };
        let raw_u64 = match self.value_type {
            SignalValueType::Float32 if self.length == 32 => (scaled as f32).to_bits() as u64,
            SignalValueType::Float64 if self.length == 64 => scaled.to_bits(),
            _ => {
                if self.is_signed {
                    let v = scaled.round() as i64;
                    let mask = if self.length >= 64 {
                        u64::MAX
                    } else {
                        (1u64 << self.length) - 1
                    };
                    (v as u64) & mask
                } else {
                    let max_u = if self.length >= 64 {
                        u64::MAX
                    } else {
                        (1u64 << self.length) - 1
                    };
                    scaled.round().clamp(0.0, max_u as f64) as u64
                }
            }
        };
        insert_raw_bits(payload, self.start_bit, self.length, self.is_big_endian, raw_u64);
    }
}

fn format_phys(val: f64) -> String {
    if (val - val.round()).abs() < 1e-6 && val.abs() < 1e12 {
        format!("{:.0}", val.round())
    } else if val.abs() >= 100.0 {
        format!("{val:.2}")
    } else {
        format!("{val:.3}")
    }
}

impl DbcMessage {
    pub fn decode_signals(&self, payload: &[u8]) -> Vec<DecodedSignalDto> {
        // Resolve multiplexer switch value first if present
        let active_mux = self.signals.iter().find(|s| s.is_mux_switch).map(|sw| {
            extract_raw_bits(payload, sw.start_bit, sw.length, sw.is_big_endian)
        });

        let mut out = Vec::with_capacity(self.signals.len());
        for sig in &self.signals {
            if let Some(req_mux) = sig.mux_value
                && active_mux != Some(req_mux)
            {
                continue;
            }
            let (raw_value, physical_value) = sig.decode(payload);
            let enum_label = sig.value_table.get(&raw_value).cloned();
            let formatted = if let Some(ref lbl) = enum_label {
                format!("{lbl} ({raw_value})")
            } else if sig.unit.is_empty() {
                format_phys(physical_value)
            } else {
                format!("{} {}", format_phys(physical_value), sig.unit)
            };
            out.push(DecodedSignalDto {
                name: sig.name.clone(),
                raw_value,
                physical_value,
                formatted,
                unit: sig.unit.clone(),
                enum_label,
            });
        }
        out
    }

    pub fn encode_signals(&self, values: &HashMap<String, f64>) -> Vec<u8> {
        let len = (self.dlc as usize).min(64);
        let mut payload = vec![0u8; len];

        // Encode multiplexer switch first so we know which muxed signals belong
        let mut active_mux: Option<u64> = None;
        if let Some(sw) = self.signals.iter().find(|s| s.is_mux_switch) {
            let v = values.get(&sw.name).copied().unwrap_or(0.0);
            sw.encode(&mut payload, v);
            active_mux = Some(extract_raw_bits(
                &payload,
                sw.start_bit,
                sw.length,
                sw.is_big_endian,
            ));
        }

        for sig in &self.signals {
            if sig.is_mux_switch {
                continue;
            }
            if let Some(req_mux) = sig.mux_value
                && active_mux != Some(req_mux)
            {
                continue;
            }
            if let Some(&phys) = values.get(&sig.name) {
                sig.encode(&mut payload, phys);
            }
        }
        payload
    }
}

/// Parses a standard Vector `.dbc` text into a `DbcDatabase`.
pub fn parse_dbc(db_id: String, name: String, channel: Option<u8>, content: &str) -> Result<DbcDatabase, String> {
    let mut messages: Vec<DbcMessage> = Vec::new();
    let mut msg_idx_by_raw_id: HashMap<u32, usize> = HashMap::new();
    let mut current_msg_idx: Option<usize> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix("BO_ ") {
            // BO_ <raw_id> <name>: <dlc> <transmitter>
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            if tokens.len() >= 4
                && let Ok(raw_id) = tokens[0].parse::<u32>()
                && let Ok(dlc) = tokens[2].parse::<u8>()
            {
                let msg_name = tokens[1].trim_end_matches(':').to_string();
                let is_extended = (raw_id & 0x8000_0000) != 0;
                let id = raw_id & 0x1FFF_FFFF;
                let idx = messages.len();
                msg_idx_by_raw_id.insert(raw_id, idx);
                messages.push(DbcMessage {
                    id,
                    is_extended,
                    is_fd: dlc > 8,
                    name: msg_name,
                    dlc: dlc.min(64),
                    transmitter: tokens[3].to_string(),
                    signals: Vec::new(),
                    comment: None,
                });
                current_msg_idx = Some(idx);
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("SG_ ") {
            if let Some(m_idx) = current_msg_idx
                && let Some(sig) = parse_sg_line(rest)
            {
                messages[m_idx].signals.push(sig);
            }
            continue;
        }

        // End of message signals block on any non-SG line
        if !line.starts_with("SG_") {
            current_msg_idx = None;
        }

        if let Some(rest) = line.strip_prefix("VAL_ ") {
            // VAL_ <raw_id> <sig_name> <int> "<desc>" ... ;
            parse_val_line(rest, &msg_idx_by_raw_id, &mut messages);
            continue;
        }

        if let Some(rest) = line.strip_prefix("SIG_VALTYPE_ ") {
            // SIG_VALTYPE_ <raw_id> <sig_name> : <1=float|2=double>;
            parse_sig_valtype_line(rest, &msg_idx_by_raw_id, &mut messages);
            continue;
        }

        if let Some(rest) = line.strip_prefix("BA_ ") {
            // BA_ "VFrameFormat" BO_ <raw_id> <val>;  (14/15 = CAN FD)
            if rest.contains("\"VFrameFormat\"") && rest.contains(" BO_ ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if let Some(pos) = parts.iter().position(|&p| p == "BO_")
                    && pos + 2 < parts.len()
                    && let Ok(raw_id) = parts[pos + 1].parse::<u32>()
                    && let Ok(fmt_val) = parts[pos + 2].trim_end_matches(';').parse::<u32>()
                    && let Some(&m_idx) = msg_idx_by_raw_id.get(&raw_id)
                {
                    if fmt_val == 14 || fmt_val == 15 {
                        messages[m_idx].is_fd = true;
                    }
                }
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("CM_ ") {
            parse_cm_line(rest, &msg_idx_by_raw_id, &mut messages);
        }
    }

    // Filter out Vector pseudo-message VECTOR__INDEPENDENT_SIG_MSG (raw_id 0xC0000000)
    messages.retain(|m| m.name != "VECTOR__INDEPENDENT_SIG_MSG");

    if messages.is_empty() {
        return Err("DBC 文件中未解析到有效的 BO_ 报文定义".into());
    }

    Ok(DbcDatabase {
        db_id,
        name,
        channel,
        messages,
    })
}

fn parse_sg_line(rest: &str) -> Option<DbcSignal> {
    let (left, right) = rest.split_once(':')?;
    let left_tokens: Vec<&str> = left.split_whitespace().collect();
    if left_tokens.is_empty() {
        return None;
    }
    let name = left_tokens[0].to_string();
    let mut is_mux_switch = false;
    let mut mux_value = None;
    if let Some(&mux_tok) = left_tokens.get(1) {
        if mux_tok == "M" {
            is_mux_switch = true;
        } else if let Some(num) = mux_tok.strip_prefix('m') {
            let num_clean = num.trim_end_matches('M');
            if let Ok(v) = num_clean.parse::<u64>() {
                mux_value = Some(v);
            }
            if mux_tok.ends_with('M') {
                is_mux_switch = true;
            }
        }
    }

    // right: <start>|<len>@<0|1><+|-> (<factor>,<offset>) [<min>|<max>] "<unit>" <receivers>
    let r = right.trim();
    let (bit_spec, after_bit) = split_first_ws(r)?;
    let (start_str, len_order) = bit_spec.split_once('|')?;
    let (len_str, order_sign) = len_order.split_once('@')?;
    if order_sign.len() < 2 {
        return None;
    }
    let start_bit: u16 = start_str.parse().ok()?;
    let length: u16 = len_str.parse().ok()?;
    let is_big_endian = order_sign.starts_with('0');
    let is_signed = order_sign.as_bytes()[1] == b'-';

    let p_open = after_bit.find('(')?;
    let p_close = after_bit[p_open..].find(')')? + p_open;
    let (f_str, o_str) = after_bit[p_open + 1..p_close].split_once(',')?;
    let factor: f64 = f_str.trim().parse().ok()?;
    let offset: f64 = o_str.trim().parse().ok()?;

    let after_scale = &after_bit[p_close + 1..];
    let b_open = after_scale.find('[')?;
    let b_close = after_scale[b_open..].find(']')? + b_open;
    let (min_str, max_str) = after_scale[b_open + 1..b_close].split_once('|')?;
    let min: f64 = min_str.trim().parse().unwrap_or(0.0);
    let max: f64 = max_str.trim().parse().unwrap_or(0.0);

    let after_range = &after_scale[b_close + 1..];
    let unit = if let Some(q1) = after_range.find('"') {
        if let Some(q2) = after_range[q1 + 1..].find('"') {
            after_range[q1 + 1..q1 + 1 + q2].to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    Some(DbcSignal {
        name,
        start_bit,
        length,
        is_big_endian,
        is_signed,
        value_type: SignalValueType::Integer,
        factor,
        offset,
        min,
        max,
        unit,
        is_mux_switch,
        mux_value,
        value_table: HashMap::new(),
        comment: None,
    })
}

fn split_first_ws(s: &str) -> Option<(&str, &str)> {
    let idx = s.find(char::is_whitespace)?;
    Some((&s[..idx], s[idx..].trim_start()))
}

fn parse_val_line(rest: &str, msg_map: &HashMap<u32, usize>, messages: &mut [DbcMessage]) {
    let trimmed = rest.trim().trim_end_matches(';').trim();
    let Some((id_str, after_id)) = split_first_ws(trimmed) else {
        return;
    };
    let Ok(raw_id) = id_str.parse::<u32>() else {
        return;
    };
    let Some(&m_idx) = msg_map.get(&raw_id) else {
        return;
    };
    let Some((sig_name, mut pairs)) = split_first_ws(after_id) else {
        return;
    };
    let Some(sig) = messages[m_idx]
        .signals
        .iter_mut()
        .find(|s| s.name == sig_name)
    else {
        return;
    };
    while !pairs.is_empty() {
        pairs = pairs.trim_start();
        let Some((num_str, after_num)) = split_first_ws(pairs) else {
            break;
        };
        let Ok(val) = num_str.parse::<i64>() else {
            break;
        };
        let after_num = after_num.trim_start();
        if let Some(stripped) = after_num.strip_prefix('"')
            && let Some(end_q) = stripped.find('"')
        {
            sig.value_table.insert(val, stripped[..end_q].to_string());
            pairs = &stripped[end_q + 1..];
        } else {
            break;
        }
    }
}

fn parse_sig_valtype_line(rest: &str, msg_map: &HashMap<u32, usize>, messages: &mut [DbcMessage]) {
    let trimmed = rest.trim().trim_end_matches(';');
    let Some((left, right)) = trimmed.split_once(':') else {
        return;
    };
    let parts: Vec<&str> = left.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let Ok(raw_id) = parts[0].parse::<u32>() else {
        return;
    };
    let Some(&m_idx) = msg_map.get(&raw_id) else {
        return;
    };
    let Some(sig) = messages[m_idx]
        .signals
        .iter_mut()
        .find(|s| s.name == parts[1])
    else {
        return;
    };
    match right.trim() {
        "1" => sig.value_type = SignalValueType::Float32,
        "2" => sig.value_type = SignalValueType::Float64,
        _ => {}
    }
}

fn parse_cm_line(rest: &str, msg_map: &HashMap<u32, usize>, messages: &mut [DbcMessage]) {
    let trimmed = rest.trim().trim_end_matches(';');
    let Some(q1) = trimmed.find('"') else {
        return;
    };
    let Some(q2) = trimmed.rfind('"') else {
        return;
    };
    if q2 <= q1 {
        return;
    }
    let text = trimmed[q1 + 1..q2].to_string();
    let header: Vec<&str> = trimmed[..q1].split_whitespace().collect();
    if header.len() >= 2 && header[0] == "BO_" {
        if let Ok(raw_id) = header[1].parse::<u32>()
            && let Some(&m_idx) = msg_map.get(&raw_id)
        {
            messages[m_idx].comment = Some(text);
        }
    } else if header.len() >= 3 && header[0] == "SG_" {
        if let Ok(raw_id) = header[1].parse::<u32>()
            && let Some(&m_idx) = msg_map.get(&raw_id)
            && let Some(sig) = messages[m_idx]
                .signals
                .iter_mut()
                .find(|s| s.name == header[2])
        {
            sig.comment = Some(text);
        }
    }
}

/// Manages multiple DBC databases bound globally or per-channel (CAN0 / CAN1).
#[derive(Debug, Default)]
pub struct DbcManager {
    dbs: Vec<DbcDatabase>,
    // Fast lookup: (id, is_extended) -> Vec<(db_index, msg_index)>
    index: HashMap<(u32, bool), Vec<(usize, usize)>>,
}

impl DbcManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        for (db_i, db) in self.dbs.iter().enumerate() {
            for (msg_i, msg) in db.messages.iter().enumerate() {
                self.index
                    .entry((msg.id, msg.is_extended))
                    .or_default()
                    .push((db_i, msg_i));
            }
        }
    }

    pub fn add_dbc(
        &mut self,
        name: String,
        channel: Option<u8>,
        content: &str,
    ) -> Result<DbcDatabase, String> {
        let db_id = format!("dbc-{}-{}", self.dbs.len() + 1, name);
        let db = parse_dbc(db_id, name, channel, content)?;
        self.dbs.push(db.clone());
        self.rebuild_index();
        Ok(db)
    }

    pub fn remove_dbc(&mut self, db_id: &str) {
        self.dbs.retain(|d| d.db_id != db_id);
        self.rebuild_index();
    }

    pub fn set_channel(&mut self, db_id: &str, channel: Option<u8>) {
        if let Some(db) = self.dbs.iter_mut().find(|d| d.db_id == db_id) {
            db.channel = channel;
        }
    }

    pub fn list(&self) -> Vec<DbcDatabase> {
        self.dbs.clone()
    }

    pub fn find_message(&self, channel: u8, id: u32, is_extended: bool) -> Option<(&DbcDatabase, &DbcMessage)> {
        let entries = self.index.get(&(id, is_extended))?;
        // Prefer exact channel binding over global (None)
        for &(db_i, msg_i) in entries {
            let db = &self.dbs[db_i];
            if db.channel == Some(channel) {
                return Some((db, &db.messages[msg_i]));
            }
        }
        for &(db_i, msg_i) in entries {
            let db = &self.dbs[db_i];
            if db.channel.is_none() {
                return Some((db, &db.messages[msg_i]));
            }
        }
        None
    }

    pub fn decode_frame(
        &self,
        channel: u8,
        id: u32,
        is_extended: bool,
        payload: &[u8],
    ) -> Option<DecodedMessageDto> {
        let (db, msg) = self.find_message(channel, id, is_extended)?;
        Some(DecodedMessageDto {
            db_name: db.name.clone(),
            message_name: msg.name.clone(),
            signals: msg.decode_signals(payload),
        })
    }

    pub fn decode_signal_value(
        &self,
        channel: u8,
        id: u32,
        is_extended: bool,
        signal_name: &str,
        payload: &[u8],
    ) -> Option<f64> {
        let (_, msg) = self.find_message(channel, id, is_extended)?;
        let sig = msg.signals.iter().find(|s| s.name == signal_name)?;
        if let Some(req_mux) = sig.mux_value {
            let sw = msg.signals.iter().find(|s| s.is_mux_switch)?;
            let active = extract_raw_bits(payload, sw.start_bit, sw.length, sw.is_big_endian);
            if active != req_mux {
                return None;
            }
        }
        Some(sig.decode(payload).1)
    }

    pub fn encode_message(
        &self,
        db_id: &str,
        id: u32,
        is_extended: bool,
        values: &HashMap<String, f64>,
    ) -> Result<(DbcMessage, Vec<u8>), String> {
        let db = self
            .dbs
            .iter()
            .find(|d| d.db_id == db_id)
            .ok_or_else(|| format!("DBC not found: {db_id}"))?;
        let msg = db
            .messages
            .iter()
            .find(|m| m.id == id && m.is_extended == is_extended)
            .ok_or_else(|| format!("message 0x{id:X} not found in {}", db.name))?;
        Ok((msg.clone(), msg.encode_signals(values)))
    }
}

/// Built-in CAN-FD demo DBC (Powertrain + BMS) for zero-setup testing & plotting.
pub const BUILTIN_DEMO_DBC: &str = r#"VERSION ""

NS_ :

BS_:

BU_: VCU BMS MCU

BO_ 256 VCU_DriveCmd: 16 VCU
 SG_ MotorSpeedRpm : 0|16@1+ (0.5,0) [0|20000] "rpm" MCU
 SG_ MotorTorqueNm : 16|16@1- (0.1,0) [-500|500] "Nm" MCU
 SG_ DriveMode : 32|4@1+ (1,0) [0|7] "" MCU
 SG_ AliveCounter : 36|4@1+ (1,0) [0|15] "" MCU
 SG_ BusVoltageV : 47|16@0+ (0.1,0) [0|1000] "V" MCU
 SG_ IgbtTempC : 64|8@1- (1,-40) [-40|215] "degC" MCU

BO_ 385 BMS_PackStatus: 16 BMS
 SG_ PackVoltageV : 0|16@1+ (0.05,0) [0|800] "V" VCU
 SG_ PackCurrentA : 16|16@1- (0.1,0) [-1000|1000] "A" VCU
 SG_ SocPct : 32|16@1+ (0.01,0) [0|100] "%" VCU
 SG_ MaxCellTempC : 48|8@1+ (1,-40) [-40|125] "degC" VCU
 SG_ ContactorState : 56|3@1+ (1,0) [0|7] "" VCU

BO_ 2566844672 J1939_EEC1_Demo: 8 MCU
 SG_ EngineSpeedRpm : 24|16@1+ (0.125,0) [0|8031.875] "rpm" VCU

VAL_ 256 DriveMode 0 "Standby" 1 "Drive" 2 "Reverse" 3 "Sport" 4 "Fault" ;
VAL_ 385 ContactorState 0 "Open" 1 "Precharge" 2 "Closed" 3 "WeldedFault" ;
BA_ "VFrameFormat" BO_ 256 14;
BA_ "VFrameFormat" BO_ 385 14;
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_and_motorola_signed_unsigned_roundtrip() {
        let mut mgr = DbcManager::new();
        let db = mgr
            .add_dbc("demo.dbc".into(), Some(0), BUILTIN_DEMO_DBC)
            .unwrap();
        assert_eq!(db.messages.len(), 3);
        assert!(db.messages[0].is_fd);
        assert!(db.messages[2].is_extended);
        assert_eq!(db.messages[2].id, 0x18FE_F100);

        let mut vals = HashMap::new();
        vals.insert("MotorSpeedRpm".into(), 3250.5);
        vals.insert("MotorTorqueNm".into(), -125.4);
        vals.insert("DriveMode".into(), 3.0);
        vals.insert("AliveCounter".into(), 9.0);
        vals.insert("BusVoltageV".into(), 542.3); // Motorola big-endian 16-bit!
        vals.insert("IgbtTempC".into(), 65.0);

        let (_, payload) = mgr.encode_message(&db.db_id, 0x100, false, &vals).unwrap();
        assert_eq!(payload.len(), 16);

        let decoded = mgr.decode_frame(0, 0x100, false, &payload).unwrap();
        let by_name: HashMap<_, _> = decoded
            .signals
            .iter()
            .map(|s| (s.name.as_str(), s))
            .collect();
        assert!((by_name["MotorSpeedRpm"].physical_value - 3250.5).abs() < 0.01);
        assert!((by_name["MotorTorqueNm"].physical_value - (-125.4)).abs() < 0.11);
        assert_eq!(by_name["DriveMode"].enum_label.as_deref(), Some("Sport"));
        assert!((by_name["AliveCounter"].physical_value - 9.0).abs() < 0.01);
        assert!((by_name["BusVoltageV"].physical_value - 542.3).abs() < 0.11);
        assert!((by_name["IgbtTempC"].physical_value - 65.0).abs() < 0.01);
    }

    #[test]
    fn multiplexer_and_canfd_high_bytes_work() {
        let dbc = r#"
BO_ 512 MuxMsg: 64 ECU
 SG_ MuxSel M : 0|8@1+ (1,0) [0|255] "" VCU
 SG_ ValA m1 : 8|16@1+ (1,0) [0|65535] "mV" VCU
 SG_ ValB m2 : 496|16@1+ (0.1,0) [0|6553.5] "kPa" VCU
"#;
        let mut mgr = DbcManager::new();
        let db = mgr.add_dbc("mux.dbc".into(), None, dbc).unwrap();

        let mut vals = HashMap::new();
        vals.insert("MuxSel".into(), 2.0);
        vals.insert("ValB".into(), 1234.5);
        let (_, payload) = mgr.encode_message(&db.db_id, 512, false, &vals).unwrap();
        assert_eq!(payload.len(), 64);

        let decoded = mgr.decode_frame(1, 512, false, &payload).unwrap();
        assert_eq!(decoded.signals.len(), 2); // MuxSel + ValB only (ValA skipped!)
        assert_eq!(decoded.signals[1].name, "ValB");
        assert!((decoded.signals[1].physical_value - 1234.5).abs() < 0.11);
    }
}
