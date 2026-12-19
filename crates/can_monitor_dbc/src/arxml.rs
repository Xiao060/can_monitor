use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{DatabaseFormat, DbcDatabase, DbcMessage, DbcSignal, SignalValueType};

#[derive(Debug, Clone)]
pub struct ParsedArxml {
    pub file_name: String,
    pub clusters: Vec<DbcDatabase>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelClusterOptionDto {
    pub db_id: String,
    pub cluster_name: String,
    pub message_count: usize,
    pub score: f32,
    pub coverage: f32,
    pub precision: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSuggestionDto {
    pub channel: u8,
    pub observed_ids: usize,
    pub best_db_id: Option<String>,
    pub best_cluster_name: Option<String>,
    pub score: f32,
    pub coverage: f32,
    pub precision: f32,
    pub auto_recommended: bool,
    pub assigned_db_id: Option<String>,
    pub candidates: Vec<ChannelClusterOptionDto>,
}

struct SigDef {
    len: u32,
    sys: Option<String>,
    base: Option<String>,
    compu: Option<String>,
    unit: Option<String>,
}

struct PduMap {
    sig: String,
    start: u32,
    intel: bool,
}

struct PduDef {
    maps: Vec<PduMap>,
}

struct FrameMap {
    pdu: String,
    start: u32,
    intel: bool,
}

struct FrameDef {
    length: u8,
    maps: Vec<FrameMap>,
}

#[derive(Clone)]
struct CompuDef {
    factor: f64,
    offset: f64,
    unit: Option<String>,
    table: HashMap<i64, String>,
}

impl Default for CompuDef {
    fn default() -> Self {
        Self {
            factor: 1.0,
            offset: 0.0,
            unit: None,
            table: HashMap::new(),
        }
    }
}

/// Parses an AUTOSAR `.arxml` (SDB) document into per-cluster `DbcDatabase` entries.
pub fn parse_arxml(text: &str, file_name: &str, id_prefix: &str) -> Result<ParsedArxml, String> {
    let mut warnings = Vec::new();
    let mut unresolved_frames = 0usize;
    let mut unresolved_pdus = 0usize;
    let mut unresolved_signals = 0usize;
    let mut missing_compu = 0usize;

    let units = parse_units(text);
    let compus = parse_compu_methods(text);
    let base_signed = parse_base_types(text);
    let system_signals = parse_system_signals(text);
    let signals = parse_isignals(text);
    let pdus = parse_pdus(text);
    let frames = parse_frames(text);

    let mut clusters: Vec<DbcDatabase> = Vec::new();
    for (ci, cluster_block) in blocks(text, "CAN-CLUSTER").into_iter().enumerate() {
        let Some(cluster_name) = element_text(cluster_block, "SHORT-NAME") else {
            continue;
        };
        let mut messages: Vec<DbcMessage> = Vec::new();
        let mut msg_by_key: HashMap<(u32, bool), usize> = HashMap::new();

        for trig in blocks(cluster_block, "CAN-FRAME-TRIGGERING") {
            let Some(raw_id) = element_text(trig, "IDENTIFIER").and_then(parse_u32) else {
                continue;
            };
            let Some(frame_name) = ref_name(trig, "FRAME-REF") else {
                continue;
            };
            let Some(frame) = frames.get(&frame_name) else {
                unresolved_frames += 1;
                continue;
            };

            let addr_mode = element_text(trig, "CAN-ADDRESSING-MODE").unwrap_or("");
            let is_extended = addr_mode.eq_ignore_ascii_case("EXTENDED")
                || (raw_id & 0x8000_0000) != 0
                || (raw_id & 0x1FFF_FFFF) > 0x7FF;
            let id = raw_id & 0x1FFF_FFFF;

            let mut msg = DbcMessage {
                id,
                is_extended,
                is_fd: frame.length > 8,
                name: frame_name.clone(),
                dlc: frame.length.min(64),
                transmitter: cluster_name.to_string(),
                signals: Vec::new(),
                comment: None,
            };
            let mut seen = HashSet::new();

            for fm in &frame.maps {
                let Some(pdu) = pdus.get(&fm.pdu) else {
                    unresolved_pdus += 1;
                    continue;
                };
                let adjust = if fm.intel {
                    fm.start as i64
                } else {
                    fm.start as i64 - 7
                };
                for pm in &pdu.maps {
                    let Some(sig) = signals.get(&pm.sig) else {
                        unresolved_signals += 1;
                        continue;
                    };
                    let start = adjust + pm.start as i64;
                    if start < 0 || sig.len == 0 {
                        continue;
                    }
                    let name = sig.sys.clone().unwrap_or_else(|| pm.sig.clone());
                    if !seen.insert(name.clone()) {
                        continue;
                    }

                    let mut factor = 1.0;
                    let mut offset = 0.0;
                    let mut unit = String::new();
                    let mut table = HashMap::new();
                    if let Some(cm_name) = &sig.compu {
                        match compus.get(cm_name) {
                            Some(c) => {
                                factor = c.factor;
                                offset = c.offset;
                                table = c.table.clone();
                                if let Some(u) = &c.unit {
                                    unit = units.get(u).cloned().unwrap_or_else(|| u.clone());
                                }
                            }
                            None => {
                                if !compus.is_empty() {
                                    missing_compu += 1;
                                }
                            }
                        }
                    }
                    if unit.is_empty()
                        && let Some(u) = &sig.unit
                    {
                        unit = units.get(u).cloned().unwrap_or_else(|| u.clone());
                    }

                    let is_signed = base_signed
                        .get(sig.base.as_deref().unwrap_or(""))
                        .copied()
                        .unwrap_or_else(|| infer_signed(sig.base.as_deref()));
                    let comment = sig
                        .sys
                        .as_ref()
                        .and_then(|n| system_signals.get(n))
                        .filter(|s| !s.is_empty())
                        .cloned();

                    msg.signals.push(DbcSignal {
                        name,
                        start_bit: start as u16,
                        length: sig.len.min(64) as u16,
                        is_big_endian: !pm.intel,
                        is_signed,
                        value_type: SignalValueType::Integer,
                        factor,
                        offset,
                        min: 0.0,
                        max: 0.0,
                        unit,
                        is_mux_switch: false,
                        mux_value: None,
                        value_table: table,
                        comment,
                    });
                }
            }

            msg.signals.sort_by_key(|s| s.start_bit);
            if let Some(&existing_idx) = msg_by_key.get(&(msg.id, msg.is_extended)) {
                messages[existing_idx] = msg;
            } else {
                msg_by_key.insert((msg.id, msg.is_extended), messages.len());
                messages.push(msg);
            }
        }

        if !messages.is_empty() {
            messages.sort_by_key(|m| m.id);
            clusters.push(DbcDatabase {
                db_id: format!("{id_prefix}-c{}-{}", ci + 1, cluster_name),
                name: format!("{file_name} [{cluster_name}]"),
                channel: None,
                source_format: DatabaseFormat::Arxml,
                source_file: Some(file_name.to_string()),
                cluster_name: Some(cluster_name.to_string()),
                active: false,
                messages,
            });
        }
    }

    if clusters.is_empty() {
        return Err("ARXML 中未解析到任何 CAN-CLUSTER / CAN-FRAME-TRIGGERING 报文定义".into());
    }
    if compus.is_empty() {
        warnings.push("文件未包含 COMPU-METHOD，信号将按原始值显示（无缩放/偏移/枚举表）".into());
    }
    if base_signed.is_empty() {
        warnings.push("文件未包含 SW-BASE-TYPE，有符号属性将根据类型名称推断".into());
    }
    if unresolved_frames + unresolved_pdus + unresolved_signals > 0 {
        warnings.push(format!(
            "存在未解析引用：Frame {unresolved_frames}、PDU {unresolved_pdus}、Signal {unresolved_signals}"
        ));
    }
    if missing_compu > 0 {
        warnings.push(format!("{missing_compu} 个信号引用的 COMPU-METHOD 未在此文件中定义"));
    }

    Ok(ParsedArxml {
        file_name: file_name.to_string(),
        clusters,
        warnings,
    })
}

/// Computes F1 score, cluster coverage, and channel precision for observed CAN IDs vs cluster IDs.
pub fn match_metrics(observed_ids: &HashSet<u32>, cluster_ids: &HashSet<u32>) -> (f32, f32, f32) {
    if observed_ids.is_empty() || cluster_ids.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let matched = observed_ids.iter().filter(|id| cluster_ids.contains(id)).count();
    let coverage = matched as f32 / cluster_ids.len() as f32;
    let precision = matched as f32 / observed_ids.len() as f32;
    let score = if coverage + precision > 0.0 {
        2.0 * coverage * precision / (coverage + precision)
    } else {
        0.0
    };
    (score, coverage, precision)
}

/// Suggests the best ARXML cluster for every observed channel based on CAN ID overlap.
/// Channels whose best cluster achieves precision > 90% are flagged `auto_recommended = true`.
pub fn compute_channel_suggestions(
    observed_by_channel: &BTreeMap<u8, HashSet<u32>>,
    arxml_dbs: &[&DbcDatabase],
    current_map: &BTreeMap<u8, String>,
) -> Vec<ChannelSuggestionDto> {
    if arxml_dbs.is_empty() {
        return Vec::new();
    }
    let cluster_id_sets: Vec<HashSet<u32>> = arxml_dbs
        .iter()
        .map(|db| db.messages.iter().map(|m| m.id).collect())
        .collect();

    let mut out = Vec::new();
    for (&ch, ids) in observed_by_channel {
        if ids.is_empty() {
            continue;
        }
        let mut candidates: Vec<ChannelClusterOptionDto> = arxml_dbs
            .iter()
            .zip(&cluster_id_sets)
            .map(|(db, cids)| {
                let (score, coverage, precision) = match_metrics(ids, cids);
                ChannelClusterOptionDto {
                    db_id: db.db_id.clone(),
                    cluster_name: db
                        .cluster_name
                        .clone()
                        .unwrap_or_else(|| db.name.clone()),
                    message_count: db.messages.len(),
                    score,
                    coverage,
                    precision,
                }
            })
            .collect();
        candidates.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.precision.partial_cmp(&a.precision).unwrap_or(std::cmp::Ordering::Equal))
        });

