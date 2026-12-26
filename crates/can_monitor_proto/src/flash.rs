//! ECU Firmware parsers (Intel HEX, Motorola S-Record, Volvo/Ford/Geely VBF, Raw BIN),
//! automotive checksum utilities (CRC-32 IEEE, CRC-16/CCITT-FALSE), and ISO 14229 UDS
//! Bootloader Flasher configuration, DTOs, and protocol helpers.

use serde::{Deserialize, Serialize};

use crate::uds::SecurityAlgo;

// ── Checksum utilities ──────────────────────────────────────────────────────────────────────

/// Standard IEEE 802.3 / ISO 3309 CRC-32 (`0xEDB88320`, init `0xFFFFFFFF`, xorout `0xFFFFFFFF`).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// CRC-16/CCITT-FALSE (`poly = 0x1021`, `init = 0xFFFF`, no reflection, `xorout = 0x0000`).
/// Used by Volvo / Ford / Geely VBF binary block trailers and many ECU bootloaders.
pub fn crc16_ccitt_false(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// 32-bit wrapping byte sum checksum (used by legacy bootloaders).
pub fn sum32_bytes(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    for &b in data {
        sum = sum.wrapping_add(b as u32);
    }
    sum
}

// ── Firmware Image & Segment Models ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FirmwareFormat {
    IntelHex,
    SRecord,
    Vbf,
    Bin,
}

