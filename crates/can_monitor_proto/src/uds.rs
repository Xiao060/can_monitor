use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use can_monitor_core::{CanFrame, FrameDirection};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsoTpConfig {
    pub channel: u8,
    pub tx_id: u32,
    pub rx_id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    /// Maximum CAN data length (8 for Classic CAN; 12..64 for CAN-FD).
    pub tx_dl: u8,
    pub pad_enabled: bool,
    pub pad_byte: u8,
    pub block_size: u8,
    pub st_min: u8,
    /// Initial ECU response timeout (P2Client, ms).
    pub p2_ms: u32,
    /// Extended timeout after NRC 0x78 ResponsePending (P2*Client, ms).
    pub p2_star_ms: u32,
    /// Consecutive frame timeout (N_Cr, ms).
    pub n_cr_ms: u32,
}

impl Default for IsoTpConfig {
    fn default() -> Self {
        Self {
            channel: 0,
            tx_id: 0x7E0,
            rx_id: 0x7E8,
            is_extended: false,
            is_fd: false,
            is_brs: false,
            tx_dl: 8,
            pad_enabled: true,
            pad_byte: 0x55,
            block_size: 0,
            st_min: 0,
            p2_ms: 500,
            p2_star_ms: 5000,
            n_cr_ms: 1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SecurityAlgo {
    XorMask,
    AddMask,
    BitNotXor,
    SwapXor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DtcItemDto {
    pub code: String,
    pub raw_hex: String,
    pub status_byte: u8,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsExchangeResultDto {
    pub ok: bool,
    pub is_positive: bool,
    pub req_sid: u8,
    pub req_sid_name: String,
    pub req_data: Vec<u8>,
    pub resp_data: Vec<u8>,
    pub nrc: Option<u8>,
    pub nrc_name: Option<String>,
    pub nrc_desc: Option<String>,
    pub summary: String,
    pub ascii_preview: Option<String>,
    pub dtcs: Vec<DtcItemDto>,
    pub elapsed_ms: f64,
    pub tx_frames: usize,
    pub rx_frames: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsStepDto {
    pub name: String,
    pub payload: Vec<u8>,
    pub delay_after_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdsStepResultDto {
    pub name: String,
    pub result: UdsExchangeResultDto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsoTpPdu {
    SingleFrame { data: Vec<u8> },
    FirstFrame { total_len: usize, data: Vec<u8> },
    ConsecutiveFrame { sn: u8, data: Vec<u8> },
    FlowControl { status: u8, block_size: u8, st_min: u8 },
}

pub fn valid_can_dl(len: usize, is_fd: bool, pad_enabled: bool) -> usize {
    if !is_fd {
        return if pad_enabled { 8 } else { len.min(8) };
    }
    if len <= 8 {
        return if pad_enabled { 8 } else { len };
    }
    for &dl in &[12usize, 16, 20, 24, 32, 48, 64] {
        if len <= dl {
            return dl;
        }
    }
    64
}

pub fn normalize_tx_dl(tx_dl: u8, is_fd: bool) -> usize {
    if !is_fd {
        return 8;
    }
    match tx_dl {
        0..=8 => 8,
        9..=12 => 12,
        13..=16 => 16,
        17..=20 => 20,
        21..=24 => 24,
        25..=32 => 32,
        33..=48 => 48,
        _ => 64,
    }
}

pub fn st_min_to_duration(st_min: u8) -> Duration {
    match st_min {
        0x00..=0x7F => Duration::from_millis(st_min as u64),
        0xF1..=0xF9 => Duration::from_micros(((st_min - 0xF0) as u64) * 100),
        _ => Duration::from_millis(127),
    }
}

pub fn decode_pdu(raw: &[u8]) -> Option<IsoTpPdu> {
    if raw.is_empty() {
        return None;
    }
    let pci_type = raw[0] >> 4;
    match pci_type {
        0 => {
            let low = (raw[0] & 0x0F) as usize;
            if low > 0 {
                if 1 + low > raw.len() {
                    return None;
                }
                Some(IsoTpPdu::SingleFrame {
                    data: raw[1..1 + low].to_vec(),
                })
            } else {
                // ISO 15765-2:2016 CAN-FD escape Single Frame (2-byte PCI: 0x00, DL)
                if raw.len() < 2 {
                    return None;
                }
                let fd_len = raw[1] as usize;
                if fd_len == 0 || 2 + fd_len > raw.len() {
                    return None;
                }
                Some(IsoTpPdu::SingleFrame {
                    data: raw[2..2 + fd_len].to_vec(),
                })
            }
        }
        1 => {
            if raw.len() < 2 {
                return None;
            }
            let len12 = (((raw[0] & 0x0F) as usize) << 8) | (raw[1] as usize);
            if len12 > 0 {
                Some(IsoTpPdu::FirstFrame {
                    total_len: len12,
                    data: raw[2..].to_vec(),
                })
            } else {
                // 32-bit extended length (>4095 bytes)
                if raw.len() < 6 {
                    return None;
                }
                let len32 = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]) as usize;
                Some(IsoTpPdu::FirstFrame {
                    total_len: len32,
                    data: raw[6..].to_vec(),
                })
            }
        }
        2 => {
            let sn = raw[0] & 0x0F;
            Some(IsoTpPdu::ConsecutiveFrame {
                sn,
                data: raw[1..].to_vec(),
            })
        }
        3 => {
            if raw.len() < 3 {
                return None;
            }
            Some(IsoTpPdu::FlowControl {
                status: raw[0] & 0x0F,
                block_size: raw[1],
                st_min: raw[2],
            })
        }
        _ => None,
    }
}

pub fn build_sf_bytes(payload: &[u8], is_fd: bool, tx_dl: u8, pad_enabled: bool, pad_byte: u8) -> Result<Vec<u8>, String> {
    let max_dl = normalize_tx_dl(tx_dl, is_fd);
    let mut out = if payload.len() <= 7 {
        let mut v = Vec::with_capacity(1 + payload.len());
        v.push(payload.len() as u8);
        v.extend_from_slice(payload);
        v
    } else if is_fd && payload.len() <= max_dl.saturating_sub(2) {
        let mut v = Vec::with_capacity(2 + payload.len());
        v.push(0x00);
        v.push(payload.len() as u8);
        v.extend_from_slice(payload);
        v
    } else {
        return Err(format!("payload ({}B) exceeds SingleFrame limit", payload.len()));
    };
    let target = valid_can_dl(out.len(), is_fd, pad_enabled);
    out.resize(target, pad_byte);
    Ok(out)
}

pub fn build_ff_and_cfs(
    payload: &[u8],
    is_fd: bool,
    tx_dl: u8,
    pad_enabled: bool,
    pad_byte: u8,
) -> (Vec<u8>, Vec<Vec<u8>>) {
    let max_dl = normalize_tx_dl(tx_dl, is_fd);
    let total = payload.len();
    let mut ff = Vec::with_capacity(max_dl);
    let first_cap = if total <= 4095 {
        ff.push(0x10 | (((total >> 8) & 0x0F) as u8));
        ff.push((total & 0xFF) as u8);
        max_dl - 2
    } else {
        ff.push(0x10);
        ff.push(0x00);
        ff.extend_from_slice(&(total as u32).to_be_bytes());
        max_dl - 6
    };
    let take_first = first_cap.min(total);
    ff.extend_from_slice(&payload[..take_first]);
    let ff_target = valid_can_dl(ff.len(), is_fd, true);
    ff.resize(ff_target, pad_byte);

    let mut cfs = Vec::new();
    let mut offset = take_first;
    let mut sn: u8 = 1;
    let cf_cap = max_dl - 1;
    while offset < total {
        let end = (offset + cf_cap).min(total);
        let mut cf = Vec::with_capacity(1 + (end - offset));
        cf.push(0x20 | (sn & 0x0F));
        cf.extend_from_slice(&payload[offset..end]);
        let target = valid_can_dl(cf.len(), is_fd, pad_enabled || end < total);
        cf.resize(target, pad_byte);
        cfs.push(cf);
        offset = end;
        sn = (sn + 1) & 0x0F;
    }
    (ff, cfs)
}

pub fn build_fc_bytes(status: u8, block_size: u8, st_min: u8, is_fd: bool, pad_enabled: bool, pad_byte: u8) -> Vec<u8> {
    let mut v = vec![0x30 | (status & 0x0F), block_size, st_min];
    let target = valid_can_dl(v.len(), is_fd, pad_enabled);
    v.resize(target, pad_byte);
    v
}

fn make_frame(cfg: &IsoTpConfig, id: u32, data: &[u8]) -> Result<CanFrame, String> {
    let mut f = CanFrame::new(cfg.channel, id, data).map_err(|e| e.to_string())?;
    f.is_extended = cfg.is_extended;
    f.is_fd = cfg.is_fd || data.len() > 8;
    f.is_brs = f.is_fd && cfg.is_brs;
    f.direction = FrameDirection::Tx;
    Ok(f)
}

/// Full blocking ISO-TP + UDS request/response transaction.
pub fn exchange_uds<F>(
    cfg: &IsoTpConfig,
    payload: &[u8],
    rx: &Receiver<CanFrame>,
    mut send_frame: F,
) -> UdsExchangeResultDto
where
    F: FnMut(CanFrame) -> Result<(), String>,
{
    let started = Instant::now();
    if payload.is_empty() {
        return UdsExchangeResultDto::err(0, payload, "UDS 请求载荷不能为空".into(), 0.0, 0, 0);
    }
    let req_sid = payload[0];
    // ISO 14229-1: all services with a sub-function byte support bit 7 suppressPosRspMsgIndicationBit.
    let suppress_pos = matches!(
        req_sid,
        0x10 | 0x11 | 0x19 | 0x27 | 0x28 | 0x29 | 0x2C | 0x31 | 0x3E | 0x83 | 0x85 | 0x86 | 0x87
    ) && payload.len() >= 2
        && (payload[1] & 0x80) != 0;

    let max_dl = normalize_tx_dl(cfg.tx_dl, cfg.is_fd);
    let sf_max = if cfg.is_fd && max_dl > 8 {
        max_dl - 2
    } else {
        7
    };

    let mut tx_frames = 0usize;
    let mut rx_frames = 0usize;

    // 1) Transmit Request (SF or FF + wait FC + CFs)
    if payload.len() <= sf_max {
        let sf = match build_sf_bytes(payload, cfg.is_fd, cfg.tx_dl, cfg.pad_enabled, cfg.pad_byte) {
            Ok(b) => b,
            Err(e) => return UdsExchangeResultDto::err(req_sid, payload, e, 0.0, 0, 0),
        };
        let frame = match make_frame(cfg, cfg.tx_id, &sf) {
            Ok(f) => f,
            Err(e) => return UdsExchangeResultDto::err(req_sid, payload, e, 0.0, 0, 0),
        };
        if let Err(e) = send_frame(frame) {
            return UdsExchangeResultDto::err(req_sid, payload, e, started.elapsed().as_secs_f64() * 1000.0, 0, 0);
        }
        tx_frames += 1;
    } else {
        let (ff, cfs) = build_ff_and_cfs(payload, cfg.is_fd, cfg.tx_dl, cfg.pad_enabled, cfg.pad_byte);
        let ff_frame = match make_frame(cfg, cfg.tx_id, &ff) {
            Ok(f) => f,
            Err(e) => return UdsExchangeResultDto::err(req_sid, payload, e, 0.0, 0, 0),
        };
        if let Err(e) = send_frame(ff_frame) {
            return UdsExchangeResultDto::err(req_sid, payload, e, started.elapsed().as_secs_f64() * 1000.0, 0, 0);
        }
        tx_frames += 1;

        let mut cf_idx = 0usize;
        while cf_idx < cfs.len() {
            // Wait for FlowControl (CTS) from ECU
            let (bs, st_min) = match wait_for_fc(cfg, rx, &mut rx_frames) {
                Ok(v) => v,
                Err(e) => {
                    return UdsExchangeResultDto::err(
                        req_sid,
                        payload,
                        e,
                        started.elapsed().as_secs_f64() * 1000.0,
                        tx_frames,
                        rx_frames,
                    );
                }
            };
            let gap = st_min_to_duration(st_min);
            let block_limit = if bs == 0 { cfs.len() - cf_idx } else { bs as usize };
            for _ in 0..block_limit {
                if cf_idx >= cfs.len() {
                    break;
                }
                if !gap.is_zero() {
                    std::thread::sleep(gap);
                }
                let cf_frame = match make_frame(cfg, cfg.tx_id, &cfs[cf_idx]) {
                    Ok(f) => f,
                    Err(e) => {
                        return UdsExchangeResultDto::err(
                            req_sid,
                            payload,
                            e,
                            started.elapsed().as_secs_f64() * 1000.0,
                            tx_frames,
                            rx_frames,
                        );
                    }
                };
                if let Err(e) = send_frame(cf_frame) {
                    return UdsExchangeResultDto::err(
                        req_sid,
                        payload,
                        e,
                        started.elapsed().as_secs_f64() * 1000.0,
                        tx_frames,
                        rx_frames,
                    );
                }
                tx_frames += 1;
                cf_idx += 1;
            }
        }
    }

    if suppress_pos {
        return UdsExchangeResultDto {
            ok: true,
            is_positive: true,
            req_sid,
            req_sid_name: sid_name(req_sid).into(),
            req_data: payload.to_vec(),
            resp_data: Vec::new(),
            nrc: None,
            nrc_name: None,
            nrc_desc: None,
            summary: format!("{} (抑制正响应，已发送)", sid_name(req_sid)),
            ascii_preview: None,
            dtcs: Vec::new(),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            tx_frames,
            rx_frames,
            error: None,
        };
    }

    // 2) Receive Response (loop to transparently handle NRC 0x78 ResponsePending during Flash erase/write!)
    let mut wait_ms = cfg.p2_ms.max(50);
    for _pending_round in 0..128 {
        let resp_bytes = match recv_isotp_message(cfg, rx, wait_ms, &mut send_frame, &mut tx_frames, &mut rx_frames) {
            Ok(b) => b,
            Err(e) => {
                return UdsExchangeResultDto::err(
                    req_sid,
                    payload,
                    e,
                    started.elapsed().as_secs_f64() * 1000.0,
                    tx_frames,
                    rx_frames,
                );
            }
        };

        // Check NRC 0x78 (requestCorrectlyReceived-ResponsePending)
        if resp_bytes.len() >= 3 && resp_bytes[0] == 0x7F && resp_bytes[1] == req_sid && resp_bytes[2] == 0x78 {
            wait_ms = cfg.p2_star_ms.max(500);
            continue;
        }

        return decode_uds_response(
            payload,
            &resp_bytes,
            started.elapsed().as_secs_f64() * 1000.0,
            tx_frames,
            rx_frames,
        );
    }

    UdsExchangeResultDto::err(
        req_sid,
        payload,
        "连续收到过多 NRC 0x78 (ResponsePending)，等待超时".into(),
        started.elapsed().as_secs_f64() * 1000.0,
        tx_frames,
        rx_frames,
    )
}

fn wait_for_fc(
    cfg: &IsoTpConfig,
    rx: &Receiver<CanFrame>,
    rx_frames: &mut usize,
) -> Result<(u8, u8), String> {
    let deadline = Instant::now() + Duration::from_millis(cfg.n_cr_ms.max(100) as u64);
    let mut wait_count = 0u32;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err("等待 ECU 流控帧 (FC) 超时 (N_Bs)".into());
        }
        let frame = rx
            .recv_timeout(rem)
            .map_err(|_| "等待 ECU 流控帧 (FC) 超时 (N_Bs)".to_string())?;
        if frame.channel != cfg.channel || frame.id != cfg.rx_id || frame.is_extended != cfg.is_extended {
            continue;
        }
        if frame.direction != FrameDirection::Rx {
            continue;
        }
        if let Some(IsoTpPdu::FlowControl { status, block_size, st_min }) = decode_pdu(frame.payload()) {
            *rx_frames += 1;
            match status {
                0 => return Ok((block_size, st_min)),
                1 => {
                    wait_count += 1;
                    if wait_count > 10 {
                        return Err("ECU 持续返回 FC.WAIT 超限".into());
                    }
                }
                2 => return Err("ECU 返回 FC.OVFLW (缓冲区溢出，拒绝接收)".into()),
                other => return Err(format!("无效流控状态 FS={other}")),
            }
        }
    }
}

fn recv_isotp_message<F>(
    cfg: &IsoTpConfig,
    rx: &Receiver<CanFrame>,
    timeout_ms: u32,
    send_frame: &mut F,
    tx_frames: &mut usize,
    rx_frames: &mut usize,
) -> Result<Vec<u8>, String>
where
    F: FnMut(CanFrame) -> Result<(), String>,
{
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut total_len: Option<usize> = None;
    let mut buf: Vec<u8> = Vec::new();
    let mut expected_sn: u8 = 1;
    let mut block_counter: u8 = 0;

    loop {
        let cur_deadline = if total_len.is_some() {
            Instant::now() + Duration::from_millis(cfg.n_cr_ms.max(100) as u64)
        } else {
            deadline
        };
        let rem = cur_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(if total_len.is_some() {
                format!("ISO-TP 连续帧超时 (N_Cr), 已收 {}/{} B", buf.len(), total_len.unwrap_or(0))
            } else {
                format!("等待 ECU 响应超时 ({timeout_ms} ms, RxID=0x{:X})", cfg.rx_id)
            });
        }

        let frame = rx.recv_timeout(rem).map_err(|_| {
            if total_len.is_some() {
                format!("ISO-TP 连续帧超时 (N_Cr), 已收 {}/{} B", buf.len(), total_len.unwrap_or(0))
            } else {
                format!("等待 ECU 响应超时 ({timeout_ms} ms, RxID=0x{:X})", cfg.rx_id)
            }
        })?;

        if frame.channel != cfg.channel
            || frame.id != cfg.rx_id
            || frame.is_extended != cfg.is_extended
            || frame.direction != FrameDirection::Rx
        {
            continue;
        }

        let Some(pdu) = decode_pdu(frame.payload()) else {
            continue;
        };

        match pdu {
            IsoTpPdu::SingleFrame { data } => {
                *rx_frames += 1;
                return Ok(data);
            }
            IsoTpPdu::FirstFrame { total_len: len, data } => {
                *rx_frames += 1;
                if len == 0 || len > 1_048_576 {
                    return Err(format!("异常 FF 长度: {len}"));
                }
                total_len = Some(len);
                buf.clear();
                buf.reserve(len);
                let take = data.len().min(len);
                buf.extend_from_slice(&data[..take]);
                expected_sn = 1;
                block_counter = 0;

                // Reply FlowControl CTS immediately
                let fc = build_fc_bytes(0, cfg.block_size, cfg.st_min, cfg.is_fd, cfg.pad_enabled, cfg.pad_byte);
                let fc_frame = make_frame(cfg, cfg.tx_id, &fc)?;
                send_frame(fc_frame)?;
                *tx_frames += 1;

                if buf.len() >= len {
                    return Ok(buf);
                }
            }
            IsoTpPdu::ConsecutiveFrame { sn, data } => {
                let Some(expected_total) = total_len else {
                    continue;
                };
                *rx_frames += 1;
                if sn != expected_sn {
                    return Err(format!(
                        "ISO-TP 连续帧序号错位: 期望 SN={expected_sn}, 收到 SN={sn}"
                    ));
                }
                let need = expected_total.saturating_sub(buf.len());
                let take = data.len().min(need);
                buf.extend_from_slice(&data[..take]);
                expected_sn = (expected_sn + 1) & 0x0F;
                if buf.len() >= expected_total {
                    return Ok(buf);
                }
                if cfg.block_size > 0 {
                    block_counter += 1;
                    if block_counter >= cfg.block_size {
                        block_counter = 0;
                        let fc = build_fc_bytes(0, cfg.block_size, cfg.st_min, cfg.is_fd, cfg.pad_enabled, cfg.pad_byte);
                        let fc_frame = make_frame(cfg, cfg.tx_id, &fc)?;
                        send_frame(fc_frame)?;
                        *tx_frames += 1;
                    }
                }
            }
            IsoTpPdu::FlowControl { .. } => {}
        }
    }
}

impl UdsExchangeResultDto {
    fn err(
        req_sid: u8,
        req_data: &[u8],
        error: String,
        elapsed_ms: f64,
        tx_frames: usize,
        rx_frames: usize,
    ) -> Self {
        Self {
            ok: false,
            is_positive: false,
            req_sid,
            req_sid_name: sid_name(req_sid).into(),
            req_data: req_data.to_vec(),
            resp_data: Vec::new(),
            nrc: None,
            nrc_name: None,
            nrc_desc: None,
            summary: error.clone(),
            ascii_preview: None,
            dtcs: Vec::new(),
            elapsed_ms,
            tx_frames,
            rx_frames,
            error: Some(error),
        }
    }
}

pub fn decode_uds_response(
    req: &[u8],
    resp: &[u8],
    elapsed_ms: f64,
    tx_frames: usize,
    rx_frames: usize,
) -> UdsExchangeResultDto {
    let req_sid = req.first().copied().unwrap_or(0);
    let req_name = sid_name(req_sid).to_string();
    if resp.is_empty() {
        return UdsExchangeResultDto::err(req_sid, req, "空 UDS 响应".into(), elapsed_ms, tx_frames, rx_frames);
    }

    // Negative Response 0x7F <SID> <NRC>
    if resp[0] == 0x7F && resp.len() >= 3 {
        let nrc = resp[2];
        let (en, zh) = nrc_info(nrc);
        return UdsExchangeResultDto {
            ok: true,
            is_positive: false,
            req_sid,
            req_sid_name: req_name,
            req_data: req.to_vec(),
            resp_data: resp.to_vec(),
            nrc: Some(nrc),
            nrc_name: Some(en.into()),
            nrc_desc: Some(zh.into()),
            summary: format!("负响应 NRC 0x{nrc:02X}: {zh} ({en})"),
            ascii_preview: None,
            dtcs: Vec::new(),
            elapsed_ms,
            tx_frames,
            rx_frames,
            error: None,
        };
    }

    let is_positive = resp[0] == req_sid.wrapping_add(0x40);
    let mut dtcs = Vec::new();
    let mut ascii_preview = None;
    let mut summary = if is_positive {
        format!("正响应 0x{:02X} ({req_name}, {}B)", resp[0], resp.len())
    } else {
        format!("非预期响应首字节 0x{:02X} ({}B)", resp[0], resp.len())
    };

    match resp[0] {
        // 0x10 DiagnosticSessionControl
        0x50 if resp.len() >= 2 => {
            let sub = resp[1];
            let sess_name = match sub {
                0x01 => "DefaultSession",
                0x02 => "ProgrammingSession",
                0x03 => "ExtendedDiagnosticSession",
                0x04 => "SafetySystemDiagnosticSession",
                _ => "CustomSession",
            };
            if resp.len() >= 6 {
                let p2 = u16::from_be_bytes([resp[2], resp[3]]);
                let p2_star_ms = (u16::from_be_bytes([resp[4], resp[5]]) as u32) * 10;
                summary = format!(
                    "会话切换 0x{sub:02X} ({sess_name}) · P2={p2}ms, P2*={p2_star_ms}ms"
                );
            } else {
                summary = format!("会话切换 0x{sub:02X} ({sess_name})");
            }
        }
        // 0x11 ECUReset
        0x51 if resp.len() >= 2 => {
            let sub = resp[1];
            let rname = match sub {
                0x01 => "HardReset",
                0x02 => "KeyOffOnReset",
                0x03 => "SoftReset",
                0x04 => "EnableRapidPowerShutDown",
                0x05 => "DisableRapidPowerShutDown",
                _ => "CustomReset",
            };
            if sub == 0x04 && resp.len() >= 3 {
                summary = format!("ECU 复位 0x{sub:02X} ({rname}), PowerDownTime={}s", resp[2]);
            } else {
                summary = format!("ECU 复位 0x{sub:02X} ({rname}) 已确认");
            }
        }
        // 0x14 ClearDiagnosticInformation
        0x54 => {
            summary = "已清除指定分组 DTC 故障码".into();
        }
        // 0x19 ReadDTCInformation
        0x59 if resp.len() >= 2 => {
            let sub = resp[1];
            match sub {
                0x01 | 0x07 | 0x11 | 0x12 if resp.len() >= 6 => {
                    let avail = resp[2];
                    let fmt_id = resp[3];
                    let count = u16::from_be_bytes([resp[4], resp[5]]);
                    let fmt_name = match fmt_id {
                        0x00 => "SAE_J2012-DA_00",
                        0x01 => "ISO_14229-1",
                        0x02 => "SAE_J1939-73",
                        0x03 => "ISO_11992-4",
                        0x04 => "SAE_J2012-DA_04",
                        _ => "Custom",
                    };
                    summary = format!(
                        "DTC 数量 = {count} (格式 0x{fmt_id:02X} {fmt_name}, 可用掩码 0x{avail:02X})"
                    );
                }
                0x02 | 0x0A | 0x0B | 0x0C | 0x0D | 0x0E | 0x0F | 0x13 | 0x15 if resp.len() >= 3 => {
                    let avail = resp[2];
                    let mut i = 3;
                    while i + 4 <= resp.len() {
                        dtcs.push(DtcItemDto {
                            code: format_iso_dtc(resp[i], resp[i + 1], resp[i + 2]),
                            raw_hex: format!("{:02X}{:02X}{:02X}", resp[i], resp[i + 1], resp[i + 2]),
                            status_byte: resp[i + 3],
                            flags: decode_dtc_status(resp[i + 3]),
                        });
                        i += 4;
                    }
                    summary = format!(
                        "0x19/{sub:02X} 读取到 {} 条 DTC (可用状态掩码 0x{avail:02X})",
                        dtcs.len()
                    );
                }
                0x17 if resp.len() >= 4 => {
                    let mem_sel = resp[2];
                    let avail = resp[3];
                    let mut i = 4;
                    while i + 4 <= resp.len() {
                        dtcs.push(DtcItemDto {
                            code: format_iso_dtc(resp[i], resp[i + 1], resp[i + 2]),
                            raw_hex: format!("{:02X}{:02X}{:02X}", resp[i], resp[i + 1], resp[i + 2]),
                            status_byte: resp[i + 3],
                            flags: decode_dtc_status(resp[i + 3]),
                        });
                        i += 4;
                    }
                    summary = format!(
                        "用户自定义存储区 0x{mem_sel:02X} 读取到 {} 条 DTC (掩码 0x{avail:02X})",
                        dtcs.len()
                    );
                }
                0x08 | 0x09 if resp.len() >= 3 => {
                    let avail = resp[2];
                    let mut i = 3;
                    while i + 6 <= resp.len() {
                        let sev = resp[i];
                        let fu = resp[i + 1];
                        let mut flags = decode_dtc_status(resp[i + 5]);
                        flags.insert(0, format!("Sev=0x{sev:02X}/FU=0x{fu:02X}"));
                        dtcs.push(DtcItemDto {
                            code: format_iso_dtc(resp[i + 2], resp[i + 3], resp[i + 4]),
                            raw_hex: format!(
                                "{:02X}{:02X}{:02X}",
                                resp[i + 2],
                                resp[i + 3],
                                resp[i + 4]
                            ),
                            status_byte: resp[i + 5],
                            flags,
                        });
                        i += 6;
                    }
                    summary = format!(
                        "0x19/{sub:02X} 严重度 DTC 记录 {} 条 (掩码 0x{avail:02X})",
                        dtcs.len()
                    );
                }
                0x03 => {
                    let mut i = 2;
                    while i + 4 <= resp.len() {
                        let rec_no = resp[i + 3];
                        dtcs.push(DtcItemDto {
                            code: format_iso_dtc(resp[i], resp[i + 1], resp[i + 2]),
                            raw_hex: format!("{:02X}{:02X}{:02X}", resp[i], resp[i + 1], resp[i + 2]),
                            status_byte: rec_no,
                            flags: vec![format!("SnapshotRecord#0x{rec_no:02X}")],
                        });
                        i += 4;
                    }
                    summary = format!("读取到 {} 条 DTC 快照标识", dtcs.len());
                }
                0x14 => {
                    let mut i = 2;
                    while i + 4 <= resp.len() {
                        let fdc = resp[i + 3] as i8;
                        dtcs.push(DtcItemDto {
                            code: format_iso_dtc(resp[i], resp[i + 1], resp[i + 2]),
                            raw_hex: format!("{:02X}{:02X}{:02X}", resp[i], resp[i + 1], resp[i + 2]),
                            status_byte: resp[i + 3],
                            flags: vec![format!("FDC={fdc}")],
                        });
                        i += 4;
                    }
                    summary = format!("读取到 {} 条 DTC 故障检测计数器 (FDC)", dtcs.len());
                }
                0x04 | 0x06 | 0x10 if resp.len() >= 6 => {
                    let code = format_iso_dtc(resp[2], resp[3], resp[4]);
                    let st = resp[5];
                    dtcs.push(DtcItemDto {
                        code: code.clone(),
                        raw_hex: format!("{:02X}{:02X}{:02X}", resp[2], resp[3], resp[4]),
                        status_byte: st,
                        flags: decode_dtc_status(st),
                    });
                    summary = format!(
                        "DTC {code} {} 记录 ({}B)",
                        if sub == 0x04 { "快照" } else { "扩展数据" },
                        resp.len().saturating_sub(6)
                    );
                }
                _ => {
                    summary = format!("ReadDTCInformation 子功能 0x{sub:02X} 返回 {}B", resp.len() - 2);
                }
            }
        }
        // 0x22 ReadDataByIdentifier
        0x62 if resp.len() >= 3 => {
            let did = u16::from_be_bytes([resp[1], resp[2]]);
            let val = &resp[3..];
            let printable = !val.is_empty() && val.iter().all(|&b| (0x20..=0x7E).contains(&b));
            if printable {
                let txt = String::from_utf8_lossy(val).into_owned();
                summary = format!("DID 0x{did:04X} = \"{txt}\" ({}B)", val.len());
                ascii_preview = Some(txt);
            } else {
                summary = format!("DID 0x{did:04X} (及后续) 返回 {} 字节", val.len());
            }
        }
        // 0x23 ReadMemoryByAddress
        0x63 => {
            summary = format!("读取内存成功，返回 {} 字节", resp.len().saturating_sub(1));
        }
        // 0x24 ReadScalingDataByIdentifier
        0x64 if resp.len() >= 3 => {
            let did = u16::from_be_bytes([resp[1], resp[2]]);
            let scale_type = resp.get(3).map(|b| match b >> 4 {
                0x0 => "UnsignedInt",
                0x1 => "SignedInt",
                0x2 => "BitMapped(NoMask)",
                0x3 => "BitMapped(WithMask)",
                0x4 => "BCD",
                0x5 => "StateEncoded",
                0x6 => "ASCII",
                0x7 => "SignedFloat",
                0x8 => "Packet",
                0x9 => "Formula",
                0xA => "Unit/Format",
                0xB => "StateAndConnType",
                _ => "Reserved",
            }).unwrap_or("-");
            summary = format!(
                "DID 0x{did:04X} 缩放定义: {scale_type} ({}B)",
                resp.len().saturating_sub(3)
            );
        }
        // 0x27 SecurityAccess
        0x67 if resp.len() >= 2 => {
            let sub = resp[1];
            if sub % 2 == 1 {
                let seed_hex: Vec<String> = resp[2..].iter().map(|b| format!("{b:02X}")).collect();
                summary = format!("安全访问 Level 0x{sub:02X} Seed = {}", seed_hex.join(" "));
            } else {
                summary = format!("安全访问 Level 0x{sub:02X} 解锁成功");
            }
        }
        // 0x28 CommunicationControl
        0x68 if resp.len() >= 2 => {
            let sub = resp[1];
            let label = match sub {
                0x00 => "EnableRxAndTx",
                0x01 => "EnableRxAndDisableTx",
                0x02 => "DisableRxAndEnableTx",
                0x03 => "DisableRxAndTx",
                0x04 => "EnableRxDisableTx(Enhanced)",
                0x05 => "EnableRxAndTx(Enhanced)",
                _ => "Custom",
            };
            summary = format!("通信控制 0x{sub:02X} ({label}) 已生效");
        }
        // 0x29 Authentication (ISO 14229-1:2020)
        0x69 if resp.len() >= 3 => {
            let sub = resp[1];
            let ret = resp[2];
            let ret_desc = match ret {
                0x00 => "RequestAccepted",
                0x01 => "GeneralReject",
                0x02 => "AuthenticationConfiguration_APCE",
                0x03 => "AuthenticationConfiguration_ACR_Asymmetric",
                0x04 => "AuthenticationConfiguration_ACR_Symmetric",
                0x10 => "DeAuthenticationSuccessful",
                0x11 => "CertificateVerified_OwnershipVerificationNecessary",
                0x12 => "OwnershipVerified_AuthenticationComplete",
                0x13 => "CertificateVerified",
                _ => "OEM/CustomReturnValue",
            };
            summary = format!(
                "身份认证 0x29/{sub:02X} 返回 0x{ret:02X} ({ret_desc}), 附加 {}B",
                resp.len().saturating_sub(3)
            );
        }
        // 0x2A ReadDataByPeriodicIdentifier
        0x6A => {
            summary = "周期 DID 读取配置已确认".into();
        }
        // 0x2C DynamicallyDefineDataIdentifier
        0x6C if resp.len() >= 2 => {
            let sub = resp[1];
            let act = match sub {
                0x01 => "DefineByIdentifier",
                0x02 => "DefineByMemoryAddress",
                0x03 => "ClearDynamicDID",
                _ => "Custom",
            };
            if resp.len() >= 4 {
                let did = u16::from_be_bytes([resp[2], resp[3]]);
                summary = format!("动态 DID 0x{did:04X} ({act}) 成功");
            } else {
                summary = format!("动态 DID ({act}) 成功");
            }
        }
        // 0x2E WriteDataByIdentifier
        0x6E if resp.len() >= 3 => {
            let did = u16::from_be_bytes([resp[1], resp[2]]);
            summary = format!("写入 DID 0x{did:04X} 成功");
        }
        // 0x2F InputOutputControlByIdentifier
        0x6F if resp.len() >= 3 => {
            let did = u16::from_be_bytes([resp[1], resp[2]]);
            summary = format!(
                "IO 控制 DID 0x{did:04X} 成功 (状态记录 {}B)",
                resp.len().saturating_sub(3)
            );
        }
        // 0x31 RoutineControl
        0x71 if resp.len() >= 4 => {
            let sub = resp[1];
            let act = match sub {
                0x01 => "StartRoutine",
                0x02 => "StopRoutine",
                0x03 => "RequestRoutineResults",
                _ => "Custom",
            };
            let rid = u16::from_be_bytes([resp[2], resp[3]]);
            summary = format!(
                "例行控制 {act} RID=0x{rid:04X} (状态 {}B)",
                resp.len().saturating_sub(4)
            );
        }
        // 0x34 RequestDownload / 0x35 RequestUpload
        0x74 | 0x75 if resp.len() >= 2 => {
            let lfi_bytes = ((resp[1] >> 4) & 0x0F) as usize;
            let dir = if resp[0] == 0x74 { "下载" } else { "上传" };
            if lfi_bytes > 0 && lfi_bytes <= 8 && resp.len() >= 2 + lfi_bytes {
                let mut max_blk = 0u64;
                for &b in &resp[2..2 + lfi_bytes] {
                    max_blk = (max_blk << 8) | (b as u64);
                }
                summary = format!("请求{dir}已批准 · maxNumberOfBlockLength = {max_blk} B (0x{max_blk:X})");
            } else {
                summary = format!("请求{dir}已批准 ({}B)", resp.len());
            }
        }
        // 0x36 TransferData
        0x76 if resp.len() >= 2 => {
            summary = format!(
                "数据传输块 BSC=0x{:02X} 成功 (回传 {}B)",
                resp[1],
                resp.len().saturating_sub(2)
            );
        }
        // 0x37 RequestTransferExit
        0x77 => {
            summary = format!("退出传输成功 (校验记录 {}B)", resp.len().saturating_sub(1));
        }
        // 0x38 RequestFileTransfer
        0x78 if resp.len() >= 2 => {
            let mode = resp[1];
            let mname = match mode {
                0x01 => "AddFile",
                0x02 => "DeleteFile",
                0x03 => "ReplaceFile",
                0x04 => "ReadFile",
                0x05 => "ReadDir",
                0x06 => "ResumeFile",
                _ => "Custom",
            };
            summary = format!("文件传输 {mname} (0x{mode:02X}) 已确认 ({}B)", resp.len());
        }
        // 0x3D WriteMemoryByAddress
        0x7D => {
            summary = format!("写入内存成功 (回显 {}B)", resp.len().saturating_sub(1));
        }
        // 0x3E TesterPresent
        0x7E => {
            summary = "诊断仪在线心跳 (TesterPresent) OK".into();
        }
        // 0x83 AccessTimingParameter
        0xC3 if resp.len() >= 2 => {
            let sub = resp[1];
            if resp.len() >= 6 {
                let p2 = u16::from_be_bytes([resp[2], resp[3]]);
                let p2s = (u16::from_be_bytes([resp[4], resp[5]]) as u32) * 10;
                summary = format!("时序参数 0x83/{sub:02X}: P2={p2}ms, P2*={p2s}ms");
            } else {
                summary = format!("时序参数 0x83/{sub:02X} 已确认");
            }
        }
        // 0x84 SecuredDataTransmission
        0xC4 => {
            summary = format!("安全数据传输响应 ({}B)", resp.len().saturating_sub(1));
        }
        // 0x85 ControlDTCSetting
        0xC5 if resp.len() >= 2 => {
            let st = match resp[1] {
                0x01 => "ON (开启 DTC 记录)",
                0x02 => "OFF (停止 DTC 记录)",
                _ => "Custom",
            };
            summary = format!("DTC 设置控制: {st}");
        }
        // 0x86 ResponseOnEvent
        0xC6 if resp.len() >= 2 => {
            let sub = resp[1];
            if resp.len() >= 4 {
                summary = format!(
                    "事件响应 0x86/{sub:02X}: 已识别事件={} 窗口=0x{:02X}",
                    resp[2], resp[3]
                );
            } else {
                summary = format!("事件响应 0x86/{sub:02X} 已确认");
            }
        }
        // 0x87 LinkControl
        0xC7 if resp.len() >= 2 => {
            let sub = resp[1];
            let act = match sub {
                0x01 => "VerifyFixedBaudrate",
                0x02 => "VerifySpecificBaudrate",
                0x03 => "TransitionMode",
                _ => "Custom",
            };
            summary = format!("链路控制 0x87/{sub:02X} ({act}) 已确认");
        }
        _ => {}
    }

    UdsExchangeResultDto {
        ok: true,
        is_positive,
        req_sid,
        req_sid_name: req_name,
        req_data: req.to_vec(),
        resp_data: resp.to_vec(),
        nrc: None,
        nrc_name: None,
        nrc_desc: None,
        summary,
        ascii_preview,
        dtcs,
        elapsed_ms,
        tx_frames,
        rx_frames,
        error: None,
    }
}

pub fn format_iso_dtc(b0: u8, b1: u8, b2: u8) -> String {
    let prefix = match (b0 >> 6) & 0x03 {
        0 => 'P',
        1 => 'C',
        2 => 'B',
        _ => 'U',
    };
    let d1 = (b0 >> 4) & 0x03;
    let d2 = b0 & 0x0F;
    format!("{prefix}{d1}{d2:X}{b1:02X}-{b2:02X}")
}

pub fn decode_dtc_status(status: u8) -> Vec<String> {
    let bits = [
        (0x01, "TestFailed"),
        (0x02, "TestFailedThisOp"),
        (0x04, "PendingDTC"),
        (0x08, "ConfirmedDTC"),
        (0x10, "NotCompletedSinceClear"),
        (0x20, "FailedSinceClear"),
        (0x40, "NotCompletedThisOp"),
        (0x80, "WarningIndicator(MIL)"),
    ];
    bits.iter()
        .filter(|(m, _)| (status & m) != 0)
        .map(|(_, s)| (*s).to_string())
        .collect()
}

pub fn compute_security_key(seed: &[u8], algo: SecurityAlgo, mask: u32) -> Vec<u8> {
    let mask_bytes = mask.to_be_bytes();
    match algo {
        SecurityAlgo::XorMask => seed
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ mask_bytes[i % 4])
            .collect(),
        SecurityAlgo::AddMask => {
            if seed.len() == 4 {
                let v = u32::from_be_bytes([seed[0], seed[1], seed[2], seed[3]]);
                v.wrapping_add(mask).to_be_bytes().to_vec()
            } else {
                seed.iter()
                    .enumerate()
                    .map(|(i, &b)| b.wrapping_add(mask_bytes[i % 4]))
                    .collect()
            }
        }
        SecurityAlgo::BitNotXor => seed
            .iter()
            .enumerate()
            .map(|(i, &b)| (!b) ^ mask_bytes[i % 4])
            .collect(),
        SecurityAlgo::SwapXor => {
            let mut out: Vec<u8> = seed.iter().copied().rev().collect();
            for (i, b) in out.iter_mut().enumerate() {
                *b ^= mask_bytes[i % 4];
            }
            out
        }
    }
}

pub fn sid_name(sid: u8) -> &'static str {
    match sid {
        0x10 => "DiagnosticSessionControl (诊断会话控制)",
        0x11 => "ECUReset (ECU 复位)",
        0x14 => "ClearDiagnosticInformation (清除 DTC)",
        0x19 => "ReadDTCInformation (读取 DTC 信息)",
        0x22 => "ReadDataByIdentifier (按 DID 读数据)",
        0x23 => "ReadMemoryByAddress (按地址读内存)",
        0x24 => "ReadScalingDataByIdentifier (读 DID 缩放数据)",
        0x27 => "SecurityAccess (安全访问)",
        0x28 => "CommunicationControl (通信控制)",
        0x29 => "Authentication (身份认证)",
        0x2A => "ReadDataByPeriodicIdentifier (周期读取 DID)",
        0x2C => "DynamicallyDefineDataIdentifier (动态定义 DID)",
        0x2E => "WriteDataByIdentifier (按 DID 写数据)",
        0x2F => "InputOutputControlByIdentifier (IO 控制)",
        0x31 => "RoutineControl (例行程序控制)",
        0x34 => "RequestDownload (请求下载)",
        0x35 => "RequestUpload (请求上传)",
        0x36 => "TransferData (传输数据)",
        0x37 => "RequestTransferExit (请求退出传输)",
        0x38 => "RequestFileTransfer (请求文件传输)",
        0x3D => "WriteMemoryByAddress (按地址写内存)",
        0x3E => "TesterPresent (诊断仪在线)",
        0x83 => "AccessTimingParameter (访问时序参数)",
        0x84 => "SecuredDataTransmission (安全数据传输)",
        0x85 => "ControlDTCSetting (DTC 设置控制)",
        0x86 => "ResponseOnEvent (事件响应)",
        0x87 => "LinkControl (链路控制)",
        _ => "Custom / Unknown Service",
    }
}

pub fn nrc_info(nrc: u8) -> (&'static str, &'static str) {
    match nrc {
        0x10 => ("generalReject", "一般拒绝"),
        0x11 => ("serviceNotSupported", "不支持该服务"),
        0x12 => ("subFunctionNotSupported", "不支持该子功能"),
        0x13 => ("incorrectMessageLengthOrInvalidFormat", "报文长度或格式错误"),
        0x14 => ("responseTooLong", "响应报文过长"),
        0x21 => ("busyRepeatRequest", "ECU 忙，请重发"),
        0x22 => ("conditionsNotCorrect", "条件不满足"),
        0x24 => ("requestSequenceError", "请求顺序错误"),
        0x25 => ("noResponseFromSubnetComponent", "子网节点无响应"),
        0x26 => ("failurePreventsExecutionOfRequestedAction", "故障阻止执行请求操作"),
        0x31 => ("requestOutOfRange", "请求参数超出范围"),
        0x33 => ("securityAccessDenied", "安全访问被拒绝（请先 0x27 解锁）"),
        0x34 => ("authenticationRequired", "需要身份认证（请先执行 0x29）"),
        0x35 => ("invalidKey", "密钥无效"),
        0x36 => ("exceedNumberOfAttempts", "超过最大尝试次数"),
        0x37 => ("requiredTimeDelayNotExpired", "安全惩罚延时未到"),
        0x38 => ("secureDataTransmissionRequired", "要求使用安全数据传输 (0x84)"),
        0x39 => ("secureDataTransmissionNotAllowed", "不允许安全数据传输"),
        0x3A => ("secureDataVerificationFailed", "安全数据校验失败"),
        0x50 => ("certificateVerificationFailedInvalidTimePeriod", "证书校验失败：有效期无效"),
        0x51 => ("certificateVerificationFailedInvalidSignature", "证书校验失败：签名无效"),
        0x52 => ("certificateVerificationFailedInvalidChainOfTrust", "证书校验失败：信任链无效"),
        0x53 => ("certificateVerificationFailedInvalidType", "证书校验失败：证书类型无效"),
        0x54 => ("certificateVerificationFailedInvalidFormat", "证书校验失败：证书格式无效"),
        0x55 => ("certificateVerificationFailedInvalidContent", "证书校验失败：证书内容无效"),
        0x56 => ("certificateVerificationFailedInvalidScope", "证书校验失败：证书作用域无效"),
        0x57 => ("certificateVerificationFailedInvalidCertificate", "证书校验失败：证书已被吊销/无效"),
        0x58 => ("ownershipVerificationFailed", "所有权验证失败"),
        0x59 => ("challengeCalculationFailed", "质询码计算失败"),
        0x5A => ("settingAccessRightsFailed", "设置访问权限失败"),
        0x5B => ("sessionKeyCreationDerivationFailed", "会话密钥派生失败"),
        0x5C => ("configurationDataUsageFailed", "配置数据使用失败"),
        0x5D => ("deAuthenticationFailed", "取消认证失败"),
        0x70 => ("uploadDownloadNotAccepted", "不允许上传/下载"),
        0x71 => ("transferDataSuspended", "数据传输暂停"),
        0x72 => ("generalProgrammingFailure", "编程/擦写失败"),
        0x73 => ("wrongBlockSequenceCounter", "数据块序号错误"),
        0x78 => ("requestCorrectlyReceived-ResponsePending", "请求已接收，正在处理（等待响应）"),
        0x7E => ("subFunctionNotSupportedInActiveSession", "当前会话不支持该子功能"),
        0x7F => ("serviceNotSupportedInActiveSession", "当前会话不支持该服务"),
        0x81 => ("rpmTooHigh", "转速过高"),
        0x82 => ("rpmTooLow", "转速过低"),
        0x83 => ("engineIsRunning", "发动机运行中"),
        0x84 => ("engineIsNotRunning", "发动机未运行"),
        0x85 => ("engineRunTimeTooLow", "发动机运行时间过短"),
        0x86 => ("temperatureTooHigh", "温度过高"),
        0x87 => ("temperatureTooLow", "温度过低"),
        0x88 => ("vehicleSpeedTooHigh", "车速过高"),
        0x89 => ("vehicleSpeedTooLow", "车速过低"),
        0x8A => ("throttlePedalTooHigh", "油门踏板开度过高"),
        0x8B => ("throttlePedalTooLow", "油门踏板开度过低"),
        0x8C => ("transmissionRangeNotInNeutral", "变速箱未处于空挡"),
        0x8D => ("transmissionRangeNotInGear", "变速箱未挂挡"),
        0x8F => ("brakeSwitchNotClosed", "制动开关未闭合"),
        0x90 => ("shifterLeverNotInPark", "换挡杆未处于 P 挡"),
        0x91 => ("torqueConverterClutchLocked", "变矩器离合器锁止"),
        0x92 => ("voltageTooHigh", "供电电压过高"),
        0x93 => ("voltageTooLow", "供电电压过低"),
        0x94 => ("resourceTemporarilyNotAvailable", "资源暂时不可用"),
        _ => ("unknownNRC", "未知负响应码"),
    }
}

/// Built-in Virtual UDS ECU responder supporting all 27 ISO 14229-1 (2013/2020) services.
pub struct VirtualUdsEcu {
    pub enabled: bool,
    pub channel: u8,
    pub req_id: u32,
    pub resp_id: u32,
    pub is_extended: bool,
    pub is_fd: bool,
    pub tx_dl: u8,
    pub pad_byte: u8,
    pub session: u8,
    pub unlocked: bool,
    pub authenticated: bool,
    pub dtc_setting_on: bool,
    pub comm_control: u8,
    pub last_seed: [u8; 4],
    pub key_mask: u32,
    pub dids: HashMap<u16, Vec<u8>>,
    pub dynamic_dids: HashMap<u16, Vec<u8>>,
    pub io_states: HashMap<u16, Vec<u8>>,
    pub memory: Vec<u8>,
    pub dtcs: Vec<[u8; 4]>,
    pub transfer_active: Option<u8>, // Some(0x34=download, 0x35=upload, 0x38=file)
    pub transfer_bsc: u8,
    pub transfer_buf: Vec<u8>,
    pub timing_p2: u16,
    pub timing_p2_star_10ms: u16,
    pub roe_events: u8,
    // Partial incoming multi-frame assembly
    rx_expected: usize,
    rx_buf: Vec<u8>,
    rx_sn: u8,
    // Pending outgoing CFs when ECU sends multi-frame response
    pending_cfs: Vec<Vec<u8>>,
}

impl Default for VirtualUdsEcu {
    fn default() -> Self {
        let mut dids = HashMap::new();
        dids.insert(0xF186, vec![0x01]);
        dids.insert(0xF187, b"CM-VCU-2026".to_vec());
        dids.insert(0xF18A, b"CAN_MONITOR".to_vec());
        dids.insert(0xF18B, vec![0x20, 0x26, 0x12, 0x13]);
        dids.insert(0xF18C, b"SN202612130001".to_vec());
        dids.insert(0xF190, b"CANMON00000000001".to_vec()); // 17B VIN (multi-frame on CAN 2.0!)
        dids.insert(0xF191, b"HW_REV_2.0".to_vec());
        dids.insert(0xF195, b"SW_V2.3.0_CANFD".to_vec());
        dids.insert(0xF197, b"CM-EV-VCU".to_vec());
        dids.insert(0xF201, vec![0x12, 0x34]);

        let mut memory = vec![0u8; 4096];
        for (i, b) in memory.iter_mut().enumerate() {
            *b = (i & 0xFF) as u8;
        }
        Self {
            enabled: false,
            channel: 0,
            req_id: 0x7E0,
            resp_id: 0x7E8,
            is_extended: false,
            is_fd: false,
            tx_dl: 8,
            pad_byte: 0x55,
            session: 0x01,
            unlocked: false,
            authenticated: false,
            dtc_setting_on: true,
            comm_control: 0x00,
            last_seed: [0x12, 0x34, 0x56, 0x78],
            key_mask: 0xA55A_C33C,
            dids,
            dynamic_dids: HashMap::new(),
            io_states: HashMap::new(),
            memory,
            dtcs: vec![
                [0x01, 0x18, 0x00, 0x09], // P0118-00 TestFailed + Confirmed
                [0xC1, 0x00, 0x87, 0x8C], // U0100-87 Pending + Confirmed + MIL
                [0x50, 0x35, 0x1C, 0x24], // C1035-1C Pending + FailedSinceClear
            ],
            transfer_active: None,
            transfer_bsc: 1,
            transfer_buf: Vec::new(),
            timing_p2: 50,
            timing_p2_star_10ms: 500,
            roe_events: 0,
            rx_expected: 0,
            rx_buf: Vec::new(),
            rx_sn: 1,
            pending_cfs: Vec::new(),
        }
    }
}

impl VirtualUdsEcu {
    pub fn configure(&mut self, cfg: &IsoTpConfig, enabled: bool) {
        self.enabled = enabled;
        self.channel = cfg.channel;
        self.req_id = cfg.tx_id;
        self.resp_id = cfg.rx_id;
        self.is_extended = cfg.is_extended;
        self.is_fd = cfg.is_fd;
        self.tx_dl = cfg.tx_dl;
        self.pad_byte = cfg.pad_byte;
    }