        let best = candidates.first().filter(|c| c.score > 0.0);
        let (best_db_id, best_cluster_name, score, coverage, precision) = match best {
            Some(c) => (
                Some(c.db_id.clone()),
                Some(c.cluster_name.clone()),
                c.score,
                c.coverage,
                c.precision,
            ),
            None => (None, None, 0.0, 0.0, 0.0),
        };
        let auto_recommended = precision > 0.90 && best_db_id.is_some();

        out.push(ChannelSuggestionDto {
            channel: ch,
            observed_ids: ids.len(),
            best_db_id,
            best_cluster_name,
            score,
            coverage,
            precision,
            auto_recommended,
            assigned_db_id: current_map.get(&ch).cloned(),
            candidates,
        });
    }
    out
}

fn parse_units(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for block in blocks(text, "UNIT") {
        let Some(name) = element_text(block, "SHORT-NAME") else {
            continue;
        };
        let display = element_text(block, "DISPLAY-NAME")
            .map(decode_entities)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.to_string());
        out.insert(name.to_string(), display);
    }
    out
}

fn parse_compu_methods(text: &str) -> HashMap<String, CompuDef> {
    let mut out = HashMap::new();
    for block in blocks(text, "COMPU-METHOD") {
        let Some(name) = element_text(block, "SHORT-NAME") else {
            continue;
        };
        let mut def = CompuDef::default();
        if let Some(unit) = ref_name(block, "UNIT-REF") {
            def.unit = Some(unit);
        }
        for scale in blocks(block, "COMPU-SCALE") {
            let lower = element_text(scale, "LOWER-LIMIT").and_then(parse_i128);
            if let Some(label) = element_text(scale, "VT")
                && let Some(key) = lower
                && let Ok(key_i64) = i64::try_from(key)
            {
                def.table.insert(key_i64, decode_entities(label));
            }
            let nums = values_in(scale, "COMPU-NUMERATOR");
            let dens = values_in(scale, "COMPU-DENOMINATOR");
            if nums.len() >= 2 && !dens.is_empty() && dens[0] != 0.0 {
                def.factor = nums[0] / dens[0];
                def.offset = nums[1] / dens[0];
            }
        }
        out.insert(name.to_string(), def);
    }
    out
}