impl FirmwareFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::IntelHex => "Intel HEX",
            Self::SRecord => "Motorola S-Record",
            Self::Vbf => "VBF",
            Self::Bin => "Raw BIN",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "hex" | "ihex" | "ihx" => Some(Self::IntelHex),
            "s19" | "s28" | "s37" | "srec" | "sre" | "mot" => Some(Self::SRecord),
            "vbf" => Some(Self::Vbf),
            "bin" => Some(Self::Bin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FirmwareSegment {
    pub address: u32,
    pub data: Vec<u8>,
    pub crc32: u32,
    pub crc16: u16,
    pub sum32: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EraseRangeDto {
    pub address: u32,
    pub length: u32,
}

#[derive(Debug, Clone)]
pub struct FirmwareImage {
    pub file_name: String,
    pub file_path: Option<String>,
    pub format: FirmwareFormat,
    pub segments: Vec<FirmwareSegment>,
    pub entry_point: Option<u32>,
    pub data_format_id: u8,
    pub sw_part_number: Option<String>,
    pub sw_version: Option<String>,
    pub ecu_address: Option<u32>,
    pub vbf_erase_ranges: Vec<EraseRangeDto>,
    pub total_bytes: usize,
    pub total_crc32: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareSegmentDto {
    pub index: usize,
    pub address: u32,
    pub address_hex: String,
    pub length: usize,
    pub crc32_hex: String,
    pub crc16_hex: String,
    pub sum32_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareImageSummaryDto {
    pub image_id: String,
    pub file_name: String,
    pub file_path: Option<String>,
    pub format: FirmwareFormat,
    pub format_label: String,
    pub total_bytes: usize,
    pub total_crc32_hex: String,
    pub entry_point_hex: Option<String>,
    pub data_format_id: u8,
    pub sw_part_number: Option<String>,
    pub sw_version: Option<String>,
    pub ecu_address_hex: Option<String>,
    pub vbf_erase_ranges: Vec<EraseRangeDto>,
    pub segments: Vec<FirmwareSegmentDto>,
}

impl FirmwareImage {
    pub fn to_summary(&self, image_id: String) -> FirmwareImageSummaryDto {
        FirmwareImageSummaryDto {
            image_id,
            file_name: self.file_name.clone(),
            file_path: self.file_path.clone(),
            format: self.format,
            format_label: self.format.label().into(),
            total_bytes: self.total_bytes,
            total_crc32_hex: format!("{:08X}", self.total_crc32),
            entry_point_hex: self.entry_point.map(|a| format!("0x{a:08X}")),
            data_format_id: self.data_format_id,
            sw_part_number: self.sw_part_number.clone(),
            sw_version: self.sw_version.clone(),
            ecu_address_hex: self.ecu_address.map(|a| format!("0x{a:X}")),
            vbf_erase_ranges: self.vbf_erase_ranges.clone(),
            segments: self
                .segments
                .iter()
                .enumerate()
                .map(|(index, s)| FirmwareSegmentDto {
                    index,
                    address: s.address,
                    address_hex: format!("0x{:08X}", s.address),
                    length: s.data.len(),
                    crc32_hex: format!("{:08X}", s.crc32),
                    crc16_hex: format!("{:04X}", s.crc16),
                    sum32_hex: format!("{:08X}", s.sum32),
                })
                .collect(),
        }
    }
}

fn finalize_segments(mut chunks: Vec<(u32, Vec<u8>)>) -> Result<Vec<FirmwareSegment>, String> {
    chunks.retain(|(_, d)| !d.is_empty());
    if chunks.is_empty() {
        return Err("固件文件中未解析到任何有效数据段".into());
    }
    chunks.sort_by_key(|(addr, _)| *addr);

    let mut merged: Vec<(u32, Vec<u8>)> = Vec::new();
    for (addr, data) in chunks {
        if let Some((cur_addr, cur_data)) = merged.last_mut() {
            let cur_end = (*cur_addr as u64) + (cur_data.len() as u64);
            let next_start = addr as u64;
            if next_start == cur_end {
                cur_data.extend_from_slice(&data);
                continue;
            } else if next_start < cur_end {
                // Overlapping record: overwrite overlapped portion and append remainder.
                let rel = (next_start - (*cur_addr as u64)) as usize;
                let end_rel = rel + data.len();
                if end_rel > cur_data.len() {
                    cur_data.resize(end_rel, 0xFF);
                }
                cur_data[rel..end_rel].copy_from_slice(&data);
                continue;
            }
        }
        merged.push((addr, data));
    }

    Ok(merged
        .into_iter()
        .map(|(address, data)| {
            let crc32 = crc32_ieee(&data);
            let crc16 = crc16_ccitt_false(&data);
            let sum32 = sum32_bytes(&data);
            FirmwareSegment {
                address,
                data,
                crc32,
                crc16,
                sum32,
            }
        })
        .collect())
}

fn compute_total_crc32(segments: &[FirmwareSegment]) -> (usize, u32) {
    let mut crc: u32 = 0xFFFF_FFFF;
    let mut total = 0usize;
    for seg in segments {
        total += seg.data.len();
        for &b in &seg.data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
    }
    (total, !crc)
}

fn decode_hex_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err("十六进制行字符长度为奇数".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| format!("非法十六进制字符 '{}'", pair[0] as char))?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| format!("非法十六进制字符 '{}'", pair[1] as char))?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

// ── 1. Intel HEX Parser ─────────────────────────────────────────────────────────────────────

pub fn parse_intel_hex(
    text: &str,
    file_name: String,
    file_path: Option<String>,
) -> Result<FirmwareImage, String> {
    let mut base_addr: u32 = 0;
    let mut entry_point: Option<u32> = None;
    let mut chunks: Vec<(u32, Vec<u8>)> = Vec::new();

    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        let Some(hex_part) = line.strip_prefix(':') else {
            return Err(format!("Intel HEX 第 {} 行缺少起始冒号 ':'", line_no + 1));
        };
        let bytes = decode_hex_bytes(hex_part)
            .map_err(|e| format!("Intel HEX 第 {} 行解析失败: {e}", line_no + 1))?;
        if bytes.len() < 5 {
            return Err(format!("Intel HEX 第 {} 行长度不足", line_no + 1));
        }
        let byte_count = bytes[0] as usize;
        if bytes.len() != 5 + byte_count {
            return Err(format!(
                "Intel HEX 第 {} 行长度不匹配（声明 {byte_count}B，实际 {}B）",
                line_no + 1,
                bytes.len().saturating_sub(5)
            ));
        }
        let sum: u8 = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        if sum != 0 {
            return Err(format!("Intel HEX 第 {} 行校验和错误", line_no + 1));
        }
        let offset = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
        let rec_type = bytes[3];
        let payload = &bytes[4..4 + byte_count];

        match rec_type {
            0x00 => {
                chunks.push((base_addr.wrapping_add(offset), payload.to_vec()));
            }
            0x01 => break,
            0x02 => {
                if payload.len() != 2 {
                    return Err(format!("Intel HEX 第 {} 行类型 02 长度异常", line_no + 1));
                }
                base_addr = (u16::from_be_bytes([payload[0], payload[1]]) as u32) << 4;
            }
            0x03 => {
                if payload.len() == 4 {
                    let cs = u16::from_be_bytes([payload[0], payload[1]]) as u32;
                    let ip = u16::from_be_bytes([payload[2], payload[3]]) as u32;
                    entry_point = Some((cs << 4).wrapping_add(ip));
                }
            }
            0x04 => {
                if payload.len() != 2 {
                    return Err(format!("Intel HEX 第 {} 行类型 04 长度异常", line_no + 1));
                }
                base_addr = (u16::from_be_bytes([payload[0], payload[1]]) as u32) << 16;
            }
            0x05 => {
                if payload.len() == 4 {
                    entry_point = Some(u32::from_be_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]));
                }
            }
            other => {
                return Err(format!(
                    "Intel HEX 第 {} 行不支持的记录类型 0x{other:02X}",
                    line_no + 1
                ));
            }
        }
    }

    let segments = finalize_segments(chunks)?;
    let (total_bytes, total_crc32) = compute_total_crc32(&segments);
    Ok(FirmwareImage {
        file_name,
        file_path,
        format: FirmwareFormat::IntelHex,
        segments,
        entry_point,
        data_format_id: 0x00,
        sw_part_number: None,
        sw_version: None,
        ecu_address: None,
        vbf_erase_ranges: Vec::new(),
        total_bytes,
        total_crc32,
    })
}