    /// Feed a transmitted request frame; returns 0..N simulated ECU RX frames to inject back.
    pub fn on_tx_frame(&mut self, frame: &CanFrame) -> Vec<CanFrame> {
        if !self.enabled || frame.channel != self.channel || frame.is_extended != self.is_extended {
            return Vec::new();
        }
        // Accept both configured physical req_id and functional 0x7DF
        if frame.id != self.req_id && frame.id != 0x7DF {
            return Vec::new();
        }
        let Some(pdu) = decode_pdu(frame.payload()) else {
            return Vec::new();
        };

        let mut replies: Vec<Vec<u8>> = Vec::new();
        match pdu {
            IsoTpPdu::FlowControl { status: 0, block_size, .. } => {
                // Client granted CTS -> release pending CFs
                let count = if block_size == 0 {
                    self.pending_cfs.len()
                } else {
                    (block_size as usize).min(self.pending_cfs.len())
                };
                replies.extend(self.pending_cfs.drain(0..count));
            }
            IsoTpPdu::SingleFrame { data } => {
                if let Some(resp) = self.handle_service(&data) {
                    self.queue_response(&resp, &mut replies);
                }
            }
            IsoTpPdu::FirstFrame { total_len, data } => {
                self.rx_expected = total_len;
                self.rx_buf.clear();
                self.rx_buf.extend_from_slice(&data[..data.len().min(total_len)]);
                self.rx_sn = 1;
                replies.push(build_fc_bytes(0, 0, 0, self.is_fd, true, self.pad_byte));
            }
            IsoTpPdu::ConsecutiveFrame { sn, data } => {
                if self.rx_expected > 0 && sn == self.rx_sn {
                    let need = self.rx_expected.saturating_sub(self.rx_buf.len());
                    self.rx_buf.extend_from_slice(&data[..data.len().min(need)]);
                    self.rx_sn = (self.rx_sn + 1) & 0x0F;
                    if self.rx_buf.len() >= self.rx_expected {
                        let req = std::mem::take(&mut self.rx_buf);
                        self.rx_expected = 0;
                        if let Some(resp) = self.handle_service(&req) {
                            self.queue_response(&resp, &mut replies);
                        }
                    }
                }
            }
            _ => {}
        }

        replies
            .into_iter()
            .filter_map(|bytes| {
                let mut f = CanFrame::new(self.channel, self.resp_id, &bytes).ok()?;
                f.is_extended = self.is_extended;
                f.is_fd = self.is_fd || bytes.len() > 8;
                f.is_brs = f.is_fd;
                f.direction = FrameDirection::Rx;
                f.timestamp_us = frame.timestamp_us.saturating_add(1500);
                Some(f)
            })
            .collect()
    }