fn parse_base_types(text: &str) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    for block in blocks(text, "SW-BASE-TYPE") {
        let Some(name) = element_text(block, "SHORT-NAME") else {
            continue;
        };
        let enc = element_text(block, "BASE-TYPE-ENCODING").unwrap_or("");
        let signed = enc.eq_ignore_ascii_case("2C") || enc.to_ascii_lowercase().contains("sint");
        out.insert(name.to_string(), signed);
    }
    out
}

fn parse_system_signals(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for block in blocks(text, "SYSTEM-SIGNAL") {
        let Some(name) = element_text(block, "SHORT-NAME") else {
            continue;
        };
        let desc = element_text(block, "DESC")
            .map(|s| decode_entities(&strip_tags(s)))
            .unwrap_or_default();
        out.insert(name.to_string(), desc);
    }
    out
}

fn parse_isignals(text: &str) -> HashMap<String, SigDef> {
    let mut out = HashMap::new();
    for block in blocks(text, "I-SIGNAL") {
        let Some(name) = element_text(block, "SHORT-NAME") else {
            continue;
        };
        let len = element_text(block, "LENGTH")
            .and_then(parse_u32)
            .unwrap_or(0);
        out.insert(
            name.to_string(),
            SigDef {
                len,
                sys: ref_name(block, "SYSTEM-SIGNAL-REF"),
                base: ref_name(block, "BASE-TYPE-REF"),
                compu: ref_name(block, "COMPU-METHOD-REF"),
                unit: ref_name(block, "UNIT-REF"),
            },
        );
    }
    out
}