// ── 2. Motorola S-Record Parser ─────────────────────────────────────────────────────────────

pub fn parse_srec(
    text: &str,
    file_name: String,
    file_path: Option<String>,
) -> Result<FirmwareImage, String> {
    let mut entry_point: Option<u32> = None;
    let mut header_info: Option<String> = None;
    let mut chunks: Vec<(u32, Vec<u8>)> = Vec::new();

    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        let Some(rest) = line.strip_prefix('S').or_else(|| line.strip_prefix('s')) else {
            return Err(format!("S-Record 第 {} 行缺少起始字符 'S'", line_no + 1));
        };
        if rest.len() < 8 {
            return Err(format!("S-Record 第 {} 行长度不足", line_no + 1));
        }
        let rec_char = rest.as_bytes()[0] as char;
        let bytes = decode_hex_bytes(&rest[1..])
            .map_err(|e| format!("S-Record 第 {} 行解析失败: {e}", line_no + 1))?;
        let count = bytes[0] as usize;
        if bytes.len() != 1 + count || count < 3 {
            return Err(format!("S-Record 第 {} 行字节计数不匹配", line_no + 1));
        }
        let sum: u8 = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        if sum != 0xFF {
            return Err(format!("S-Record 第 {} 行校验和错误", line_no + 1));
        }
        let body = &bytes[1..bytes.len() - 1]; // addr + data (excluding count & checksum)

        match rec_char {
            '0' => {
                if body.len() > 2 {
                    let s = String::from_utf8_lossy(&body[2..])
                        .trim_matches('\0')
                        .trim()
                        .to_string();
                    if !s.is_empty() {
                        header_info = Some(s);
                    }
                }
            }
            '1' => {
                if body.len() < 2 {
                    return Err(format!("S1 第 {} 行地址不足", line_no + 1));
                }
                let addr = u16::from_be_bytes([body[0], body[1]]) as u32;
                chunks.push((addr, body[2..].to_vec()));
            }
            '2' => {
                if body.len() < 3 {
                    return Err(format!("S2 第 {} 行地址不足", line_no + 1));
                }
                let addr = ((body[0] as u32) << 16) | ((body[1] as u32) << 8) | (body[2] as u32);
                chunks.push((addr, body[3..].to_vec()));
            }
            '3' => {
                if body.len() < 4 {
                    return Err(format!("S3 第 {} 行地址不足", line_no + 1));
                }
                let addr = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                chunks.push((addr, body[4..].to_vec()));
            }
            '5' | '6' => {}
            '7' if body.len() >= 4 => {
                entry_point = Some(u32::from_be_bytes([body[0], body[1], body[2], body[3]]));
            }
            '8' if body.len() >= 3 => {
                entry_point =
                    Some(((body[0] as u32) << 16) | ((body[1] as u32) << 8) | (body[2] as u32));
            }
            '9' if body.len() >= 2 => {
                entry_point = Some(u16::from_be_bytes([body[0], body[1]]) as u32);
            }
            other => {
                return Err(format!(
                    "S-Record 第 {} 行不支持的记录类型 S{other}",
                    line_no + 1
                ));
            }
        }
    }

    let segments = finalize_segments(chunks)?;
    let (total_bytes, total_crc32) = compute_total_crc32(&segments);
    Ok(FirmwareImage {
        file_name,
        file_path,
        format: FirmwareFormat::SRecord,
        segments,
        entry_point,
        data_format_id: 0x00,
        sw_part_number: header_info,
        sw_version: None,
        ecu_address: None,
        vbf_erase_ranges: Vec::new(),
        total_bytes,
        total_crc32,
    })
}

// ── 3. Volvo / Ford / Geely VBF Parser ──────────────────────────────────────────────────────

fn strip_c_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if in_str {
            let c = bytes[i] as char;
            out.push(c);
            if c == '"' && (i == 0 || bytes[i - 1] != b'\\') {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn parse_u32_literal(raw: &str) -> Option<u32> {
    let t = raw.trim().trim_end_matches(';').trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u32>().ok()
    }
}

fn extract_vbf_field<'a>(header_clean: &'a str, key: &str) -> Option<&'a str> {
    for stmt in header_clean.split(';') {
        if let Some((lhs, rhs)) = stmt.split_once('=')
            && lhs.trim() == key
        {
            return Some(rhs.trim());
        }
    }
    None
}

fn parse_vbf_erase_ranges(header_clean: &str) -> Vec<EraseRangeDto> {
    let mut out = Vec::new();
    let Some(raw) = extract_vbf_field(header_clean, "erase") else {
        return out;
    };
    let mut cur = raw;
    while let Some(open) = cur.find('{') {
        let rest = &cur[open + 1..];
        // Skip outer brace if nested `{ { addr, len }, ... }`
        if rest.trim_start().starts_with('{') {
            cur = rest;
            continue;
        }
        let Some(close) = rest.find('}') else {
            break;
        };
        let pair = &rest[..close];
        if let Some((a_s, l_s)) = pair.split_once(',')
            && let (Some(address), Some(length)) = (parse_u32_literal(a_s), parse_u32_literal(l_s))
        {
            out.push(EraseRangeDto { address, length });
        }
        cur = &rest[close + 1..];
    }
    out
}