    fn queue_response(&mut self, resp: &[u8], out: &mut Vec<Vec<u8>>) {
        let max_dl = normalize_tx_dl(self.tx_dl, self.is_fd);
        let sf_max = if self.is_fd && max_dl > 8 { max_dl - 2 } else { 7 };
        if resp.len() <= sf_max {
            if let Ok(sf) = build_sf_bytes(resp, self.is_fd, self.tx_dl, true, self.pad_byte) {
                out.push(sf);
            }
        } else {
            let (ff, cfs) = build_ff_and_cfs(resp, self.is_fd, self.tx_dl, true, self.pad_byte);
            out.push(ff);
            self.pending_cfs = cfs;
        }
    }

    fn parse_alfid_addr_len(req: &[u8], alfid_idx: usize) -> Result<(usize, usize, usize), u8> {
        let alfid = *req.get(alfid_idx).ok_or(0x13u8)?;
        let addr_len = (alfid & 0x0F) as usize;
        let size_len = ((alfid >> 4) & 0x0F) as usize;
        if !(1..=4).contains(&addr_len) || !(1..=4).contains(&size_len) {
            return Err(0x31);
        }
        let needed = alfid_idx + 1 + addr_len + size_len;
        if req.len() < needed {
            return Err(0x13);
        }
        let mut addr = 0usize;
        for &b in &req[alfid_idx + 1..alfid_idx + 1 + addr_len] {
            addr = (addr << 8) | (b as usize);
        }
        let mut size = 0usize;
        for &b in &req[alfid_idx + 1 + addr_len..needed] {
            size = (size << 8) | (b as usize);
        }
        Ok((addr, size, needed))
    }