fn parse_pdus(text: &str) -> HashMap<String, PduDef> {
    let mut out = HashMap::new();
    for tag in ["I-SIGNAL-I-PDU", "NM-PDU"] {
        for block in blocks(text, tag) {
            let Some(name) = element_text(block, "SHORT-NAME") else {
                continue;
            };
            let mut maps = Vec::new();
            for m in blocks(block, "I-SIGNAL-TO-I-PDU-MAPPING") {
                let Some(sig) = ref_name(m, "I-SIGNAL-REF") else {
                    continue;
                };
                let start = element_text(m, "START-POSITION")
                    .and_then(parse_u32)
                    .unwrap_or(0);
                let intel = !matches!(
                    element_text(m, "PACKING-BYTE-ORDER"),
                    Some("MOST-SIGNIFICANT-BYTE-FIRST")
                );
                maps.push(PduMap { sig, start, intel });
            }
            out.insert(name.to_string(), PduDef { maps });
        }
    }
    out
}

fn parse_frames(text: &str) -> HashMap<String, FrameDef> {
    let mut out = HashMap::new();
    for block in blocks(text, "CAN-FRAME") {
        let Some(name) = element_text(block, "SHORT-NAME") else {
            continue;
        };
        let length = element_text(block, "FRAME-LENGTH")
            .and_then(parse_u32)
            .unwrap_or(8)
            .min(64) as u8;
        let mut maps = Vec::new();
        for m in blocks(block, "PDU-TO-FRAME-MAPPING") {
            if !matches!(
                ref_dest(m, "PDU-REF").as_deref(),
                Some("I-SIGNAL-I-PDU" | "NM-PDU")
            ) {
                continue;
            }
            let Some(pdu) = ref_name(m, "PDU-REF") else {
                continue;
            };
            let start = element_text(m, "START-POSITION")
                .and_then(parse_u32)
                .unwrap_or(0);
            let intel = !matches!(
                element_text(m, "PACKING-BYTE-ORDER"),
                Some("MOST-SIGNIFICANT-BYTE-FIRST")
            );
            maps.push(FrameMap { pdu, start, intel });
        }
        out.insert(name.to_string(), FrameDef { length, maps });
    }
    out
}