/// Parses Volvo/Ford/Geely VBF (v2.x / v3.x) ASCII header + binary blocks with CRC-16 check.
pub fn parse_vbf(
    raw: &[u8],
    file_name: String,
    file_path: Option<String>,
) -> Result<FirmwareImage, String> {
    // Locate the matching closing `}` of `header { ... }` while ignoring comments & quotes.
    let header_kw = raw
        .windows(6)
        .position(|w| w == b"header")
        .ok_or_else(|| "VBF 文件缺少 header { ... } 头部".to_string())?;
    let mut i = header_kw + 6;
    while i < raw.len() && raw[i] != b'{' {
        i += 1;
    }
    if i >= raw.len() {
        return Err("VBF 头部缺少 '{'".into());
    }
    let header_open = i;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut header_end: Option<usize> = None;
    while i < raw.len() {
        let b = raw[i];
        if in_str {
            if b == b'"' && (i == 0 || raw[i - 1] != b'\\') {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            i += 1;
        } else if i + 1 < raw.len() && b == b'/' && raw[i + 1] == b'/' {
            i += 2;
            while i < raw.len() && raw[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < raw.len() && b == b'/' && raw[i + 1] == b'*' {
            i += 2;
            while i + 1 < raw.len() && !(raw[i] == b'*' && raw[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(raw.len());
        } else if b == b'{' {
            depth += 1;
            i += 1;
        } else if b == b'}' {
            depth -= 1;
            i += 1;
            if depth == 0 {
                header_end = Some(i);
                break;
            }
        } else {
            i += 1;
        }
    }

    let bin_start = header_end.ok_or_else(|| "VBF 头部花括号未闭合".to_string())?;
    let header_body = String::from_utf8_lossy(&raw[header_open + 1..bin_start - 1]);
    let header_clean = strip_c_comments(&header_body);

    let sw_part_number = extract_vbf_field(&header_clean, "sw_part_number")
        .map(|s| s.trim_matches('"').to_string())
        .filter(|s| !s.is_empty());
    let sw_version = extract_vbf_field(&header_clean, "sw_version")
        .map(|s| s.trim_matches('"').to_string())
        .filter(|s| !s.is_empty());
    let data_format_id = extract_vbf_field(&header_clean, "data_format_identifier")
        .and_then(parse_u32_literal)
        .unwrap_or(0) as u8;
    let ecu_address = extract_vbf_field(&header_clean, "ecu_address").and_then(parse_u32_literal);
    let entry_point = extract_vbf_field(&header_clean, "call").and_then(parse_u32_literal);
    let vbf_erase_ranges = parse_vbf_erase_ranges(&header_clean);

    // Binary block stream immediately follows header's closing `}`.
    let mut pos = bin_start;
    let mut segments: Vec<FirmwareSegment> = Vec::new();
    while pos + 10 <= raw.len() {
        let addr = u32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
        let len = u32::from_be_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]])
            as usize;
        pos += 8;
        if pos + len + 2 > raw.len() {
            return Err(format!(
                "VBF 数据块 #{} 截断（地址 0x{addr:08X}，声明长度 {len}B 超出文件尾部）",
                segments.len() + 1
            ));
        }
        let data = raw[pos..pos + len].to_vec();
        pos += len;
        let expected_crc16 = u16::from_be_bytes([raw[pos], raw[pos + 1]]);
        pos += 2;
        let actual_crc16 = crc16_ccitt_false(&data);
        if actual_crc16 != expected_crc16 {
            return Err(format!(
                "VBF 数据块 #{} CRC-16 校验失败（地址 0x{addr:08X}，期望 0x{expected_crc16:04X}，实测 0x{actual_crc16:04X}）",
                segments.len() + 1
            ));
        }
        let crc32 = crc32_ieee(&data);
        let sum32 = sum32_bytes(&data);
        segments.push(FirmwareSegment {
            address: addr,
            data,
            crc32,
            crc16: actual_crc16,
            sum32,
        });
    }

    if segments.is_empty() {
        return Err("VBF 文件中未包含任何二进制数据块".into());
    }
    let (total_bytes, total_crc32) = compute_total_crc32(&segments);
    Ok(FirmwareImage {
        file_name,
        file_path,
        format: FirmwareFormat::Vbf,
        segments,
        entry_point,
        data_format_id,
        sw_part_number,
        sw_version,
        ecu_address,
        vbf_erase_ranges,
        total_bytes,
        total_crc32,
    })
}

// ── 4. Raw Binary Parser & Unified Dispatcher ───────────────────────────────────────────────

pub fn parse_raw_bin(
    raw: &[u8],
    base_address: u32,
    file_name: String,
    file_path: Option<String>,
) -> Result<FirmwareImage, String> {
    if raw.is_empty() {
        return Err("BIN 固件文件为空".into());
    }
    let crc32 = crc32_ieee(raw);
    let crc16 = crc16_ccitt_false(raw);
    let sum32 = sum32_bytes(raw);
    let segments = vec![FirmwareSegment {
        address: base_address,
        data: raw.to_vec(),
        crc32,
        crc16,
        sum32,
    }];
    Ok(FirmwareImage {
        file_name,
        file_path,
        format: FirmwareFormat::Bin,
        segments,
        entry_point: Some(base_address),
        data_format_id: 0x00,
        sw_part_number: None,
        sw_version: None,
        ecu_address: None,
        vbf_erase_ranges: Vec::new(),
        total_bytes: raw.len(),
        total_crc32: crc32,
    })
}

/// Auto-detects format from file extension or magic prefix and parses the ECU firmware image.
pub fn parse_firmware_bytes(
    raw: &[u8],
    file_name: String,
    file_path: Option<String>,
    bin_base_address: u32,
) -> Result<FirmwareImage, String> {
    let ext = file_name.rsplit('.').next().unwrap_or("");
    let detected = FirmwareFormat::from_extension(ext).unwrap_or_else(|| {
        let head = String::from_utf8_lossy(&raw[..raw.len().min(512)]);
        let trimmed = head.trim_start().trim_start_matches('\u{feff}');
        if trimmed.contains("vbf_version") || trimmed.starts_with("vbf_version") {
            FirmwareFormat::Vbf
        } else if trimmed.starts_with(':') {
            FirmwareFormat::IntelHex
        } else if trimmed.starts_with("S0")
            || trimmed.starts_with("S1")
            || trimmed.starts_with("S2")
            || trimmed.starts_with("S3")
        {
            FirmwareFormat::SRecord
        } else {
            FirmwareFormat::Bin
        }
    });

    match detected {
        FirmwareFormat::IntelHex => {
            let text = std::str::from_utf8(raw)
                .map_err(|_| "Intel HEX 文件包含非法 UTF-8 字节".to_string())?;
            parse_intel_hex(text, file_name, file_path)
        }
        FirmwareFormat::SRecord => {
            let text = std::str::from_utf8(raw)
                .map_err(|_| "S-Record 文件包含非法 UTF-8 字节".to_string())?;
            parse_srec(text, file_name, file_path)
        }
        FirmwareFormat::Vbf => parse_vbf(raw, file_name, file_path),
        FirmwareFormat::Bin => parse_raw_bin(raw, bin_base_address, file_name, file_path),
    }
}

/// Builds a realistic 2-segment (8 KB + 4 KB = 12 KB) Intel HEX demo firmware for 1-click testing
/// against the built-in Virtual ECU.
pub fn build_demo_firmware_hex() -> String {
    let mut out = String::with_capacity(40 * 1024);
    let emit_rec = |out: &mut String, addr16: u16, rtype: u8, data: &[u8]| {
        let mut bytes = Vec::with_capacity(4 + data.len());
        bytes.push(data.len() as u8);
        bytes.push((addr16 >> 8) as u8);
        bytes.push((addr16 & 0xFF) as u8);
        bytes.push(rtype);
        bytes.extend_from_slice(data);
        let csum = (!bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b))).wrapping_add(1);
        out.push(':');
        for b in &bytes {
            out.push_str(&format!("{b:02X}"));
        }
        out.push_str(&format!("{csum:02X}\n"));
    };

    // Segment 1: 0x08008000, 8192 bytes (Application Code)
    emit_rec(&mut out, 0x0000, 0x04, &[0x08, 0x00]);
    for off in (0..8192usize).step_by(16) {
        let mut row = [0u8; 16];
        for (k, slot) in row.iter_mut().enumerate() {
            *slot = (((off + k) * 37 + 0xA5) & 0xFF) as u8;
        }
        emit_rec(&mut out, (0x8000 + off) as u16, 0x00, &row);
    }

    // Segment 2: 0x08010000, 4096 bytes (Calibration Table)
    emit_rec(&mut out, 0x0000, 0x04, &[0x08, 0x01]);
    for off in (0..4096usize).step_by(16) {
        let mut row = [0u8; 16];
        for (k, slot) in row.iter_mut().enumerate() {
            *slot = (((off + k) * 13 + 0x5A) & 0xFF) as u8;
        }
        emit_rec(&mut out, off as u16, 0x00, &row);
    }

    // Start Linear Address: 0x08008000
    emit_rec(&mut out, 0x0000, 0x05, &[0x08, 0x00, 0x80, 0x00]);
    emit_rec(&mut out, 0x0000, 0x01, &[]);
    out
}