    fn handle_service(&mut self, req: &[u8]) -> Option<Vec<u8>> {
        if req.is_empty() {
            return None;
        }
        let sid = req[0];
        match sid {
            // 0x10 DiagnosticSessionControl
            0x10 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if !matches!(sub, 0x01..=0x04 | 0x40..=0x7E) {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                self.session = sub;
                self.dids.insert(0xF186, vec![sub]);
                if sub == 0x01 {
                    self.unlocked = false;
                }
                if suppress {
                    None
                } else {
                    let p2 = self.timing_p2.to_be_bytes();
                    let p2s = self.timing_p2_star_10ms.to_be_bytes();
                    Some(vec![0x50, sub, p2[0], p2[1], p2s[0], p2s[1]])
                }
            }
            // 0x11 ECUReset
            0x11 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if !matches!(sub, 0x01..=0x05 | 0x40..=0x7E) {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                self.session = 0x01;
                self.dids.insert(0xF186, vec![0x01]);
                self.unlocked = false;
                self.transfer_active = None;
                if suppress {
                    None
                } else if sub == 0x04 {
                    Some(vec![0x51, sub, 0x0A])
                } else {
                    Some(vec![0x51, sub])
                }
            }
            // 0x14 ClearDiagnosticInformation
            0x14 => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                self.dtcs.clear();
                Some(vec![0x54])
            }
            // 0x19 ReadDTCInformation (comprehensive sub-functions)
            0x19 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                let resp = match sub {
                    0x01 | 0x07 | 0x11 | 0x12 => {
                        let mask = if sub == 0x07 {
                            req.get(3).copied().unwrap_or(0xFF)
                        } else {
                            req.get(2).copied().unwrap_or(0xFF)
                        };
                        let cnt = self
                            .dtcs
                            .iter()
                            .filter(|d| (d[3] & mask) != 0)
                            .count() as u16;
                        vec![0x59, sub, 0xFF, 0x01, (cnt >> 8) as u8, cnt as u8]
                    }
                    0x02 | 0x0A | 0x0F | 0x13 | 0x15 => {
                        let mask = req.get(2).copied().unwrap_or(0xFF);
                        let mut r = vec![0x59, sub, 0xFF];
                        for dtc in &self.dtcs {
                            if matches!(sub, 0x0A | 0x15) || (dtc[3] & mask) != 0 {
                                r.extend_from_slice(dtc);
                            }
                        }
                        r
                    }
                    0x03 => {
                        let mut r = vec![0x59, 0x03];
                        for dtc in &self.dtcs {
                            r.extend_from_slice(&dtc[0..3]);
                            r.push(0x01); // snapshot record #1
                        }
                        r
                    }
                    0x04 | 0x06 | 0x10 => {
                        if req.len() < 6 {
                            return Some(vec![0x7F, sid, 0x13]);
                        }
                        let mut r = vec![0x59, sub, req[2], req[3], req[4], 0x09, req[5]];
                        if sub == 0x04 {
                            // 1 snapshot DID: 0xF186 = session
                            r.extend_from_slice(&[0x01, 0xF1, 0x86, self.session]);
                        } else {
                            // Extended data: occurrence counter = 3, aging counter = 1
                            r.extend_from_slice(&[0x03, 0x01]);
                        }
                        r
                    }
                    0x05 | 0x16 => {
                        let rec = req.get(2).copied().unwrap_or(0x01);
                        vec![0x59, sub, rec, 0x01, 0x18, 0x00, 0x09]
                    }
                    0x08 | 0x09 => {
                        let mut r = vec![0x59, sub, 0xFF];
                        for dtc in &self.dtcs {
                            r.push(0x40); // severity: check immediately
                            r.push(0x10); // functional unit
                            r.extend_from_slice(dtc);
                        }
                        r
                    }
                    0x0B..=0x0E => {
                        let mut r = vec![0x59, sub, 0xFF];
                        if let Some(first) = self.dtcs.first() {
                            r.extend_from_slice(first);
                        }
                        r
                    }
                    0x14 => {
                        let mut r = vec![0x59, 0x14];
                        for (idx, dtc) in self.dtcs.iter().enumerate() {
                            r.extend_from_slice(&dtc[0..3]);
                            r.push((32 + idx * 16) as u8); // positive FDC
                        }
                        r
                    }
                    0x17 => {
                        let mask = req.get(2).copied().unwrap_or(0xFF);
                        let mem = req.get(3).copied().unwrap_or(0x01);
                        let mut r = vec![0x59, 0x17, mem, 0xFF];
                        for dtc in &self.dtcs {
                            if (dtc[3] & mask) != 0 {
                                r.extend_from_slice(dtc);
                            }
                        }
                        r
                    }
                    0x18 | 0x19 => {
                        if req.len() < 7 {
                            return Some(vec![0x7F, sid, 0x13]);
                        }
                        vec![0x59, sub, req[6], req[2], req[3], req[4], 0x09, req[5], 0x01]
                    }
                    0x42 | 0x55 | 0x56 => {
                        let fg = req.get(2).copied().unwrap_or(0x33);
                        let mut r = vec![0x59, sub, fg, 0xFF, 0x00];
                        if let Some(first) = self.dtcs.first() {
                            r.extend_from_slice(first);
                        }
                        r
                    }
                    _ => return Some(vec![0x7F, sid, 0x12]),
                };
                if suppress { None } else { Some(resp) }
            }
            // 0x22 ReadDataByIdentifier (supports multiple DIDs + dynamic DIDs)
            0x22 => {
                if req.len() < 3 || (req.len() - 1) % 2 != 0 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let mut r = vec![0x62];
                let mut found_any = false;
                let mut i = 1;
                while i + 2 <= req.len() {
                    let did = u16::from_be_bytes([req[i], req[i + 1]]);
                    if let Some(val) = self.dids.get(&did).or_else(|| self.dynamic_dids.get(&did)) {
                        r.push(req[i]);
                        r.push(req[i + 1]);
                        r.extend_from_slice(val);
                        found_any = true;
                    }
                    i += 2;
                }
                if found_any {
                    Some(r)
                } else {
                    Some(vec![0x7F, sid, 0x31])
                }
            }
            // 0x23 ReadMemoryByAddress
            0x23 => match Self::parse_alfid_addr_len(req, 1) {
                Ok((addr, size, _)) => {
                    if size == 0 || size > 1024 || addr.saturating_add(size) > self.memory.len() {
                        return Some(vec![0x7F, sid, 0x31]);
                    }
                    let mut r = vec![0x63];
                    r.extend_from_slice(&self.memory[addr..addr + size]);
                    Some(r)
                }
                Err(nrc) => Some(vec![0x7F, sid, nrc]),
            },
            // 0x24 ReadScalingDataByIdentifier
            0x24 => {
                if req.len() < 3 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                // Unsigned 2-byte numeric (0x02) + Formula (0x90) + Unit (0xA0)
                Some(vec![0x64, req[1], req[2], 0x02, 0x90, 0x01, 0xA0, 0x07])
            }
            // 0x27 SecurityAccess (supports any odd/even level pair)
            0x27 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                if self.session == 0x01 {
                    return Some(vec![0x7F, sid, 0x7F]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if sub == 0 {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                if sub % 2 == 1 {
                    let mut r = vec![0x67, sub];
                    if self.unlocked {
                        r.extend_from_slice(&[0, 0, 0, 0]);
                    } else {
                        r.extend_from_slice(&self.last_seed);
                    }
                    if suppress { None } else { Some(r) }
                } else {
                    let expected = compute_security_key(
                        &self.last_seed,
                        SecurityAlgo::XorMask,
                        self.key_mask,
                    );
                    if req.len() >= 2 + expected.len()
                        && &req[2..2 + expected.len()] == expected.as_slice()
                    {
                        self.unlocked = true;
                        if suppress { None } else { Some(vec![0x67, sub]) }
                    } else {
                        Some(vec![0x7F, sid, 0x35])
                    }
                }
            }
            // 0x28 CommunicationControl
            0x28 => {
                if req.len() < 3 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if sub > 0x05 {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                self.comm_control = sub;
                if suppress { None } else { Some(vec![0x68, sub]) }
            }
            // 0x29 Authentication (ISO 14229-1:2020)
            0x29 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                let resp = match sub {
                    0x00 => {
                        self.authenticated = false;
                        vec![0x69, 0x00, 0x10] // DeAuthenticationSuccessful
                    }
                    0x01 | 0x02 => {
                        vec![
                            0x69, sub, 0x11, 0x00, 0x04, 0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00,
                        ]
                    }
                    0x03 | 0x06 | 0x07 => {
                        self.authenticated = true;
                        vec![0x69, sub, 0x12, 0x00, 0x00] // OwnershipVerified_AuthenticationComplete
                    }
                    0x04 => vec![0x69, 0x04, 0x13], // CertificateVerified
                    0x05 => {
                        // challengeServer = 4B
                        vec![0x69, 0x05, 0x00, 0x00, 0x04, 0xDE, 0xAD, 0xBE, 0xEF]
                    }
                    0x08 => vec![0x69, 0x08, 0x02], // APCE
                    _ => return Some(vec![0x7F, sid, 0x12]),
                };
                if suppress { None } else { Some(resp) }
            }
            // 0x2A ReadDataByPeriodicIdentifier
            0x2A => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                if !matches!(req[1], 0x01..=0x04) {
                    return Some(vec![0x7F, sid, 0x31]);
                }
                Some(vec![0x6A])
            }
            // 0x2C DynamicallyDefineDataIdentifier
            0x2C => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                let resp = match sub {
                    0x01 => {
                        if req.len() < 8 {
                            return Some(vec![0x7F, sid, 0x13]);
                        }
                        let target = u16::from_be_bytes([req[2], req[3]]);
                        let src_did = u16::from_be_bytes([req[4], req[5]]);
                        let pos = (req[6] as usize).saturating_sub(1);
                        let sz = req[7] as usize;
                        let mut val = Vec::new();
                        if let Some(src) = self.dids.get(&src_did) {
                            let end = (pos + sz).min(src.len());
                            if pos < end {
                                val.extend_from_slice(&src[pos..end]);
                            }
                        }
                        if val.is_empty() {
                            val.resize(sz.clamp(1, 32), 0xAA);
                        }
                        self.dynamic_dids.insert(target, val);
                        vec![0x6C, 0x01, req[2], req[3]]
                    }
                    0x02 => {
                        if req.len() < 6 {
                            return Some(vec![0x7F, sid, 0x13]);
                        }
                        let target = u16::from_be_bytes([req[2], req[3]]);
                        match Self::parse_alfid_addr_len(req, 4) {
                            Ok((addr, size, _)) => {
                                let end = addr.saturating_add(size).min(self.memory.len());
                                let data = if addr < end {
                                    self.memory[addr..end].to_vec()
                                } else {
                                    vec![0x00; size.clamp(1, 32)]
                                };
                                self.dynamic_dids.insert(target, data);
                                vec![0x6C, 0x02, req[2], req[3]]
                            }
                            Err(nrc) => return Some(vec![0x7F, sid, nrc]),
                        }
                    }
                    0x03 => {
                        if req.len() >= 4 {
                            let target = u16::from_be_bytes([req[2], req[3]]);
                            self.dynamic_dids.remove(&target);
                            vec![0x6C, 0x03, req[2], req[3]]
                        } else {
                            self.dynamic_dids.clear();
                            vec![0x6C, 0x03]
                        }
                    }
                    _ => return Some(vec![0x7F, sid, 0x12]),
                };
                if suppress { None } else { Some(resp) }
            }
            // 0x2E WriteDataByIdentifier
            0x2E => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                if !self.unlocked {
                    return Some(vec![0x7F, sid, 0x33]);
                }
                let did = u16::from_be_bytes([req[1], req[2]]);
                self.dids.insert(did, req[3..].to_vec());
                Some(vec![0x6E, req[1], req[2]])
            }
            // 0x2F InputOutputControlByIdentifier
            0x2F => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let did = u16::from_be_bytes([req[1], req[2]]);
                let ctrl = req[3];
                if ctrl > 0x03 {
                    return Some(vec![0x7F, sid, 0x31]);
                }
                let state = match ctrl {
                    0x00 => {
                        self.io_states.remove(&did);
                        vec![0x00]
                    }
                    0x01 => {
                        self.io_states.insert(did, vec![0x00]);
                        vec![0x00]
                    }
                    0x02 => self.io_states.get(&did).cloned().unwrap_or_else(|| vec![0x01]),
                    0x03 => {
                        let st = if req.len() > 4 {
                            req[4..].to_vec()
                        } else {
                            vec![0x01]
                        };
                        self.io_states.insert(did, st.clone());
                        st
                    }
                    _ => vec![0x00],
                };
                let mut r = vec![0x6F, req[1], req[2], ctrl];
                r.extend_from_slice(&state);
                Some(r)
            }
            // 0x31 RoutineControl
            0x31 => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if !matches!(sub, 0x01..=0x03) {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                if suppress {
                    None
                } else {
                    Some(vec![0x71, sub, req[2], req[3], 0x00])
                }
            }
            // 0x34 RequestDownload
            0x34 => {
                if req.len() < 5 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                match Self::parse_alfid_addr_len(req, 2) {
                    Ok((_, _, _)) => {
                        self.transfer_active = Some(0x34);
                        self.transfer_bsc = 1;
                        self.transfer_buf.clear();
                        // lengthFormatIdentifier=0x20 (2 bytes), maxNumberOfBlockLength=0x0402 (1026B)
                        Some(vec![0x74, 0x20, 0x04, 0x02])
                    }
                    Err(nrc) => Some(vec![0x7F, sid, nrc]),
                }
            }
            // 0x35 RequestUpload
            0x35 => {
                if req.len() < 5 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                match Self::parse_alfid_addr_len(req, 2) {
                    Ok((_, _, _)) => {
                        self.transfer_active = Some(0x35);
                        self.transfer_bsc = 1;
                        Some(vec![0x75, 0x20, 0x04, 0x02])
                    }
                    Err(nrc) => Some(vec![0x7F, sid, nrc]),
                }
            }
            // 0x36 TransferData
            0x36 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let Some(mode) = self.transfer_active else {
                    return Some(vec![0x7F, sid, 0x24]); // requestSequenceError
                };
                let bsc = req[1];
                if bsc != self.transfer_bsc {
                    return Some(vec![0x7F, sid, 0x73]); // wrongBlockSequenceCounter
                }
                self.transfer_bsc = self.transfer_bsc.wrapping_add(1);
                if mode == 0x35 {
                    // Upload: return simulated 16B block
                    let mut r = vec![0x76, bsc];
                    r.extend_from_slice(&self.memory[0..16]);
                    Some(r)
                } else {
                    if self.transfer_buf.len() < 2 * 1024 * 1024 {
                        self.transfer_buf.extend_from_slice(&req[2..]);
                    }
                    Some(vec![0x76, bsc])
                }
            }
            // 0x37 RequestTransferExit
            0x37 => {
                if self.transfer_active.is_none() {
                    return Some(vec![0x7F, sid, 0x24]);
                }
                self.transfer_active = None;
                Some(vec![0x77, 0x00])
            }
            // 0x38 RequestFileTransfer
            0x38 => {
                if req.len() < 4 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let mode = req[1];
                if !matches!(mode, 0x01..=0x06) {
                    return Some(vec![0x7F, sid, 0x31]);
                }
                match mode {
                    0x02 => Some(vec![0x78, 0x02]), // DeleteFile
                    0x01 | 0x03 | 0x06 => {
                        self.transfer_active = Some(0x38);
                        self.transfer_bsc = 1;
                        // mode, lfi=0x02 (2B maxBlockLen), maxBlockLen=0x0402, dfi=0x00
                        Some(vec![0x78, mode, 0x02, 0x04, 0x02, 0x00])
                    }
                    0x04 | 0x05 => {
                        self.transfer_active = Some(0x35);
                        self.transfer_bsc = 1;
                        // mode, lfi=0x02, maxBlockLen=0x0402, dfi=0x00, fileSizeLen=0x02, uncomp=0x0040, comp=0x0040
                        Some(vec![
                            0x78, mode, 0x02, 0x04, 0x02, 0x00, 0x02, 0x00, 0x40, 0x00, 0x40,
                        ])
                    }
                    _ => Some(vec![0x7F, sid, 0x31]),
                }
            }
            // 0x3D WriteMemoryByAddress
            0x3D => match Self::parse_alfid_addr_len(req, 1) {
                Ok((addr, size, data_start)) => {
                    if size == 0
                        || addr.saturating_add(size) > self.memory.len()
                        || req.len() < data_start + size
                    {
                        return Some(vec![0x7F, sid, 0x13]);
                    }
                    self.memory[addr..addr + size].copy_from_slice(&req[data_start..data_start + size]);
                    let mut r = vec![0x7D];
                    r.extend_from_slice(&req[1..data_start]);
                    Some(r)
                }
                Err(nrc) => Some(vec![0x7F, sid, nrc]),
            },
            // 0x3E TesterPresent
            0x3E => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                if suppress { None } else { Some(vec![0x7E, req[1] & 0x7F]) }
            }
            // 0x83 AccessTimingParameter
            0x83 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                let resp = match sub {
                    0x01 | 0x03 => {
                        let p2 = self.timing_p2.to_be_bytes();
                        let p2s = self.timing_p2_star_10ms.to_be_bytes();
                        vec![0xC3, sub, p2[0], p2[1], p2s[0], p2s[1]]
                    }
                    0x02 => {
                        self.timing_p2 = 50;
                        self.timing_p2_star_10ms = 500;
                        vec![0xC3, 0x02]
                    }
                    0x04 => {
                        if req.len() >= 6 {
                            self.timing_p2 = u16::from_be_bytes([req[2], req[3]]);
                            self.timing_p2_star_10ms = u16::from_be_bytes([req[4], req[5]]);
                        }
                        vec![0xC3, 0x04]
                    }
                    _ => return Some(vec![0x7F, sid, 0x12]),
                };
                if suppress { None } else { Some(resp) }
            }
            // 0x84 SecuredDataTransmission
            0x84 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let mut r = vec![0xC4];
                r.extend_from_slice(&req[1..]);
                Some(r)
            }
            // 0x85 ControlDTCSetting
            0x85 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if !matches!(sub, 0x01 | 0x02) {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                self.dtc_setting_on = sub == 0x01;
                if suppress { None } else { Some(vec![0xC5, sub]) }
            }
            // 0x86 ResponseOnEvent
            0x86 => {
                if req.len() < 3 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                let win = req[2];
                match sub & 0x3F {
                    0x00 | 0x06 => self.roe_events = 0,
                    0x01..=0x03 | 0x07 => self.roe_events = self.roe_events.saturating_add(1),
                    _ => {}
                }
                if suppress {
                    None
                } else {
                    Some(vec![0xC6, sub, self.roe_events, win])
                }
            }
            // 0x87 LinkControl
            0x87 => {
                if req.len() < 2 {
                    return Some(vec![0x7F, sid, 0x13]);
                }
                let suppress = (req[1] & 0x80) != 0;
                let sub = req[1] & 0x7F;
                if !matches!(sub, 0x01..=0x03) {
                    return Some(vec![0x7F, sid, 0x12]);
                }
                if suppress { None } else { Some(vec![0xC7, sub]) }
            }
            _ => Some(vec![0x7F, sid, 0x11]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn isotp_classic_8b_and_canfd_64b_roundtrip_via_virtual_ecu() {
        let mut ecu = VirtualUdsEcu::default();
        let cfg_classic = IsoTpConfig {
            channel: 0,
            tx_id: 0x7E0,
            rx_id: 0x7E8,
            is_fd: false,
            tx_dl: 8,
            ..Default::default()
        };
        ecu.configure(&cfg_classic, true);

        // 1) Read 17B VIN (forces FF -> FC -> CF multi-frame on Classic 8B CAN!)
        let (tx_back, rx_back) = mpsc::channel();
        let res = exchange_uds(&cfg_classic, &[0x22, 0xF1, 0x90], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(res.ok && res.is_positive);
        assert_eq!(res.ascii_preview.as_deref(), Some("CANMON00000000001"));
        assert!(res.rx_frames >= 3, "17B VIN must be multi-frame on 8B CAN");

        // 2) Read DTCs (0x19 0x02 0xFF)
        let res_dtc = exchange_uds(&cfg_classic, &[0x19, 0x02, 0xFF], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(res_dtc.is_positive);
        assert_eq!(res_dtc.dtcs.len(), 3);
        assert_eq!(res_dtc.dtcs[0].code, "P0118-00");
        assert_eq!(res_dtc.dtcs[1].code, "U0100-87");

        // 3) Security Access 0x27 in Extended Session + Write DID 40B over CAN-FD 64B!
        let cfg_fd = IsoTpConfig {
            is_fd: true,
            is_brs: true,
            tx_dl: 64,
            ..cfg_classic
        };
        ecu.configure(&cfg_fd, true);

        let r10 = exchange_uds(&cfg_fd, &[0x10, 0x03], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(r10.is_positive);

        let r27_seed = exchange_uds(&cfg_fd, &[0x27, 0x01], &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        let key = compute_security_key(&r27_seed.resp_data[2..], SecurityAlgo::XorMask, 0xA55A_C33C);
        let mut req_key = vec![0x27, 0x02];
        req_key.extend_from_slice(&key);
        let r27_ok = exchange_uds(&cfg_fd, &req_key, &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(r27_ok.is_positive);

        // Write 32B DID in a single CAN-FD SF (2-byte escape PCI 0x00, 35)
        let mut write_req = vec![0x2E, 0x12, 0x34];
        write_req.extend_from_slice(b"CANFD_64B_SINGLE_FRAME_PAYLOAD!!");
        let r2e = exchange_uds(&cfg_fd, &write_req, &rx_back, |f| {
            for r in ecu.on_tx_frame(&f) {
                let _ = tx_back.send(r);
            }
            Ok(())
        });
        assert!(r2e.is_positive);
        assert_eq!(r2e.tx_frames, 1, "35B payload must fit in 1 CAN-FD 64B Single Frame");
    }

    #[test]
    fn isotp_handles_nrc78_response_pending_and_32bit_ff() {
        let big_payload = vec![0xAB; 5000];
        let (ff, cfs) = build_ff_and_cfs(&big_payload, true, 64, true, 0x55);
        assert_eq!(ff[0], 0x10);
        assert_eq!(ff[1], 0x00);
        assert_eq!(u32::from_be_bytes([ff[2], ff[3], ff[4], ff[5]]), 5000);
        let decoded = decode_pdu(&ff).unwrap();
        assert_eq!(
            decoded,
            IsoTpPdu::FirstFrame {
                total_len: 5000,
                data: vec![0xAB; 58]
            }
        );
        assert!(!cfs.is_empty());

        // Test NRC 0x78 followed by positive response
        let cfg = IsoTpConfig::default();
        let (tx, rx) = mpsc::channel();
        let res = exchange_uds(&cfg, &[0x31, 0x01, 0xFF, 0x00], &rx, |_| {
            let mut f1 = CanFrame::new(0, 0x7E8, &[0x03, 0x7F, 0x31, 0x78, 0x55, 0x55, 0x55, 0x55]).unwrap();
            f1.direction = FrameDirection::Rx;
            let mut f2 = CanFrame::new(0, 0x7E8, &[0x04, 0x71, 0x01, 0xFF, 0x00, 0x55, 0x55, 0x55]).unwrap();
            f2.direction = FrameDirection::Rx;
            tx.send(f1).unwrap();
            tx.send(f2).unwrap();
            Ok(())
        });
        assert!(res.ok && res.is_positive);
        assert_eq!(res.resp_data, vec![0x71, 0x01, 0xFF, 0x00]);
    }

    #[test]
    fn all_27_iso14229_services_roundtrip_via_virtual_ecu() {
        let mut ecu = VirtualUdsEcu::default();
        let cfg = IsoTpConfig {
            is_fd: true,
            is_brs: true,
            tx_dl: 64,
            ..Default::default()
        };
        ecu.configure(&cfg, true);

        let mut run = |payload: &[u8]| -> UdsExchangeResultDto {
            let (tx, rx) = mpsc::channel();
            exchange_uds(&cfg, payload, &rx, |f| {
                for r in ecu.on_tx_frame(&f) {
                    let _ = tx.send(r);
                }
                Ok(())
            })
        };

        // 0x10 DiagnosticSessionControl -> Extended
        assert!(run(&[0x10, 0x03]).is_positive);
        // 0x27 SecurityAccess (level 0x03/0x04)
        let seed_r = run(&[0x27, 0x03]);
        assert!(seed_r.is_positive);
        let key = compute_security_key(&seed_r.resp_data[2..], SecurityAlgo::XorMask, 0xA55A_C33C);
        let mut key_req = vec![0x27, 0x04];
        key_req.extend_from_slice(&key);
        assert!(run(&key_req).is_positive);

        // 0x28 CommunicationControl, 0x29 Authentication, 0x3E TesterPresent,
        // 0x83 AccessTimingParameter, 0x84 SecuredDataTransmission, 0x85 ControlDTCSetting,
        // 0x86 ResponseOnEvent, 0x87 LinkControl
        assert!(run(&[0x28, 0x03, 0x01]).is_positive);
        assert!(run(&[0x29, 0x08]).is_positive);
        assert!(run(&[0x3E, 0x00]).is_positive);
        assert!(run(&[0x83, 0x03]).is_positive);
        assert!(run(&[0x84, 0x01, 0x02, 0x03]).is_positive);
        assert!(run(&[0x85, 0x02]).is_positive);
        assert!(run(&[0x86, 0x01, 0x02, 0x08, 0x19, 0x02, 0xFF]).is_positive);
        assert!(run(&[0x87, 0x01, 0x12]).is_positive);

        // 0x22 multi-DID, 0x24 Scaling, 0x2A Periodic, 0x2C DynamicDID + 0x22 read back,
        // 0x2E WriteDID, 0x3D WriteMemory + 0x23 ReadMemory roundtrip
        assert!(run(&[0x22, 0xF1, 0x90, 0xF1, 0x87]).is_positive);
        assert!(run(&[0x24, 0xF2, 0x01]).is_positive);
        assert!(run(&[0x2A, 0x01, 0x01]).is_positive);
        assert!(run(&[0x2C, 0x01, 0xF3, 0x01, 0xF1, 0x8A, 0x01, 0x04]).is_positive);
        assert_eq!(run(&[0x22, 0xF3, 0x01]).ascii_preview.as_deref(), Some("CAN_"));
        assert!(run(&[0x2E, 0x12, 0x34, 0xDE, 0xAD]).is_positive);
        assert!(run(&[0x3D, 0x12, 0x00, 0x10, 0x04, 0xAA, 0xBB, 0xCC, 0xDD]).is_positive);
        let mem_r = run(&[0x23, 0x12, 0x00, 0x10, 0x04]);
        assert_eq!(&mem_r.resp_data[1..], &[0xAA, 0xBB, 0xCC, 0xDD]);

        // 0x19 multiple sub-functions + 0x14 ClearDTC
        assert!(run(&[0x19, 0x01, 0xFF]).is_positive);
        assert_eq!(run(&[0x19, 0x02, 0xFF]).dtcs.len(), 3);
        assert_eq!(run(&[0x19, 0x03]).dtcs.len(), 3);
        assert!(run(&[0x19, 0x04, 0x01, 0x18, 0x00, 0xFF]).is_positive);
        assert!(run(&[0x19, 0x06, 0x01, 0x18, 0x00, 0xFF]).is_positive);
        assert_eq!(run(&[0x19, 0x08, 0xFF, 0xFF]).dtcs.len(), 3);
        assert_eq!(run(&[0x19, 0x14]).dtcs.len(), 3);
        assert!(run(&[0x14, 0xFF, 0xFF, 0xFF]).is_positive);
        assert_eq!(run(&[0x19, 0x02, 0xFF]).dtcs.len(), 0);

        // 0x2F IOControl, 0x31 RoutineControl
        assert!(run(&[0x2F, 0x01, 0x02, 0x03, 0xFF]).is_positive);
        assert!(run(&[0x31, 0x01, 0xFF, 0x00]).is_positive);

        // 0x34 RequestDownload -> 0x36 TransferData -> 0x37 RequestTransferExit
        let dl = run(&[0x34, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10]);
        assert!(dl.is_positive && dl.summary.contains("1026"));
        assert!(run(&[0x36, 0x01, 0x01, 0x02, 0x03, 0x04]).is_positive);
        assert!(run(&[0x37]).is_positive);

        // 0x35 RequestUpload -> 0x36 -> 0x37
        assert!(run(&[0x35, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10]).is_positive);
        assert!(run(&[0x36, 0x01]).is_positive);
        assert!(run(&[0x37]).is_positive);

        // 0x38 RequestFileTransfer (AddFile "/app.bin")
        let mut f_req = vec![0x38, 0x01, 0x00, 0x08];
        f_req.extend_from_slice(b"/app.bin");
        f_req.extend_from_slice(&[0x00, 0x02, 0x01, 0x00, 0x01, 0x00]);
        assert!(run(&f_req).is_positive);

        // 0x11 ECUReset (at end since it resets session)
        assert!(run(&[0x11, 0x01]).is_positive);
    }
}