fn infer_signed(base: Option<&str>) -> bool {
    let Some(name) = base else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.starts_with("sint")
        || lower.starts_with("s_")
        || (lower.starts_with('s') && lower.contains("int") && !lower.starts_with("uint"))
}

fn values_in(block: &str, tag: &str) -> Vec<f64> {
    let Some(inner) = element_text(block, tag) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut rest = inner;
    while let Some(rel) = rest.find("<V>") {
        let start = rel + 3;
        let Some(end) = rest[start..].find("</V>") else {
            break;
        };
        if let Some(v) = parse_f64(&rest[start..start + end]) {
            out.push(v);
        }
        rest = &rest[start + end + 4..];
    }
    out
}

fn blocks<'a>(text: &'a str, tag: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    while let Some(rel) = text[pos..].find(&open) {
        let start = pos + rel;
        let after = &text[start + open.len()..];
        let boundary = after
            .chars()
            .next()
            .map(|c| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(false);
        if !boundary {
            pos = start + open.len();
            continue;
        }
        let Some(open_end) = text[start..].find('>') else {
            break;
        };
        let open_end = start + open_end;
        if text[start..=open_end].ends_with("/>") {
            pos = open_end + 1;
            continue;
        }
        let Some(body_rel) = text[open_end + 1..].find(&close) else {
            break;
        };
        let body_start = open_end + 1;
        let body_end = body_start + body_rel;
        out.push(&text[body_start..body_end]);
        pos = body_end + close.len();
    }
    out
}

fn element_text<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut pos = 0usize;
    while let Some(rel) = block[pos..].find(&open) {
        let start = pos + rel;
        let after = &block[start + open.len()..];
        let boundary = after
            .chars()
            .next()
            .map(|c| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(false);
        if !boundary {
            pos = start + open.len();
            continue;
        }
        let Some(open_end) = block[start..].find('>') else {
            return None;
        };
        let open_end = start + open_end;
        if block[start..=open_end].ends_with("/>") {
            return Some("");
        }
        let Some(end_rel) = block[open_end + 1..].find(&close) else {
            return None;
        };
        let body_start = open_end + 1;
        let body_end = body_start + end_rel;
        return Some(block[body_start..body_end].trim());
    }
    None
}

fn ref_name(block: &str, tag: &str) -> Option<String> {
    let text = element_text(block, tag)?;
    text.rsplit('/').next().map(|s| s.trim().to_string())
}

fn ref_dest(block: &str, tag: &str) -> Option<String> {
    let open = element_open_tag(block, tag)?;
    attr_value(open, "DEST").map(|s| s.to_string())
}

fn element_open_tag<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let start = block.find(&open)?;
    let after = &block[start + open.len()..];
    let boundary = after
        .chars()
        .next()
        .map(|c| c.is_whitespace() || c == '>' || c == '/')
        .unwrap_or(false);
    if !boundary {
        return None;
    }
    let end = block[start..].find('>')? + start;
    Some(&block[start..=end])
}