// ── ISO 14229 Flash Protocol Helpers ────────────────────────────────────────────────────────

/// Encodes `[ALFID, addr_be(addr_len), size_be(size_len)]` for `0x34` RequestDownload or `0x31` Erase.
pub fn encode_alfid_addr_len(alfid: u8, addr: u32, size: u32) -> Result<Vec<u8>, String> {
    let addr_len = (alfid & 0x0F) as usize;
    let size_len = ((alfid >> 4) & 0x0F) as usize;
    if !(1..=4).contains(&addr_len) || !(1..=4).contains(&size_len) {
        return Err(format!(
            "非法的 ALFID 0x{alfid:02X}（地址字节数与长度字节数均需为 1..4）"
        ));
    }
    let mut out = Vec::with_capacity(1 + addr_len + size_len);
    out.push(alfid);
    let addr_be = addr.to_be_bytes();
    let size_be = size.to_be_bytes();
    out.extend_from_slice(&addr_be[4 - addr_len..]);
    out.extend_from_slice(&size_be[4 - size_len..]);
    Ok(out)
}

/// Parses a positive `0x74` RequestDownload response and returns `maxNumberOfBlockLength`.
pub fn parse_request_download_resp(resp: &[u8]) -> Result<usize, String> {
    if resp.len() < 3 || resp[0] != 0x74 {
        return Err(format!("非法的 0x34 正响应格式（长度 {}）", resp.len()));
    }
    let lfi = resp[1];
    let num_bytes = ((lfi >> 4) & 0x0F) as usize;
    if !(1..=4).contains(&num_bytes) || resp.len() < 2 + num_bytes {
        return Err(format!(
            "0x74 响应 lengthFormatIdentifier=0x{lfi:02X} 字段长度不足"
        ));
    }
    let mut max_block = 0usize;
    for &b in &resp[2..2 + num_bytes] {
        max_block = (max_block << 8) | (b as usize);
    }
    if max_block < 4 {
        return Err(format!(
            "ECU 返回的 maxNumberOfBlockLength ({max_block}) 过小，无法传输数据"
        ));
    }
    Ok(max_block)
}

// ── Flasher Configuration & Live Progress DTOs ──────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SeedKeyProviderConfig {
    /// Built-in 4 standard demo/simple bit-mask algorithms.
    Builtin { algo: SecurityAlgo, mask: u32 },
    /// Standard Vector / TSMaster `GenerateKeyEx` / `GenerateKeyExOpt` `.dll` / `.so` library.
    NativeLib {
        lib_path: String,
        #[serde(default)]
        variant: String,
        #[serde(default)]
        options: String,
    },
    /// Cross-platform external script/command (receives `<level_hex> <seed_hex>` args & env vars,
    /// outputs hex key bytes on stdout).
    ExternalCommand { command: String },
}

impl Default for SeedKeyProviderConfig {
    fn default() -> Self {
        Self::Builtin {
            algo: SecurityAlgo::XorMask,
            mask: 0xA55A_C33C,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EraseMode {
    /// Send `31 01 <rid> [ALFID] <addr> <len>` before each application segment.
    PerSegment,
    /// Send `31 01 <rid>` once using VBF `erase` ranges (or per-segment fallback).
    VbfRanges,
    /// Send `31 01 <rid> <custom_hex>` once before downloading segments.
    OnceCustom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChecksumPayloadMode {
    /// Append segment CRC-32 (4B Big-Endian).
    Crc32Be,
    /// Append segment CRC-32 (4B Little-Endian).
    Crc32Le,
    /// Append segment CRC-16/CCITT-FALSE (2B Big-Endian).
    Crc16Be,
    /// Append custom hex payload.
    CustomHex,
    /// No extra payload after `31 01 <rid>`.
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsFlashConfig {
    pub channel: u8,
    pub tx_id: u32,
    pub func_tx_id: u32,
    pub rx_id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub tx_dl: u8,
    pub pad_enabled: bool,
    pub pad_byte: u8,
    pub block_size: u8,
    pub st_min: u8,
    pub p2_ms: u32,
    pub p2_star_ms: u32,
    pub n_cr_ms: u32,

    // Target images stored in ProtoHub
    pub driver_image_id: Option<String>,
    pub app_image_id: String,
    /// Optional subset of segment indices to flash (empty = flash all segments).
    #[serde(default)]
    pub selected_segments: Vec<usize>,

    // Phase 1: Pre-Programming
    pub enter_extended_session: bool,
    pub check_preconditions: bool,
    pub precondition_rid: u16,
    pub disable_dtc: bool,
    pub disable_dtc_functional: bool,
    pub disable_comm: bool,
    pub disable_comm_functional: bool,
    pub disable_comm_type: u8,
    pub keep_tester_present: bool,
    pub tester_present_interval_ms: u32,

    // Phase 2: Programming Session & Security
    pub enter_programming_session: bool,
    pub programming_delay_ms: u32,
    pub security_unlock: bool,
    /// Odd RequestSeed sub-function (e.g. `0x01`, `0x11`, `0x03`).
    pub security_level: u8,
    pub seed_key: SeedKeyProviderConfig,
    pub write_fingerprint: bool,
    pub fingerprint_did: u16,
    pub fingerprint_data: Vec<u8>,

    // Phase 3: Download (34 / 36 / 37) & Erase / Verify
    pub data_format_id: u8,
    pub addr_len_format_id: u8,
    /// Optional manual cap on TransferData payload bytes per block (`0` = obey ECU `0x74`).
    pub max_block_payload_override: usize,
    /// Per ISO 14229, ECU `0x74 maxNumberOfBlockLength` includes the 2-byte `36 <BSC>` header.
    /// Set false for legacy bootloaders that report raw data length.
    pub max_block_includes_header: bool,
    pub erase_enabled: bool,
    pub erase_rid: u16,
    pub erase_mode: EraseMode,
    pub erase_include_alfid: bool,
    pub erase_custom_payload: Vec<u8>,
    pub verify_checksum_enabled: bool,
    pub verify_checksum_rid: u16,
    pub verify_checksum_mode: ChecksumPayloadMode,
    pub verify_checksum_custom_payload: Vec<u8>,
    pub check_dependencies_enabled: bool,
    pub check_dependencies_rid: u16,

    // Phase 4: Post-Programming
    pub ecu_reset_enabled: bool,
    pub ecu_reset_sub: u8,
    pub ecu_reset_delay_ms: u32,
    pub restore_comm_and_dtc: bool,
    pub clear_dtc_after_flash: bool,
}

impl Default for UdsFlashConfig {
    fn default() -> Self {
        Self {
            channel: 0,
            tx_id: 0x7E0,
            func_tx_id: 0x7DF,
            rx_id: 0x7E8,
            is_extended: false,
            is_fd: false,
            is_brs: false,
            tx_dl: 8,
            pad_enabled: true,
            pad_byte: 0x55,
            block_size: 0,
            st_min: 0,
            p2_ms: 1000,
            p2_star_ms: 5000,
            n_cr_ms: 1000,

            driver_image_id: None,
            app_image_id: String::new(),
            selected_segments: Vec::new(),

            enter_extended_session: true,
            check_preconditions: false,
            precondition_rid: 0x0203,
            disable_dtc: true,
            disable_dtc_functional: false,
            disable_comm: true,
            disable_comm_functional: false,
            disable_comm_type: 0x01,
            keep_tester_present: true,
            tester_present_interval_ms: 2000,

            enter_programming_session: true,
            programming_delay_ms: 50,
            security_unlock: true,
            security_level: 0x01,
            seed_key: SeedKeyProviderConfig::default(),
            write_fingerprint: true,
            fingerprint_did: 0xF184,
            fingerprint_data: b"20261224CANMON".to_vec(),

            data_format_id: 0x00,
            addr_len_format_id: 0x44,
            max_block_payload_override: 0,
            max_block_includes_header: true,
            erase_enabled: true,
            erase_rid: 0xFF00,
            erase_mode: EraseMode::PerSegment,
            erase_include_alfid: true,
            erase_custom_payload: Vec::new(),
            verify_checksum_enabled: true,
            verify_checksum_rid: 0x0202,
            verify_checksum_mode: ChecksumPayloadMode::Crc32Be,
            verify_checksum_custom_payload: Vec::new(),
            check_dependencies_enabled: true,
            check_dependencies_rid: 0xFF01,

            ecu_reset_enabled: true,
            ecu_reset_sub: 0x01,
            ecu_reset_delay_ms: 200,
            restore_comm_and_dtc: false,
            clear_dtc_after_flash: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FlashRunState {
    Idle,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlashStepLogDto {
    pub index: usize,
    pub timestamp_ms: u64,
    pub phase: String,
    pub name: String,
    pub req_preview: String,
    pub resp_preview: String,
    pub ok: bool,
    pub elapsed_ms: f64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsFlashStatusDto {
    pub state: FlashRunState,
    pub phase: String,
    pub current_segment: usize,
    pub total_segments: usize,
    pub current_block: usize,
    pub total_blocks: usize,
    pub bytes_sent: usize,
    pub total_bytes: usize,
    pub progress_pct: f32,
    pub speed_kbps: f32,
    pub elapsed_ms: u64,
    pub eta_ms: Option<u64>,
    pub error: Option<String>,
    pub steps: Vec<FlashStepLogDto>,
}

impl Default for UdsFlashStatusDto {
    fn default() -> Self {
        Self {
            state: FlashRunState::Idle,
            phase: "就绪".into(),
            current_segment: 0,
            total_segments: 0,
            current_block: 0,
            total_blocks: 0,
            bytes_sent: 0,
            total_bytes: 0,
            progress_pct: 0.0,
            speed_kbps: 0.0,
            elapsed_ms: 0,
            eta_ms: None,
            error: None,
            steps: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_vectors_match_standards() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);
        assert_eq!(sum32_bytes(&[1, 2, 3, 250]), 256);
    }

    #[test]
    fn parses_demo_intel_hex_into_two_segments_with_entry_point() {
        let hex = build_demo_firmware_hex();
        let img = parse_intel_hex(&hex, "demo_ecu.hex".into(), None).unwrap();
        assert_eq!(img.format, FirmwareFormat::IntelHex);
        assert_eq!(img.segments.len(), 2);
        assert_eq!(img.segments[0].address, 0x0800_8000);
        assert_eq!(img.segments[0].data.len(), 8192);
        assert_eq!(img.segments[1].address, 0x0801_0000);
        assert_eq!(img.segments[1].data.len(), 4096);
        assert_eq!(img.total_bytes, 12_288);
        assert_eq!(img.entry_point, Some(0x0800_8000));
    }

    #[test]
    fn parses_motorola_srecord_s0_s3_s7() {
        // S0 header + S3 4B addr (0x08000000) with 4 bytes [DE AD BE EF] + S7 start addr
        let make_srec = |t: char, addr_and_data: &[u8]| -> String {
            let count = (addr_and_data.len() + 1) as u8;
            let sum = addr_and_data
                .iter()
                .fold(count, |a, &b| a.wrapping_add(b));
            let csum = !sum;
            let mut s = format!("S{t}{count:02X}");
            for &b in addr_and_data {
                s.push_str(&format!("{b:02X}"));
            }
            s.push_str(&format!("{csum:02X}\n"));
            s
        };
        let mut srec = String::new();
        srec.push_str(&make_srec('0', b"\x00\x00APP_V1"));
        srec.push_str(&make_srec('3', &[0x08, 0x00, 0x00, 0x00, 0xDE, 0xAD, 0xBE, 0xEF]));
        srec.push_str(&make_srec('3', &[0x08, 0x00, 0x00, 0x04, 0x11, 0x22, 0x33, 0x44]));
        srec.push_str(&make_srec('7', &[0x08, 0x00, 0x00, 0x00]));

        let img = parse_srec(&srec, "ecu.s19".into(), None).unwrap();
        assert_eq!(img.format, FirmwareFormat::SRecord);
        assert_eq!(img.sw_part_number.as_deref(), Some("APP_V1"));
        assert_eq!(img.segments.len(), 1);
        assert_eq!(img.segments[0].address, 0x0800_0000);
        assert_eq!(
            img.segments[0].data,
            vec![0xDE, 0xAD, 0xBE, 0xEF, 0x11, 0x22, 0x33, 0x44]
        );
        assert_eq!(img.entry_point, Some(0x0800_0000));
    }

    #[test]
    fn parses_vbf_header_and_crc16_checked_blocks() {
        let mut raw = Vec::new();
        let header = r#"vbf_version = 2.4;
header {
    // demo VBF
    sw_part_number = "88912345AA";
    sw_version = "V1.2";
    data_format_identifier = 0x00;
    ecu_address = 0x7E0;
    erase = { { 0x08008000, 0x00004000 } };
    call = 0x08008000;
}"#;
        raw.extend_from_slice(header.as_bytes());

        let blk = b"CAN_MONITOR_VBF_BLOCK";
        raw.extend_from_slice(&0x0800_8000u32.to_be_bytes());
        raw.extend_from_slice(&(blk.len() as u32).to_be_bytes());
        raw.extend_from_slice(blk);
        raw.extend_from_slice(&crc16_ccitt_false(blk).to_be_bytes());

        let img = parse_vbf(&raw, "app.vbf".into(), None).unwrap();
        assert_eq!(img.format, FirmwareFormat::Vbf);
        assert_eq!(img.sw_part_number.as_deref(), Some("88912345AA"));
        assert_eq!(img.sw_version.as_deref(), Some("V1.2"));
        assert_eq!(img.ecu_address, Some(0x7E0));
        assert_eq!(img.entry_point, Some(0x0800_8000));
        assert_eq!(img.vbf_erase_ranges.len(), 1);
        assert_eq!(img.vbf_erase_ranges[0].address, 0x0800_8000);
        assert_eq!(img.vbf_erase_ranges[0].length, 0x4000);
        assert_eq!(img.segments.len(), 1);
        assert_eq!(img.segments[0].data, blk);
    }

    #[test]
    fn request_download_alfid_and_response_helpers() {
        let enc = encode_alfid_addr_len(0x44, 0x0800_8000, 0x0000_2000).unwrap();
        assert_eq!(
            enc,
            vec![0x44, 0x08, 0x00, 0x80, 0x00, 0x00, 0x00, 0x20, 0x00]
        );
        assert_eq!(parse_request_download_resp(&[0x74, 0x20, 0x04, 0x02]).unwrap(), 1026);
        assert_eq!(parse_request_download_resp(&[0x74, 0x10, 0x82]).unwrap(), 130);
    }
}