fn attr_value<'a>(open: &'a str, name: &str) -> Option<&'a str> {
    let bytes = open.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = open[from..].find(name) {
        let i = from + rel;
        let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'<';
        let mut j = i + name.len();
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if prev_ok && bytes.get(j) == Some(&b'=') {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if let Some(&q) = bytes.get(j)
                && (q == b'\'' || q == b'"')
            {
                let start = j + 1;
                if let Some(end) = open[start..].find(q as char) {
                    return Some(&open[start..start + end]);
                }
            }
        }
        from = i + name.len();
        if from >= open.len() {
            break;
        }
    }
    None
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn parse_u32(s: &str) -> Option<u32> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        t.parse().ok()
    }
}

fn parse_f64(s: &str) -> Option<f64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok().map(|v| v as f64)
    } else {
        t.parse().ok()
    }
}

fn parse_i128(s: &str) -> Option<i128> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i128::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<f64>().ok().map(|v| v.round() as i128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARXML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<AUTOSAR xmlns="http://autosar.org/schema/r4.0">
  <AR-PACKAGES>
    <AR-PACKAGE>
      <SHORT-NAME>Communication</SHORT-NAME>
      <ELEMENTS>
        <CAN-CLUSTER>
          <SHORT-NAME>BusA</SHORT-NAME>
          <CAN-FRAME-TRIGGERING>
            <SHORT-NAME>TrA</SHORT-NAME>
            <FRAME-REF DEST="CAN-FRAME">/Communication/Frame/F1</FRAME-REF>
            <CAN-ADDRESSING-MODE>STANDARD</CAN-ADDRESSING-MODE>
            <IDENTIFIER>291</IDENTIFIER>
          </CAN-FRAME-TRIGGERING>
          <CAN-FRAME-TRIGGERING>
            <SHORT-NAME>TrA2</SHORT-NAME>
            <FRAME-REF DEST="CAN-FRAME">/Communication/Frame/F3</FRAME-REF>
            <CAN-ADDRESSING-MODE>STANDARD</CAN-ADDRESSING-MODE>
            <IDENTIFIER>292</IDENTIFIER>
          </CAN-FRAME-TRIGGERING>
        </CAN-CLUSTER>
        <CAN-CLUSTER>
          <SHORT-NAME>BusB</SHORT-NAME>
          <CAN-FRAME-TRIGGERING>
            <SHORT-NAME>TrB</SHORT-NAME>
            <FRAME-REF DEST="CAN-FRAME">/Communication/Frame/F2</FRAME-REF>
            <IDENTIFIER>291</IDENTIFIER>
          </CAN-FRAME-TRIGGERING>
        </CAN-CLUSTER>
        <CAN-FRAME>
          <SHORT-NAME>F1</SHORT-NAME>
          <FRAME-LENGTH>8</FRAME-LENGTH>
          <PDU-TO-FRAME-MAPPING>
            <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER>
            <PDU-REF DEST="I-SIGNAL-I-PDU">/Communication/Pdu/P1</PDU-REF>
            <START-POSITION>0</START-POSITION>
          </PDU-TO-FRAME-MAPPING>
        </CAN-FRAME>
        <CAN-FRAME>
          <SHORT-NAME>F2</SHORT-NAME>
          <FRAME-LENGTH>16</FRAME-LENGTH>
          <PDU-TO-FRAME-MAPPING>
            <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-FIRST</PACKING-BYTE-ORDER>
            <PDU-REF DEST="I-SIGNAL-I-PDU">/Communication/Pdu/P2</PDU-REF>
            <START-POSITION>7</START-POSITION>
          </PDU-TO-FRAME-MAPPING>
        </CAN-FRAME>
        <I-SIGNAL-I-PDU>
          <SHORT-NAME>P1</SHORT-NAME>
          <LENGTH>8</LENGTH>
          <I-SIGNAL-TO-PDU-MAPPINGS>
            <I-SIGNAL-TO-I-PDU-MAPPING>
              <I-SIGNAL-REF DEST="I-SIGNAL">/Communication/ISignal/S1</I-SIGNAL-REF>
              <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER>
              <START-POSITION>0</START-POSITION>
            </I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING>
              <I-SIGNAL-REF DEST="I-SIGNAL">/Communication/ISignal/S2</I-SIGNAL-REF>
              <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-FIRST</PACKING-BYTE-ORDER>
              <START-POSITION>15</START-POSITION>
            </I-SIGNAL-TO-I-PDU-MAPPING>
          </I-SIGNAL-TO-PDU-MAPPINGS>
        </I-SIGNAL-I-PDU>
        <CAN-FRAME>
          <SHORT-NAME>F3</SHORT-NAME>
          <FRAME-LENGTH>8</FRAME-LENGTH>
          <PDU-TO-FRAME-MAPPING>
            <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER>
            <PDU-REF DEST="NM-PDU">/Communication/Pdu/NMP1</PDU-REF>
            <START-POSITION>0</START-POSITION>
          </PDU-TO-FRAME-MAPPING>
        </CAN-FRAME>
        <NM-PDU>
          <SHORT-NAME>NMP1</SHORT-NAME>
          <LENGTH>8</LENGTH>
          <I-SIGNAL-TO-I-PDU-MAPPINGS>
            <I-SIGNAL-TO-I-PDU-MAPPING>
              <I-SIGNAL-REF DEST="I-SIGNAL">/Communication/ISignal/S3</I-SIGNAL-REF>
              <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-FIRST</PACKING-BYTE-ORDER>
              <START-POSITION>55</START-POSITION>
            </I-SIGNAL-TO-I-PDU-MAPPING>
          </I-SIGNAL-TO-I-PDU-MAPPINGS>
        </NM-PDU>
        <I-SIGNAL-I-PDU>
          <SHORT-NAME>P2</SHORT-NAME>
          <LENGTH>8</LENGTH>
          <I-SIGNAL-TO-PDU-MAPPINGS>
            <I-SIGNAL-TO-I-PDU-MAPPING>
              <I-SIGNAL-REF DEST="I-SIGNAL">/Communication/ISignal/S3</I-SIGNAL-REF>
              <PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER>
              <START-POSITION>0</START-POSITION>
            </I-SIGNAL-TO-I-PDU-MAPPING>
          </I-SIGNAL-TO-I-PDU-MAPPINGS>
        </I-SIGNAL-I-PDU>
        <I-SIGNAL>
          <SHORT-NAME>S1</SHORT-NAME>
          <LENGTH>8</LENGTH>
          <BASE-TYPE-REF DEST="SW-BASE-TYPE">/BaseTypes/UInt8</BASE-TYPE-REF>
          <COMPU-METHOD-REF DEST="COMPU-METHOD">/CompuMethods/Linear</COMPU-METHOD-REF>
          <SYSTEM-SIGNAL-REF DEST="SYSTEM-SIGNAL">/Signal/Speed</SYSTEM-SIGNAL-REF>
        </I-SIGNAL>
        <I-SIGNAL>
          <SHORT-NAME>S2</SHORT-NAME>
          <LENGTH>16</LENGTH>
          <BASE-TYPE-REF DEST="SW-BASE-TYPE">/BaseTypes/SInt16</BASE-TYPE-REF>
          <SYSTEM-SIGNAL-REF DEST="SYSTEM-SIGNAL">/Signal/Temp</SYSTEM-SIGNAL-REF>
        </I-SIGNAL>
        <I-SIGNAL>
          <SHORT-NAME>S3</SHORT-NAME>
          <LENGTH>8</LENGTH>
          <SYSTEM-SIGNAL-REF DEST="SYSTEM-SIGNAL">/Signal/Other</SYSTEM-SIGNAL-REF>
        </I-SIGNAL>
        <SYSTEM-SIGNAL>
          <SHORT-NAME>Speed</SHORT-NAME>
          <DESC><L-2 L="FOR-ALL">Vehicle speed</L-2></DESC>
        </SYSTEM-SIGNAL>
        <SYSTEM-SIGNAL><SHORT-NAME>Temp</SHORT-NAME></SYSTEM-SIGNAL>
        <SYSTEM-SIGNAL><SHORT-NAME>Other</SHORT-NAME></SYSTEM-SIGNAL>
        <COMPU-METHOD>
          <SHORT-NAME>Linear</SHORT-NAME>
          <UNIT-REF DEST="UNIT">/Units/kmh</UNIT-REF>
          <COMPU-INTERNAL-TO-PHYS>
            <COMPU-SCALES>
              <COMPU-SCALE>
                <LOWER-LIMIT>0</LOWER-LIMIT>
                <COMPU-RATIONAL-COEFFS>
                  <COMPU-NUMERATOR><V>0.5</V><V>-1</V></COMPU-NUMERATOR>
                  <COMPU-DENOMINATOR><V>1</V></COMPU-DENOMINATOR>
                </COMPU-RATIONAL-COEFFS>
              </COMPU-SCALE>
            </COMPU-SCALES>
          </COMPU-INTERNAL-TO-PHYS>
        </COMPU-METHOD>
        <UNIT><SHORT-NAME>kmh</SHORT-NAME><DISPLAY-NAME>km/h</DISPLAY-NAME></UNIT>
        <SW-BASE-TYPE><SHORT-NAME>UInt8</SHORT-NAME><BASE-TYPE-ENCODING>NONE</BASE-TYPE-ENCODING></SW-BASE-TYPE>
        <SW-BASE-TYPE><SHORT-NAME>SInt16</SHORT-NAME><BASE-TYPE-ENCODING>2C</BASE-TYPE-ENCODING></SW-BASE-TYPE>
      </ELEMENTS>
    </AR-PACKAGE>
  </AR-PACKAGES>
</AUTOSAR>"#;

    #[test]
    fn parses_arxml_clusters_and_auto_suggests_channels() {
        let parsed = parse_arxml(ARXML, "sdb.arxml", "arxml-1").unwrap();
        assert_eq!(parsed.clusters.len(), 2);
        assert_eq!(parsed.clusters[0].cluster_name.as_deref(), Some("BusA"));
        assert_eq!(parsed.clusters[1].cluster_name.as_deref(), Some("BusB"));
        assert!(parsed.clusters[1].messages[0].is_fd);

        let f1 = parsed.clusters[0].messages.iter().find(|m| m.id == 291).unwrap();
        let speed = f1.signals.iter().find(|s| s.name == "Speed").unwrap();
        assert!((speed.factor - 0.5).abs() < 1e-9);
        assert!((speed.offset + 1.0).abs() < 1e-9);
        assert_eq!(speed.unit, "km/h");
        assert_eq!(speed.comment.as_deref(), Some("Vehicle speed"));

        let temp = f1.signals.iter().find(|s| s.name == "Temp").unwrap();
        assert!(temp.is_big_endian && temp.is_signed && temp.start_bit == 15);

        // Channel 0 observed {291, 292} -> BusA should score 1.0 (100% precision & coverage)
        let mut obs = BTreeMap::new();
        obs.insert(0u8, HashSet::from([291u32, 292u32]));
        obs.insert(1u8, HashSet::from([291u32]));
        let refs: Vec<&DbcDatabase> = parsed.clusters.iter().collect();
        let sugg = compute_channel_suggestions(&obs, &refs, &BTreeMap::new());
        assert_eq!(sugg.len(), 2);
        assert_eq!(sugg[0].best_cluster_name.as_deref(), Some("BusA"));
        assert!(sugg[0].auto_recommended);
        assert_eq!(sugg[1].best_cluster_name.as_deref(), Some("BusB"));
        assert!(sugg[1].auto_recommended);
    }
}
