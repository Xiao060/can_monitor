//! Pure-Rust cross-platform native USB HID driver for Armfly H7-TOOL CAN / CAN-FD analyzer
//! (`VID 0xC251`, `PID 0xF00A`, interface `"H7-TOOL HID Communication"`, 1024-byte HID reports).
//!
//! Zero external `.so`/`.dll` dependencies and zero Wine/shim requirements:
//! - Linux: direct `/dev/hidrawX` (`poll` + `read`/`write`, matching USB interface #2 /
//!   `"H7-TOOL HID Communication"`).
//! - Windows: built-in `setupapi.dll` + `hid.dll` + `kernel32.dll` (`CreateFileW` + `OVERLAPPED`
//!   `ReadFile`/`WriteFile`, matching `VID 0xC251, PID 0xF00A` with 1025-byte HID report caps).
//!
//! Wire protocol (verified against `h7toolPC.exe` V2.3.3 and live H7-TOOL V2.33 hardware):
//! - Transport: raw Modbus RTU packets (standard CRC-16/MODBUS `0xA001`, LE wire order) chunked
//!   into 1024-byte USB HID Interrupt OUT/IN reports (prepended with 1-byte Report ID `0x00` on TX,
//!   zero-padded to 1024 bytes).
//! - Config registers (`FC 0x10` at `0x0330..=0x0340`, 17 regs) + commit (`FC 0x06` `0x0350 = 1`)
//!   + enter/exit CAN monitor (`FC 0x06` `0xFF7F = 0x000D` / `0x0005`).
//! - RX stream polling (`FC 0x61`, channel `0x0003`, counter reset `0x0103`): returns
//!   `[rx_cnt: u32 BE][tx_cnt: u32 BE][ASCII CAN log lines...]`.
//! - Frame TX (`FC 0x64`, subcmd `0x0001`): executes batched `can_bus("send", id_type, rtr, id, data)`
//!   Lua snippets with automatic 10 ms Lua VM pacing and live Classic/CAN-FD format switching.
//! - Hardware error counters & bus state (`FC 0x03` at `0x0400`, 6 regs): `regs[2..4]` = STM32H7
//!   `FDCAN->ECR` (TEC/REC), `regs[4..6]` = `FDCAN->PSR` (Normal/Warning/Passive/Bus-Off).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use can_monitor_core::{BusState, CanFrame, DeviceKind, FrameDirection};

pub const H7TOOL_PREFIX: &str = "h7tool://";
pub const H7TOOL_USB_VID: u16 = 0xC251;
pub const H7TOOL_USB_PID: u16 = 0xF00A;

const HID_REPORT_PAYLOAD_LEN: usize = 1024;
const MODBUS_ADDR: u8 = 0x01;

const FC_READ_HOLDING_REGS: u8 = 0x03;
const FC_WRITE_SINGLE_REG: u8 = 0x06;
const FC_WRITE_MULTI_REGS: u8 = 0x10;
const FC_STREAM_POLL: u8 = 0x61;
const FC_LUA_EXEC: u8 = 0x64;

const REG_CAN_CFG_BASE: u16 = 0x0330;
const REG_CAN_CFG_APPLY: u16 = 0x0350;
const REG_CAN_STATUS_BASE: u16 = 0x0400;
const REG_SYS_INFO_BASE: u16 = 0xFF00;
const REG_MODE_CTRL: u16 = 0xFF7F;

const MODE_EXIT_CAN: u16 = 0x0005;
const MODE_ENTER_CAN: u16 = 0x000D;

const STREAM_CH_CAN: u16 = 0x0003;
const STREAM_CH_CAN_RESET: u16 = 0x0103;
const STREAM_MAX_RX_BYTES: u32 = 0x1000;

const LUA_SUBCMD_EXEC_STR: u16 = 0x0001;
/// Short settle gap after H7-TOOL's `0x61` stream confirms all `Tx` echoes of the previous
/// `0x64` Lua batch, ensuring the RTX5 Lua task cleanly returns before accepting the next script.
const LUA_POST_DONE_GAP: Duration = Duration::from_millis(3);
/// Safety fallback timeout if a batch never produces `Tx` echoes (e.g. open/un-ACKed CAN bus
/// or Bus-Off), preventing the TX queue from stalling indefinitely.
const LUA_INFLIGHT_TIMEOUT: Duration = Duration::from_millis(200);
/// Brief micro-batching window so back-to-back multi-frame bursts (such as ISO-TP CF blocks)
/// coalesce into a single `0x64` Lua script instead of splitting 1 + (N-1).
const TX_COALESCE_WINDOW: Duration = Duration::from_millis(1);
/// Keep each batched Lua script safely inside one 1024-byte HID report (16-byte `0x64` header +
/// 2-byte CRC + NUL terminator => max 1005 bytes).
const LUA_BATCH_MAX_BYTES: usize = 920;

const STATUS_POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_LINE_BUF_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct H7ToolDeviceInfo {
    pub port_name: String,
    pub label: String,
    pub model: String,
    pub firmware: String,
    pub serial: Option<String>,
    pub vid: u16,
    pub pid: u16,
    pub kind: DeviceKind,
    pub channel_count: u8,
    pub supports_fd: bool,
    pub hid_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H7ToolEvent {
    Frame(CanFrame),
    BusStatus {
        channel: u8,
        bus_state: BusState,
        tec: u8,
        rec: u8,
    },
}

/// STM32H750 FDCAN bit timing register set written to Modbus `0x0330..=0x0340`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct H7FdCanTiming {
    /// `0` = 20 MHz, `1` = 40 MHz, `2` = 80 MHz
    pub clock_index: u16,
    pub clock_hz: u32,
    pub nom_prescaler: u16,
    pub nom_sjw: u16,
    pub nom_ts1: u16,
    pub nom_ts2: u16,
    pub data_prescaler: u16,
    pub data_sjw: u16,
    pub data_ts1: u16,
    pub data_ts2: u16,
}

impl H7FdCanTiming {
    pub fn actual_arb_bps(&self) -> f64 {
        let tq = 1 + self.nom_ts1 as u32 + self.nom_ts2 as u32;
        self.clock_hz as f64 / (self.nom_prescaler as f64 * tq as f64)
    }

    pub fn actual_data_bps(&self) -> f64 {
        let tq = 1 + self.data_ts1 as u32 + self.data_ts2 as u32;
        self.clock_hz as f64 / (self.data_prescaler as f64 * tq as f64)
    }

    pub fn arb_sample_point_pct(&self) -> f64 {
        let tq = 1 + self.nom_ts1 as u32 + self.nom_ts2 as u32;
        100.0 * (1 + self.nom_ts1 as u32) as f64 / tq as f64
    }

    pub fn data_sample_point_pct(&self) -> f64 {
        let tq = 1 + self.data_ts1 as u32 + self.data_ts2 as u32;
        100.0 * (1 + self.data_ts1 as u32) as f64 / tq as f64
    }

    /// Encodes the 17 H7-TOOL CAN config registers (`0x0330..=0x0340`).
    ///
    /// `frame_format`: `0` = Classic CAN, `1` = CAN-FD (no BRS), `2` = CAN-FD + BRS.
    pub fn to_modbus_regs(&self, frame_format: u16, enable_timestamp: bool) -> [u16; 17] {
        [
            frame_format.min(2),                  // 0x0330 FrameFormat
            0,                                    // 0x0331 Baud1: 0 = use advanced timing
            0,                                    // 0x0332 Baud2: 0 = use advanced timing
            7,                                    // 0x0333 DataLenMax: 7 = 64 bytes
            0,                                    // 0x0334 ToolFont: 0 = 12px
            if enable_timestamp { 1 } else { 0 }, // 0x0335 TimeStamp
            self.nom_sjw,                         // 0x0336 Nominal SJW
            self.nom_ts1,                         // 0x0337 Nominal TS1
            self.nom_ts2,                         // 0x0338 Nominal TS2
            self.data_sjw,                        // 0x0339 Data SJW
            self.data_ts1,                        // 0x033A Data TS1
            self.data_ts2,                        // 0x033B Data TS2
            self.nom_prescaler,                   // 0x033C Nominal Prescaler (BRR)
            self.data_prescaler,                  // 0x033D Data Prescaler (BRR)
            1,                                    // 0x033E PC monitor stream enable (must be 1)
            self.clock_index,                     // 0x033F CAN clock: 0=20M, 1=40M, 2=80M
            0,                                    // 0x0340 SendTimeout: 0 = HW auto-retransmit ON
        ]
    }
}

#[derive(Debug, Clone, Copy)]
struct PhaseCandidate {
    prescaler: u16,
    sjw: u16,
    ts1: u16,
    ts2: u16,
    score: f64,
}

fn solve_phase(
    clock_hz: u32,
    target_bps: u32,
    target_sp_pct: f64,
    max_presc: u16,
    min_ts1: u16,
    max_ts1: u16,
    min_ts2: u16,
    max_ts2: u16,
    max_sjw: u16,
    preferred_tq_min: u32,
    preferred_tq_max: u32,
) -> Option<PhaseCandidate> {
    if target_bps == 0 {
        return None;
    }
    let mut best: Option<PhaseCandidate> = None;
    let max_tq = (1 + max_ts1 as u32 + max_ts2 as u32).min(256);
    let min_tq = 1 + min_ts1 as u32 + min_ts2 as u32;

    for presc in 1..=max_presc {
        let denom = presc as u64 * target_bps as u64;
        if denom == 0 {
            continue;
        }
        let approx_tq = ((clock_hz as u64 + denom / 2) / denom) as u32;
        if approx_tq < min_tq || approx_tq > max_tq {
            continue;
        }
        // Try approx_tq and immediate neighbors in case rounding helps exactness.
        for tq in approx_tq.saturating_sub(1).max(min_tq)..=(approx_tq + 1).min(max_tq) {
            let actual_bps = clock_hz as f64 / (presc as f64 * tq as f64);
            let baud_err = (actual_bps - target_bps as f64).abs() / target_bps as f64;
            if baud_err > 0.01 {
                continue;
            }
            let ideal_ts1 = ((tq as f64 * target_sp_pct / 100.0).round() as i32 - 1)
                .clamp(min_ts1 as i32, max_ts1 as i32) as u16;
            for delta in -1i32..=1i32 {
                let ts1_i = ideal_ts1 as i32 + delta;
                if ts1_i < min_ts1 as i32 || ts1_i > max_ts1 as i32 {
                    continue;
                }
                let ts1 = ts1_i as u16;
                let ts2_i = tq as i32 - 1 - ts1_i;
                if ts2_i < min_ts2 as i32 || ts2_i > max_ts2 as i32 {
                    continue;
                }
                let ts2 = ts2_i as u16;
                let sp = 100.0 * (1 + ts1 as u32) as f64 / tq as f64;
                let sp_err = (sp - target_sp_pct).abs() / 100.0;
                // Prefer moderate TQ counts (e.g. 16..40) and small prescaler for jitter margin.
                let tq_penalty = if tq < preferred_tq_min {
                    (preferred_tq_min - tq) as f64 * 0.002
                } else if tq > preferred_tq_max {
                    (tq - preferred_tq_max) as f64 * 0.0005
                } else {
                    0.0
                };
                let presc_penalty = (presc as f64) * 1e-5;
                let score = baud_err * 1000.0 + sp_err + tq_penalty + presc_penalty;
                let sjw = (ts2 / 2).clamp(1, ts2.min(max_sjw));
                let cand = PhaseCandidate {
                    prescaler: presc,
                    sjw,
                    ts1,
                    ts2,
                    score,
                };
                if best.is_none_or(|b| cand.score < b.score) {
                    best = Some(cand);
                }
            }
        }
    }
    best
}

/// Solves STM32H750 FDCAN nominal + data timing across H7-TOOL's 20/40/80 MHz clocks.
pub fn solve_h7_fdcan_timing(arb_kbps: u32, data_kbps: u32) -> Result<H7FdCanTiming, String> {
    let arb_bps = arb_kbps.saturating_mul(1000);
    let data_bps = data_kbps.max(arb_kbps).saturating_mul(1000);
    if arb_bps == 0 {
        return Err("无效的 CAN 仲裁域波特率".into());
    }

    let arb_sp = if arb_kbps >= 800 { 80.0 } else { 80.0 };
    let data_sp = if data_kbps >= 4000 { 75.0 } else { 80.0 };

    // Try 40 MHz, 80 MHz, 20 MHz; pick best combined score (exact baudrate dominates).
    let clocks: [(u16, u32, f64); 3] = [
        (1, 40_000_000, 0.0),
        (2, 80_000_000, 0.0005),
        (0, 20_000_000, 0.001),
    ];

    let mut best: Option<(f64, H7FdCanTiming)> = None;
    for (clk_idx, clk_hz, clk_bias) in clocks {
        let Some(nom) = solve_phase(clk_hz, arb_bps, arb_sp, 512, 2, 255, 2, 127, 30, 16, 40)
        else {
            continue;
        };
        let Some(dat) = solve_phase(clk_hz, data_bps, data_sp, 32, 1, 32, 1, 16, 16, 10, 25) else {
            continue;
        };
        let combined = nom.score + dat.score + clk_bias;
        let timing = H7FdCanTiming {
            clock_index: clk_idx,
            clock_hz: clk_hz,
            nom_prescaler: nom.prescaler,
            nom_sjw: nom.sjw,
            nom_ts1: nom.ts1,
            nom_ts2: nom.ts2,
            data_prescaler: dat.prescaler,
            data_sjw: dat.sjw,
            data_ts1: dat.ts1,
            data_ts2: dat.ts2,
        };
        if best.is_none_or(|(b, _)| combined < b) {
            best = Some((combined, timing));
        }
    }

    best.map(|(_, t)| t).ok_or_else(|| {
        format!("无法为 H7-TOOL (20/40/80MHz FDCAN) 求解波特率 {arb_kbps}k/{data_kbps}k")
    })
}

/// Standard Modbus RTU CRC-16 (poly `0xA001`, init `0xFFFF`), returned as `[lo, hi]`.
pub fn crc16_modbus(data: &[u8]) -> [u8; 2] {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc.to_le_bytes()
}

pub fn verify_modbus_crc(frame: &[u8]) -> bool {
    if frame.len() < 4 {
        return false;
    }
    let expected = crc16_modbus(&frame[..frame.len() - 2]);
    frame[frame.len() - 2] == expected[0] && frame[frame.len() - 1] == expected[1]
}

fn append_crc(mut payload: Vec<u8>) -> Vec<u8> {
    let crc = crc16_modbus(&payload);
    payload.extend_from_slice(&crc);
    payload
}

pub fn build_read_holding_regs_req(start_reg: u16, count: u16) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(8);
    pkt.push(MODBUS_ADDR);
    pkt.push(FC_READ_HOLDING_REGS);
    pkt.extend_from_slice(&start_reg.to_be_bytes());
    pkt.extend_from_slice(&count.to_be_bytes());
    append_crc(pkt)
}

pub fn build_write_single_reg_req(reg: u16, val: u16) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(8);
    pkt.push(MODBUS_ADDR);
    pkt.push(FC_WRITE_SINGLE_REG);
    pkt.extend_from_slice(&reg.to_be_bytes());
    pkt.extend_from_slice(&val.to_be_bytes());
    append_crc(pkt)
}

pub fn build_write_multi_regs_req(start_reg: u16, regs: &[u16]) -> Vec<u8> {
    let byte_cnt = (regs.len() * 2) as u8;
    let mut pkt = Vec::with_capacity(9 + byte_cnt as usize);
    pkt.push(MODBUS_ADDR);
    pkt.push(FC_WRITE_MULTI_REGS);
    pkt.extend_from_slice(&start_reg.to_be_bytes());
    pkt.extend_from_slice(&(regs.len() as u16).to_be_bytes());
    pkt.push(byte_cnt);
    for &r in regs {
        pkt.extend_from_slice(&r.to_be_bytes());
    }
    append_crc(pkt)
}

pub fn build_stream_poll_req(subcmd: u16, max_rx: u32) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(16);
    pkt.push(MODBUS_ADDR);
    pkt.push(FC_STREAM_POLL);
    pkt.extend_from_slice(&subcmd.to_be_bytes());
    pkt.extend_from_slice(&max_rx.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes()); // param2 (unused for CAN)
    pkt.extend_from_slice(&0u32.to_be_bytes()); // tx_len = 0
    append_crc(pkt)
}

pub fn build_lua_exec_req(lua_code: &str) -> Vec<u8> {
    let raw_len = (lua_code.len() + 1) as u32; // includes NUL terminator
    let mut pkt = Vec::with_capacity(18 + raw_len as usize);
    pkt.push(MODBUS_ADDR);
    pkt.push(FC_LUA_EXEC);
    pkt.extend_from_slice(&LUA_SUBCMD_EXEC_STR.to_be_bytes());
    pkt.extend_from_slice(&raw_len.to_be_bytes()); // total_len
    pkt.extend_from_slice(&0u32.to_be_bytes()); // offset
    pkt.extend_from_slice(&raw_len.to_be_bytes()); // chunk_len
    pkt.extend_from_slice(lua_code.as_bytes());
    pkt.push(0); // NUL terminator
    append_crc(pkt)
}

/// Formats one `CanFrame` as an H7-TOOL Lua `can_bus("send", ...)` statement.
pub fn format_lua_can_send(frame: &CanFrame) -> String {
    let id_type: u8 = if frame.is_extended { 1 } else { 0 };
    let frame_type: u8 = if frame.is_remote && !frame.is_fd { 1 } else { 0 };
    let id = if frame.is_extended {
        frame.id & 0x1FFF_FFFF
    } else {
        frame.id & 0x7FF
    };
    let n = if frame_type == 1 {
        0
    } else {
        (frame.len as usize).min(64)
    };
    let mut escaped = String::with_capacity(n * 4);
    for &b in &frame.data[..n] {
        use std::fmt::Write;
        let _ = write!(&mut escaped, "\\x{b:02X}");
    }
    format!("can_bus(\"send\",{id_type},{frame_type},0x{id:X},\"{escaped}\")")
}

/// Determines expected total Modbus RTU response length from the packet prefix.
pub fn expected_modbus_resp_len(buf: &[u8]) -> Option<usize> {
    if buf.len() < 5 {
        return None;
    }
    let fc = buf[1];
    if (fc & 0x80) != 0 {
        return Some(5);
    }
    match fc {
        0x03 | 0x04 => Some(5 + buf[2] as usize),
        0x05 | 0x06 | 0x0F | 0x10 => Some(8),
        FC_STREAM_POLL => {
            if buf.len() < 8 {
                return None;
            }
            let plen = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
            if plen > 64 * 1024 {
                return None;
            }
            Some(10 + plen)
        }
        FC_LUA_EXEC => {
            let sub = u16::from_be_bytes([buf[2], buf[3]]);
            match sub {
                0 | 1 | 7 | 0x64 | 0x65 => Some(19),
                2 | 6 => {
                    if buf.len() < 17 {
                        None
                    } else {
                        let extra =
                            u32::from_be_bytes([buf[13], buf[14], buf[15], buf[16]]) as usize;
                        Some(19 + extra)
                    }
                }
                3 => Some(27),
                4 | 5 | 8 => Some(7),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Decodes STM32H750 `FDCAN->ECR` and `FDCAN->PSR` from the 6 holding registers at `0x0400`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct H7BusStatus {
    pub bus_state: BusState,
    pub tec: u8,
    pub rec: u8,
    /// `PSR.REDL` (bit 13): hardware sticky flag set when a CAN-FD frame (`EDL=1`) was received.
    pub rx_fd_seen: bool,
    /// `PSR.RBRS` (bit 12): hardware sticky flag set when a CAN-FD BRS frame was received.
    pub rx_brs_seen: bool,
}

pub fn decode_h7_status_regs(regs: &[u16]) -> Option<H7BusStatus> {
    if regs.len() < 6 {
        return None;
    }
    let ecr = ((regs[2] as u32) << 16) | (regs[3] as u32);
    let psr = ((regs[4] as u32) << 16) | (regs[5] as u32);
    let tec = (ecr & 0xFF) as u8;
    let rec_low = ((ecr >> 8) & 0x7F) as u8;
    let rec = if (ecr & (1 << 15)) != 0 {
        rec_low.max(128)
    } else {
        rec_low
    };
    let bus_state = if (psr & (1 << 7)) != 0 {
        BusState::BusOff
    } else if (psr & (1 << 5)) != 0 {
        BusState::Passive
    } else if (psr & (1 << 6)) != 0 {
        BusState::Warning
    } else {
        BusState::Normal
    };
    Some(H7BusStatus {
        bus_state,
        tec,
        rec,
        rx_fd_seen: (psr & (1 << 13)) != 0,
        rx_brs_seen: (psr & (1 << 12)) != 0,
    })
}

/// Parses H7-TOOL hardware timestamp `"HH:MM:SS.mmm.uuu"` (or `"HH:MM:SS.mmm"`) into microseconds
/// since midnight.
pub fn parse_h7_timestamp_us(s: &str) -> Option<u64> {
    let mut colon = s.trim().split(':');
    let hh: u64 = colon.next()?.parse().ok()?;
    let mm: u64 = colon.next()?.parse().ok()?;
    let rest = colon.next()?;
    if colon.next().is_some() || hh >= 24 || mm >= 60 {
        return None;
    }
    let mut dots = rest.split('.');
    let ss: u64 = dots.next()?.parse().ok()?;
    if ss >= 60 {
        return None;
    }
    let ms: u64 = dots.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let us: u64 = dots.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    Some(((hh * 3600 + mm * 60 + ss) * 1_000_000) + ms * 1_000 + us)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedH7Line {
    pub frame: CanFrame,
    pub hw_time_us: Option<u64>,
}

/// Parses one ASCII line from H7-TOOL `0x61 ch=3` CAN stream.
///
/// Observed hardware formats:
/// - With timestamp:
///   `2 , Rx, 23:37:35.222.411, STD,DATA, 0x321, 8 , C0 FF EE 00 11 22 33 EC`
///   `2 , Tx, 23:40:30.205.487, EXT,DATA, 0x18FF0001, 64 , 00 01 ... 1F     20 ... 3F`
///   `5 , Tx, 23:40:30.228.817, STD,RTR , 0x456, 0 , `
/// - Without timestamp:
///   `2 , Rx, STD,DATA, 0x321, 8 , C0 FF EE 00 11 22 33 EC`
pub fn parse_h7tool_can_line(
    line: &str,
    channel_is_fd: bool,
    channel_is_brs: bool,
    fallback_ts_us: u64,
) -> Option<ParsedH7Line> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(',').map(|p| p.trim()).collect();
    if parts.len() < 7 {
        return None;
    }
    let direction = if parts[1].eq_ignore_ascii_case("Rx") {
        FrameDirection::Rx
    } else if parts[1].eq_ignore_ascii_case("Tx") {
        FrameDirection::Tx
    } else {
        return None;
    };

    let (hw_time_us, fmt_idx) =
        if parts[3].eq_ignore_ascii_case("STD") || parts[3].eq_ignore_ascii_case("EXT") {
            (parse_h7_timestamp_us(parts[2]), 3usize)
        } else if parts[2].eq_ignore_ascii_case("STD") || parts[2].eq_ignore_ascii_case("EXT") {
            (None, 2usize)
        } else {
            return None;
        };

    if parts.len() < fmt_idx + 4 {
        return None;
    }
    let is_extended = parts[fmt_idx].eq_ignore_ascii_case("EXT");
    let ftype = parts[fmt_idx + 1];
    let is_remote = if ftype.eq_ignore_ascii_case("DATA") {
        false
    } else if ftype.eq_ignore_ascii_case("RTR")
        || ftype.eq_ignore_ascii_case("RMT")
        || ftype.eq_ignore_ascii_case("PTR")
    {
        true
    } else {
        return None;
    };

    let id_token = parts[fmt_idx + 2];
    let id_hex = id_token
        .strip_prefix("0x")
        .or_else(|| id_token.strip_prefix("0X"))
        .unwrap_or(id_token);
    let raw_id = u32::from_str_radix(id_hex, 16).ok()?;
    let id = if is_extended {
        raw_id & 0x1FFF_FFFF
    } else {
        raw_id & 0x7FF
    };

    let declared_len = parts[fmt_idx + 3].parse::<u8>().ok()?.min(64);
    let mut data = [0u8; 64];
    let mut parsed_len = 0usize;
    if !is_remote && let Some(hex_field) = parts.get(fmt_idx + 4) {
        for tok in hex_field.split_whitespace() {
            if parsed_len >= 64 {
                break;
            }
            if let Ok(b) = u8::from_str_radix(tok, 16) {
                data[parsed_len] = b;
                parsed_len += 1;
            }
        }
    }

    let len = if is_remote {
        declared_len.min(8)
    } else if parsed_len > 0 {
        parsed_len as u8
    } else {
        declared_len
    };

    let is_fd = !is_remote && (len > 8 || channel_is_fd);
    let is_brs = is_fd && channel_is_brs;

    Some(ParsedH7Line {
        frame: CanFrame {
            timestamp_us: fallback_ts_us,
            id,
            channel: 0,
            len,
            is_extended,
            is_remote,
            is_fd,
            is_brs,
            single_shot: false,
            direction,
            data,
        },
        hw_time_us,
    })
}

/// Converts H7-TOOL hardware time-of-day (`HH:MM:SS.mmm.uuu`) into a monotonic session timestamp.
#[derive(Debug, Default)]
struct HwTimeAnchor {
    base_hw_us: Option<u64>,
    base_host_us: u64,
    last_out_us: u64,
}

impl HwTimeAnchor {
    fn reset(&mut self) {
        self.base_hw_us = None;
        self.base_host_us = 0;
        self.last_out_us = 0;
    }

    fn map(&mut self, hw_us: Option<u64>, host_us: u64) -> u64 {
        let Some(hw) = hw_us else {
            let out = host_us.max(self.last_out_us);
            self.last_out_us = out;
            return out;
        };
        const DAY_US: u64 = 86_400_000_000;
        let base_hw = match self.base_hw_us {
            Some(b) => b,
            None => {
                self.base_hw_us = Some(hw);
                self.base_host_us = host_us;
                self.last_out_us = host_us;
                return host_us;
            }
        };
        let delta = if hw >= base_hw {
            hw - base_hw
        } else if base_hw - hw > DAY_US / 2 {
            // Midnight rollover
            (DAY_US - base_hw) + hw
        } else {
            // Hardware clock jumped slightly backwards (e.g. mode reset): re-anchor cleanly.
            self.base_hw_us = Some(hw);
            self.base_host_us = host_us.max(self.last_out_us);
            self.last_out_us = self.base_host_us;
            return self.last_out_us;
        };
        let mapped = self.base_host_us.saturating_add(delta);
        // Guard against large drift (> 5s from host clock): re-anchor to keep timeline sane.
        let out = if mapped.abs_diff(host_us) > 5_000_000 {
            self.base_hw_us = Some(hw);
            self.base_host_us = host_us.max(self.last_out_us);
            self.base_host_us
        } else {
            mapped.max(self.last_out_us)
        };
        self.last_out_us = out;
        out
    }
}

/// Shared mutable state serialized behind one mutex because H7-TOOL USB HID is synchronous
/// half-duplex Modbus RTU request-response.
struct H7ToolInner {
    hid: platform::HidHandle,
    timing: Option<H7FdCanTiming>,
    /// Active H7-TOOL `0x0330` FrameFormat: `0` = Classic, `1` = CAN-FD no BRS, `2` = CAN-FD+BRS.
    frame_format: u16,
    can_active: bool,
    /// Latched from hardware `PSR.REDL` / `len > 8` so Classic CAN 8B frames on a default
    /// `500k/2000k` FD-enabled channel are not mislabeled as CAN-FD unless FD traffic is observed.
    rx_bus_is_fd: bool,
    rx_bus_is_brs: bool,
    line_buf: Vec<u8>,
    time_anchor: HwTimeAnchor,
    /// Number of `can_bus("send", ...)` frames in the currently executing `0x64` Lua script
    /// waiting for hardware `Tx` echo confirmation from `0x61`.
    inflight_tx_frames: usize,
    inflight_tx_since: Option<Instant>,
    last_lua_done: Option<Instant>,
    last_status_poll: Instant,
}

impl H7ToolInner {
    fn hid_xfer(&self, req_pkt: &[u8], timeout_ms: u64) -> Result<Vec<u8>, String> {
        // Send request chunked into 1024-byte HID OUT reports (zero-padded).
        let mut off = 0usize;
        while off < req_pkt.len() || off == 0 {
            let mut report = [0u8; HID_REPORT_PAYLOAD_LEN];
            let end = (off + HID_REPORT_PAYLOAD_LEN).min(req_pkt.len());
            if end > off {
                report[..end - off].copy_from_slice(&req_pkt[off..end]);
            }
            self.hid.write_report(&report)?;
            off += HID_REPORT_PAYLOAD_LEN;
        }

        // Read 1024-byte HID IN report(s) until expected Modbus length arrives and CRC matches.
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut rx = Vec::with_capacity(HID_REPORT_PAYLOAD_LEN);
        let mut chunk = [0u8; HID_REPORT_PAYLOAD_LEN];
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(format!(
                    "H7-TOOL HID 响应超时 (FC=0x{:02X}, 已收 {}B)",
                    req_pkt.get(1).copied().unwrap_or(0),
                    rx.len()
                ));
            }
            let n = self
                .hid
                .read_report(&mut chunk, rem.as_millis().clamp(1, 200) as i32)?;
            if n == 0 {
                continue;
            }
            rx.extend_from_slice(&chunk[..n]);
            if let Some(expected) = expected_modbus_resp_len(&rx)
                && rx.len() >= expected
            {
                rx.truncate(expected);
                if !verify_modbus_crc(&rx) {
                    return Err(format!(
                        "H7-TOOL Modbus CRC 校验失败 (FC=0x{:02X}, len={expected})",
                        rx[1]
                    ));
                }
                if (rx[1] & 0x80) != 0 {
                    let exc = rx.get(2).copied().unwrap_or(0);
                    return Err(format!(
                        "H7-TOOL Modbus 异常响应: FC=0x{:02X} code=0x{exc:02X}",
                        rx[1] & 0x7F
                    ));
                }
                return Ok(rx);
            }
            if rx.len() > 64 * 1024 {
                return Err("H7-TOOL HID 响应超长异常".into());
            }
        }
    }

    fn read_holding_regs(&self, start_reg: u16, count: u16) -> Result<Vec<u16>, String> {
        let req = build_read_holding_regs_req(start_reg, count);
        let resp = self.hid_xfer(&req, 500)?;
        if resp.len() < 5 || resp[1] != FC_READ_HOLDING_REGS {
            return Err("H7-TOOL 读寄存器响应格式错误".into());
        }
        let bc = resp[2] as usize;
        if resp.len() < 3 + bc + 2 || bc != count as usize * 2 {
            return Err("H7-TOOL 读寄存器字节长度不匹配".into());
        }
        let mut regs = Vec::with_capacity(count as usize);
        for chunk in resp[3..3 + bc].chunks_exact(2) {
            regs.push(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        Ok(regs)
    }

    fn write_single_reg(&self, reg: u16, val: u16) -> Result<(), String> {
        let req = build_write_single_reg_req(reg, val);
        let resp = self.hid_xfer(&req, 500)?;
        if resp.len() != 8 || resp[1] != FC_WRITE_SINGLE_REG {
            return Err(format!("H7-TOOL 写寄存器 0x{reg:04X} 响应异常"));
        }
        Ok(())
    }

    fn write_multi_regs(&self, start_reg: u16, regs: &[u16]) -> Result<(), String> {
        let req = build_write_multi_regs_req(start_reg, regs);
        let resp = self.hid_xfer(&req, 500)?;
        if resp.len() != 8 || resp[1] != FC_WRITE_MULTI_REGS {
            return Err(format!("H7-TOOL 批量写寄存器 0x{start_reg:04X} 响应异常"));
        }
        Ok(())
    }

    fn exec_lua(&mut self, code: &str) -> Result<(), String> {
        let req = build_lua_exec_req(code);
        let resp = self.hid_xfer(&req, 500)?;
        if resp.len() < 7 || resp[1] != FC_LUA_EXEC {
            return Err("H7-TOOL Lua 执行响应异常".into());
        }
        Ok(())
    }

    fn poll_can_stream(&mut self, reset_counters: bool) -> Result<Vec<u8>, String> {
        let sub = if reset_counters {
            STREAM_CH_CAN_RESET
        } else {
            STREAM_CH_CAN
        };
        let req = build_stream_poll_req(sub, STREAM_MAX_RX_BYTES);
        let resp = self.hid_xfer(&req, 500)?;
        if resp.len() < 10 || resp[1] != FC_STREAM_POLL {
            return Err("H7-TOOL CAN 流轮询响应格式错误".into());
        }
        let plen = u32::from_be_bytes([resp[4], resp[5], resp[6], resp[7]]) as usize;
        if plen <= 8 || resp.len() < 8 + plen + 2 {
            return Ok(Vec::new());
        }
        Ok(resp[16..8 + plen].to_vec())
    }

    fn apply_frame_format_live(&mut self, desired_format: u16) -> Result<(), String> {
        let Some(timing) = self.timing else {
            return Err("H7-TOOL CAN 通道尚未配置".into());
        };
        if self.frame_format == desired_format {
            return Ok(());
        }
        let regs = timing.to_modbus_regs(desired_format, true);
        self.write_multi_regs(REG_CAN_CFG_BASE, &regs)?;
        self.write_single_reg(REG_CAN_CFG_APPLY, 1)?;
        self.frame_format = desired_format;
        // Brief settle after live FDCAN peripheral re-init before the next Lua TX.
        std::thread::sleep(Duration::from_millis(25));
        Ok(())
    }
}

pub struct H7ToolDevice {
    pub info: H7ToolDeviceInfo,
    inner: Mutex<H7ToolInner>,
    tx_queue: Mutex<VecDeque<(CanFrame, Instant)>>,
    tx_inflight: AtomicBool,
    connected: AtomicBool,
}

impl H7ToolDevice {
    pub fn open(port_name: &str) -> Result<Self, String> {
        let target = port_name.strip_prefix(H7TOOL_PREFIX).unwrap_or(port_name);
        let devices = scan_h7tool_devices();
        let mut info = devices
            .into_iter()
            .find(|d| {
                d.port_name.eq_ignore_ascii_case(port_name)
                    || d.serial
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(target))
                    || d.hid_path.eq_ignore_ascii_case(target)
            })
            .ok_or_else(|| {
                format!(
                    "未找到 H7-TOOL 设备 '{port_name}'（请确认已接入 USB 并安装 VID=C251 udev 规则）"
                )
            })?;

        let hid = platform::open_device(&info.hid_path)?;
        let mut inner = H7ToolInner {
            hid,
            timing: None,
            frame_format: 0,
            can_active: false,
            rx_bus_is_fd: false,
            rx_bus_is_brs: false,
            line_buf: Vec::with_capacity(2048),
            time_anchor: HwTimeAnchor::default(),
            inflight_tx_frames: 0,
            inflight_tx_since: None,
            last_lua_done: None,
            last_status_poll: Instant::now() - STATUS_POLL_INTERVAL,
        };

        // Read H7-TOOL SysInfo (0xFF00, 21 regs) to confirm communication & read App firmware version.
        if let Ok(sys) = inner.read_holding_regs(REG_SYS_INFO_BASE, 21)
            && sys.len() >= 8
        {
            let fw_ver = sys[7];
            let major = (fw_ver >> 8) & 0xFF;
            let minor = fw_ver & 0xFF;
            if major > 0 {
                info.firmware = format!("H7-TOOL App V{major}.{minor:02X} (USB HID)");
            }
            if info.serial.is_none() {
                info.serial = Some(format!(
                    "{:04X}{:04X}{:04X}{:04X}{:04X}{:04X}",
                    sys[1], sys[0], sys[3], sys[2], sys[5], sys[4]
                ));
            }
        } else {
            // Verify basic read responsiveness at CAN config base.
            inner.read_holding_regs(REG_CAN_CFG_BASE, 1)?;
        }

        // Flush any stale HID input reports cleanly.
        let mut drain = [0u8; HID_REPORT_PAYLOAD_LEN];
        while let Ok(n) = inner.hid.read_report(&mut drain, 0) {
            if n == 0 {
                break;
            }
        }
        inner.can_active = false;

        Ok(Self {
            info,
            inner: Mutex::new(inner),
            tx_queue: Mutex::new(VecDeque::with_capacity(256)),
            tx_inflight: AtomicBool::new(false),
            connected: AtomicBool::new(true),
        })
    }

    pub fn backend_label(&self) -> String {
        self.info.firmware.clone()
    }

    /// Configures STM32H750 FDCAN timing and switches H7-TOOL into CAN Monitor mode.
    pub fn start_channel(&self, arb_kbps: u32, data_kbps: u32) -> Result<(), String> {
        let timing = solve_h7_fdcan_timing(arb_kbps, data_kbps)?;
        // In CAN-FD + BRS mode (FrameFormat=2), STM32H7 FDCAN receives BOTH Classic CAN and
        // CAN-FD frames seamlessly. Classic-only TX automatically switches to FrameFormat=0.
        let initial_format: u16 = if data_kbps > arb_kbps { 2 } else { 0 };
        let regs = timing.to_modbus_regs(initial_format, true);

        let mut g = self.inner.lock().unwrap();
        g.write_multi_regs(REG_CAN_CFG_BASE, &regs)?;
        g.write_single_reg(REG_CAN_CFG_APPLY, 1)?;
        g.write_single_reg(REG_MODE_CTRL, MODE_ENTER_CAN)?;
        // Allow H7-TOOL UI/CAN task to finish switching into CAN Monitor mode.
        std::thread::sleep(Duration::from_millis(160));
        // Execute a no-op Lua comment to clear any stale `LuaAbort` flag left by external tools
        // (such as `h7toolPC.exe` writing `0xFF7F = 0x0064`), guaranteeing first-frame TX success.
        let _ = g.exec_lua("--");
        std::thread::sleep(Duration::from_millis(25));
        let _ = g.poll_can_stream(true);

        g.timing = Some(timing);
        g.frame_format = initial_format;
        g.can_active = true;
        g.rx_bus_is_fd = false;
        g.rx_bus_is_brs = false;
        g.line_buf.clear();
        g.time_anchor.reset();
        g.inflight_tx_frames = 0;
        g.inflight_tx_since = None;
        g.last_lua_done = None;
        g.last_status_poll = Instant::now() - STATUS_POLL_INTERVAL;
        self.tx_inflight.store(false, Ordering::Release);
        self.tx_queue.lock().unwrap().clear();
        Ok(())
    }

    /// Exits H7-TOOL CAN Monitor mode cleanly.
    pub fn stop_channel(&self) {
        self.tx_queue.lock().unwrap().clear();
        self.tx_inflight.store(false, Ordering::Release);
        if let Ok(mut g) = self.inner.lock() {
            if g.can_active {
                let _ = g.write_single_reg(REG_MODE_CTRL, MODE_EXIT_CAN);
                g.can_active = false;
            }
            g.inflight_tx_frames = 0;
            g.inflight_tx_since = None;
            g.last_lua_done = None;
            g.line_buf.clear();
        }
    }

    /// Enqueues a CAN / CAN-FD frame for transmission. Bursts arriving within the 1 ms coalesce
    /// window are combined into a single Lua `0x64` batch and paced by hardware `Tx` echo
    /// confirmation so H7-TOOL's single-buffer RTX5 Lua task never drops an in-flight script.
    pub fn send_frame(&self, frame: &CanFrame) -> Result<(), String> {
        if frame.channel != 0 {
            return Err(format!(
                "H7-TOOL 为单通道 CAN-FD 设备，不支持在 CAN{} 上发送",
                frame.channel
            ));
        }
        if !self.connected.load(Ordering::Acquire) {
            return Err("H7-TOOL 设备已断开".into());
        }
        let q_len = {
            let mut q = self.tx_queue.lock().unwrap();
            if q.len() >= 2048 {
                return Err("H7-TOOL 发送队列已满".into());
            }
            q.push_back((*frame, Instant::now()));
            q.len()
        };
        // Only trigger an opportunistic immediate flush once a full batch is already queued;
        // smaller bursts coalesce cleanly over ~1 ms in the RX poller so ISO-TP CF blocks are
        // dispatched in one Lua script without splitting 1 + (N-1).
        if q_len >= 12 {
            self.flush_tx_if_ready(true)?;
        }
        Ok(())
    }

    /// Flushes queued TX frames in a single batched Lua script when no previous Lua TX batch is
    /// still in flight. If `try_lock_only` is true, returns `Ok(())` immediately if the RX poller
    /// currently holds the HID mutex (the RX poller flushes `tx_queue` on its 1 ms cycle).
    fn flush_tx_if_ready(&self, try_lock_only: bool) -> Result<(), String> {
        let mut guard = if try_lock_only {
            match self.inner.try_lock() {
                Ok(g) => g,
                Err(_) => return Ok(()),
            }
        } else {
            self.inner.lock().unwrap()
        };
        self.flush_tx_locked(&mut guard)
    }

    fn flush_tx_locked(&self, g: &mut H7ToolInner) -> Result<(), String> {
        if !g.can_active {
            return Ok(());
        }

        // Wait for all frames of the previous `0x64` Lua script to be confirmed by H7-TOOL's
        // `0x61` `Tx` stream so we never overwrite an executing script in H7-TOOL's Lua buffer.
        if g.inflight_tx_frames > 0 {
            if g.inflight_tx_since
                .is_some_and(|t| t.elapsed() < LUA_INFLIGHT_TIMEOUT)
            {
                return Ok(());
            }
            // Bus disconnected / no ACK fallback: release guard so queue never deadlocks.
            g.inflight_tx_frames = 0;
            g.inflight_tx_since = None;
            g.last_lua_done = Some(Instant::now());
            self.tx_inflight.store(false, Ordering::Release);
        }

        if let Some(done) = g.last_lua_done
            && done.elapsed() < LUA_POST_DONE_GAP
        {
            return Ok(());
        }

        // Peek oldest queued frame: coalesce short bursts (~1 ms) and resolve FrameFormat.
        let desired_format = {
            let q = self.tx_queue.lock().unwrap();
            let Some((first, oldest_at)) = q.front() else {
                return Ok(());
            };
            if q.len() < 12 && oldest_at.elapsed() < TX_COALESCE_WINDOW {
                return Ok(());
            }
            frame_desired_format(first)
        };

        if g.frame_format != desired_format {
            g.apply_frame_format_live(desired_format)?;
        }

        // Pop as many same-format frames as fit cleanly inside one 1024-byte HID Lua batch.
        let mut script = String::with_capacity(256);
        let mut batch_count = 0usize;
        {
            let mut q = self.tx_queue.lock().unwrap();
            while let Some((front, _)) = q.front() {
                if frame_desired_format(front) != desired_format {
                    break;
                }
                let stmt = format_lua_can_send(front);
                if !script.is_empty() && script.len() + 1 + stmt.len() > LUA_BATCH_MAX_BYTES {
                    break;
                }
                if !script.is_empty() {
                    script.push('\n');
                }
                script.push_str(&stmt);
                q.pop_front();
                batch_count += 1;
            }
        }

        if batch_count == 0 {
            return Ok(());
        }

        if let Err(e) = g.exec_lua(&script) {
            self.connected.store(false, Ordering::Release);
            return Err(e);
        }
        g.inflight_tx_frames = batch_count;
        g.inflight_tx_since = Some(Instant::now());
        self.tx_inflight.store(true, Ordering::Release);
        Ok(())
    }

    /// Runs one poll cycle: flushes ready TX batch, drains CAN RX stream (`0x61 ch=3`), and
    /// periodically queries STM32H750 `FDCAN->ECR` / `FDCAN->PSR` (`0x0400`).
    pub fn receive_batch(
        &self,
        host_elapsed_us: u64,
        out: &mut Vec<H7ToolEvent>,
    ) -> Result<usize, String> {
        let start_len = out.len();
        let mut g = self.inner.lock().unwrap();
        if !g.can_active {
            return Ok(0);
        }

        // 1. Flush pending TX batch if pacing window allows.
        self.flush_tx_locked(&mut g)?;

        // 2. Poll CAN RX stream (loop briefly if a full 4 KB chunk arrived to drain bursts fast).
        for _ in 0..4 {
            let bytes = match g.poll_can_stream(false) {
                Ok(b) => b,
                Err(e) => {
                    self.connected.store(false, Ordering::Release);
                    return Err(e);
                }
            };
            let chunk_len = bytes.len();
            if chunk_len > 0 {
                if g.line_buf.len() + chunk_len > MAX_LINE_BUF_BYTES {
                    g.line_buf.clear();
                }
                g.line_buf.extend_from_slice(&bytes);
                let ch_is_fd = g.frame_format != 0 && g.rx_bus_is_fd;
                let ch_is_brs = g.frame_format == 2 && g.rx_bus_is_brs;
                let mut consumed = 0usize;
                while let Some(rel_nl) = g.line_buf[consumed..].iter().position(|&b| b == b'\n') {
                    let line_end = consumed + rel_nl;
                    let line_slice = &g.line_buf[consumed..line_end];
                    if let Ok(line_str) = std::str::from_utf8(line_slice)
                        && let Some(mut parsed) =
                            parse_h7tool_can_line(line_str, ch_is_fd, ch_is_brs, host_elapsed_us)
                    {
                        // Use H7-TOOL TX echo lines to confirm hardware Lua TX completion
                        // (CanSession TX worker already records TX frames in FrameStore).
                        if parsed.frame.direction == FrameDirection::Tx {
                            if g.inflight_tx_frames > 0 {
                                g.inflight_tx_frames -= 1;
                                if g.inflight_tx_frames == 0 {
                                    g.inflight_tx_since = None;
                                    g.last_lua_done = Some(Instant::now());
                                    self.tx_inflight.store(false, Ordering::Release);
                                }
                            }
                        } else {
                            if parsed.frame.len > 8 && g.frame_format != 0 {
                                g.rx_bus_is_fd = true;
                                if g.frame_format == 2 {
                                    g.rx_bus_is_brs = true;
                                    parsed.frame.is_brs = true;
                                }
                            }
                            parsed.frame.timestamp_us =
                                g.time_anchor.map(parsed.hw_time_us, host_elapsed_us);
                            out.push(H7ToolEvent::Frame(parsed.frame));
                        }
                    }
                    consumed = line_end + 1;
                }
                if consumed > 0 {
                    g.line_buf.drain(..consumed);
                }
            }
            if chunk_len < 3000 {
                break;
            }
        }

        // 3. Periodic hardware ECR/PSR status poll (every 250 ms).
        if g.last_status_poll.elapsed() >= STATUS_POLL_INTERVAL {
            g.last_status_poll = Instant::now();
            if let Ok(regs) = g.read_holding_regs(REG_CAN_STATUS_BASE, 6)
                && let Some(st) = decode_h7_status_regs(&regs)
            {
                if st.rx_fd_seen {
                    g.rx_bus_is_fd = true;
                }
                if st.rx_brs_seen {
                    g.rx_bus_is_brs = true;
                }
                out.push(H7ToolEvent::BusStatus {
                    channel: 0,
                    bus_state: st.bus_state,
                    tec: st.tec,
                    rec: st.rec,
                });
            }
        }

        Ok(out.len() - start_len)
    }

    pub fn has_pending_tx(&self) -> bool {
        self.tx_inflight.load(Ordering::Acquire) || !self.tx_queue.lock().unwrap().is_empty()
    }
}

impl Drop for H7ToolDevice {
    fn drop(&mut self) {
        self.stop_channel();
    }
}

fn frame_desired_format(frame: &CanFrame) -> u16 {
    if !frame.is_fd && frame.len <= 8 {
        0
    } else if frame.is_brs {
        2
    } else {
        1
    }
}

/// Scans USB HID devices for Armfly H7-TOOL (`VID 0xC251`, `PID 0xF00A`, Communication Interface).
pub fn scan_h7tool_devices() -> Vec<H7ToolDeviceInfo> {
    platform::enumerate_devices()
        .into_iter()
        .enumerate()
        .map(|(idx, e)| {
            let id_suffix = e
                .serial
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("dev{idx}"));
            let sn_tag = e
                .serial
                .as_deref()
                .map(|s| {
                    let short = if s.len() > 8 { &s[s.len() - 8..] } else { s };
                    format!(" [SN:..{short}]")
                })
                .unwrap_or_default();
            H7ToolDeviceInfo {
                port_name: format!("{H7TOOL_PREFIX}{id_suffix}"),
                label: format!("H7-TOOL CAN-FD 1ch{sn_tag} (USB HID)"),
                model: "Armfly H7-TOOL (CAN-FD 1ch)".into(),
                firmware: "H7-TOOL (USB HID)".into(),
                serial: e.serial,
                vid: e.vid,
                pid: e.pid,
                kind: DeviceKind::CanFd1Ch,
                channel_count: 1,
                supports_fd: true,
                hid_path: e.hid_path,
            }
        })
        .collect()
}

pub fn make_h7tool_arc(port_name: &str) -> Result<Arc<H7ToolDevice>, String> {
    Ok(Arc::new(H7ToolDevice::open(port_name)?))
}

#[derive(Debug, Clone)]
struct HidEnumEntry {
    vid: u16,
    pid: u16,
    serial: Option<String>,
    hid_path: String,
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::ffi::CString;
    use std::path::Path;

    fn read_trim(path: impl AsRef<Path>) -> Option<String> {
        let s = std::fs::read_to_string(path).ok()?;
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    }

    pub fn enumerate_devices() -> Vec<HidEnumEntry> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/sys/class/hidraw") else {
            return out;
        };
        let target_hid_id = format!("{:08X}:{:08X}", H7TOOL_USB_VID, H7TOOL_USB_PID);
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let dev_dir = ent.path().join("device");
            let Some(uevent) = read_trim(dev_dir.join("uevent")) else {
                continue;
            };
            let mut hid_id_match = false;
            let mut serial: Option<String> = None;
            for line in uevent.lines() {
                if let Some(val) = line.strip_prefix("HID_ID=") {
                    if val.to_ascii_uppercase().ends_with(&target_hid_id) {
                        hid_id_match = true;
                    }
                } else if let Some(val) = line.strip_prefix("HID_UNIQ=") {
                    let t = val.trim();
                    if !t.is_empty() {
                        serial = Some(t.to_string());
                    }
                }
            }
            if !hid_id_match {
                continue;
            }
            // Select ONLY the H7-TOOL HID Communication interface (interface #2, 1024-byte reports),
            // ignoring CMSIS-DAP (interface #1, 512-byte reports).
            let iface_str = read_trim(dev_dir.join("../interface")).unwrap_or_default();
            let iface_num = read_trim(dev_dir.join("../bInterfaceNumber")).unwrap_or_default();
            let is_comm = iface_str
                .to_ascii_lowercase()
                .contains("hid communication")
                || iface_num == "02";
            if !is_comm {
                continue;
            }
            out.push(HidEnumEntry {
                vid: H7TOOL_USB_VID,
                pid: H7TOOL_USB_PID,
                serial,
                hid_path: format!("/dev/{name}"),
            });
        }
        out.sort_by(|a, b| a.hid_path.cmp(&b.hid_path));
        out
    }

    pub struct HidHandle {
        fd: libc::c_int,
    }

    unsafe impl Send for HidHandle {}
    unsafe impl Sync for HidHandle {}

    impl Drop for HidHandle {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.fd);
            }
        }
    }

    pub fn open_device(path: &str) -> Result<HidHandle, String> {
        let cpath = CString::new(path).map_err(|_| format!("无效 hidraw 路径: {path}"))?;
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EACCES) || err.raw_os_error() == Some(libc::EPERM) {
                return Err(format!(
                    "无法打开 H7-TOOL HID 设备（{path} 缺少读写权限）。\
                     请运行 `sudo ./scripts/install-udev.sh` 安装 VID=C251 udev 规则后重新插拔设备"
                ));
            }
            return Err(format!("打开 H7-TOOL 设备 {path} 失败: {err}"));
        }
        Ok(HidHandle { fd })
    }

    impl HidHandle {
        /// Writes a 1024-byte HID OUT payload with Report ID `0x00` prefix (1025 bytes on Linux hidraw).
        pub fn write_report(&self, payload: &[u8; HID_REPORT_PAYLOAD_LEN]) -> Result<(), String> {
            let mut buf = [0u8; HID_REPORT_PAYLOAD_LEN + 1];
            buf[0] = 0x00;
            buf[1..].copy_from_slice(payload);
            let deadline = Instant::now() + Duration::from_millis(500);
            loop {
                let n = unsafe { libc::write(self.fd, buf.as_ptr().cast(), buf.len()) };
                if n == buf.len() as isize {
                    return Ok(());
                }
                if n < 0 {
                    let err = std::io::Error::last_os_error();
                    let raw = err.raw_os_error();
                    if raw == Some(libc::EINTR) {
                        continue;
                    }
                    if raw == Some(libc::EAGAIN) || raw == Some(libc::EWOULDBLOCK) {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            return Err("H7-TOOL HID 写入超时".into());
                        }
                        let mut pfd = libc::pollfd {
                            fd: self.fd,
                            events: libc::POLLOUT,
                            revents: 0,
                        };
                        unsafe {
                            let _ = libc::poll(&mut pfd, 1, rem.as_millis().min(50) as i32);
                        }
                        continue;
                    }
                    return Err(format!("H7-TOOL HID 写入失败: {err}"));
                }
                return Err(format!("H7-TOOL HID 写入不完整: {n}/{}", buf.len()));
            }
        }

        /// Reads one 1024-byte HID IN payload with timeout (`0` on timeout, `Err` on disconnect).
        pub fn read_report(
            &self,
            out: &mut [u8; HID_REPORT_PAYLOAD_LEN],
            timeout_ms: i32,
        ) -> Result<usize, String> {
            let mut pfd = libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let prc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if prc < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    return Ok(0);
                }
                return Err(format!("H7-TOOL hidraw poll 失败: {err}"));
            }
            if prc == 0 {
                return Ok(0);
            }
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                return Err("H7-TOOL USB HID 设备已断开".into());
            }
            let mut raw = [0u8; HID_REPORT_PAYLOAD_LEN + 1];
            let n = unsafe { libc::read(self.fd, raw.as_mut_ptr().cast(), raw.len()) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                let raw_err = err.raw_os_error();
                if raw_err == Some(libc::EAGAIN)
                    || raw_err == Some(libc::EWOULDBLOCK)
                    || raw_err == Some(libc::EINTR)
                {
                    return Ok(0);
                }
                return Err(format!("H7-TOOL hidraw 读取失败: {err}"));
            }
            let n = n as usize;
            if n == HID_REPORT_PAYLOAD_LEN + 1 && raw[0] == 0x00 {
                out.copy_from_slice(&raw[1..]);
                Ok(HID_REPORT_PAYLOAD_LEN)
            } else {
                let copy_n = n.min(HID_REPORT_PAYLOAD_LEN);
                out[..copy_n].copy_from_slice(&raw[..copy_n]);
                Ok(copy_n)
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::sync::OnceLock;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const ERROR_IO_PENDING: u32 = 997;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
    /// Windows HID report byte length includes 1-byte Report ID (`0x00`) + 1024-byte payload.
    const WIN_REPORT_BYTE_LEN: usize = HID_REPORT_PAYLOAD_LEN + 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct SpDeviceInterfaceData {
        cb_size: u32,
        interface_class_guid: Guid,
        flags: u32,
        reserved: usize,
    }

    #[repr(C)]
    struct HiddAttributes {
        size: u32,
        vendor_id: u16,
        product_id: u16,
        version_number: u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct HidpCaps {
        usage: u16,
        usage_page: u16,
        input_report_byte_length: u16,
        output_report_byte_length: u16,
        feature_report_byte_length: u16,
        reserved: [u16; 17],
        number_link_collection_nodes: u16,
        number_input_button_caps: u16,
        number_input_value_caps: u16,
        number_input_data_indices: u16,
        number_output_button_caps: u16,
        number_output_value_caps: u16,
        number_output_data_indices: u16,
        number_feature_button_caps: u16,
        number_feature_value_caps: u16,
        number_feature_data_indices: u16,
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: Handle,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> Handle;
        fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security: *mut c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: Handle,
        ) -> Handle;
        fn ReadFile(
            file: Handle,
            buffer: *mut c_void,
            bytes_to_read: u32,
            bytes_read: *mut u32,
            overlapped: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            file: Handle,
            buffer: *const c_void,
            bytes_to_write: u32,
            bytes_written: *mut u32,
            overlapped: *mut Overlapped,
        ) -> i32;
        fn CreateEventW(
            security: *mut c_void,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> Handle;
        fn ResetEvent(event: Handle) -> i32;
        fn WaitForSingleObject(handle: Handle, timeout_ms: u32) -> u32;
        fn GetOverlappedResult(
            file: Handle,
            overlapped: *mut Overlapped,
            transferred: *mut u32,
            wait: i32,
        ) -> i32;
        fn CancelIoEx(file: Handle, overlapped: *mut Overlapped) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    struct WinHidApi {
        hid_get_guid: unsafe extern "system" fn(*mut Guid),
        hid_get_attributes: unsafe extern "system" fn(Handle, *mut HiddAttributes) -> u8,
        hid_get_serial: unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
        hid_get_preparsed: unsafe extern "system" fn(Handle, *mut *mut c_void) -> u8,
        hid_free_preparsed: unsafe extern "system" fn(*mut c_void) -> u8,
        hidp_get_caps: unsafe extern "system" fn(*mut c_void, *mut HidpCaps) -> i32,
        hid_set_num_input_buffers: unsafe extern "system" fn(Handle, u32) -> u8,
        setup_get_class_devs:
            unsafe extern "system" fn(*const Guid, *const u16, Handle, u32) -> Handle,
        setup_enum_interfaces: unsafe extern "system" fn(
            Handle,
            *mut c_void,
            *const Guid,
            u32,
            *mut SpDeviceInterfaceData,
        ) -> i32,
        setup_get_interface_detail: unsafe extern "system" fn(
            Handle,
            *mut SpDeviceInterfaceData,
            *mut u8,
            u32,
            *mut u32,
            *mut c_void,
        ) -> i32,
        setup_destroy_list: unsafe extern "system" fn(Handle) -> i32,
    }

    unsafe impl Send for WinHidApi {}
    unsafe impl Sync for WinHidApi {}

    static WIN_HID_API: OnceLock<Option<WinHidApi>> = OnceLock::new();

    fn win_hid_api() -> Option<&'static WinHidApi> {
        WIN_HID_API
            .get_or_init(|| unsafe {
                let hid = LoadLibraryA(b"hid.dll\0".as_ptr());
                let setup = LoadLibraryA(b"setupapi.dll\0".as_ptr());
                if hid.is_null() || setup.is_null() {
                    return None;
                }
                let sym = |m: Handle, n: &[u8]| -> Option<*mut c_void> {
                    let p = GetProcAddress(m, n.as_ptr());
                    if p.is_null() { None } else { Some(p) }
                };
                Some(WinHidApi {
                    hid_get_guid: std::mem::transmute(sym(hid, b"HidD_GetHidGuid\0")?),
                    hid_get_attributes: std::mem::transmute(sym(hid, b"HidD_GetAttributes\0")?),
                    hid_get_serial: std::mem::transmute(sym(
                        hid,
                        b"HidD_GetSerialNumberString\0",
                    )?),
                    hid_get_preparsed: std::mem::transmute(sym(hid, b"HidD_GetPreparsedData\0")?),
                    hid_free_preparsed: std::mem::transmute(sym(hid, b"HidD_FreePreparsedData\0")?),
                    hidp_get_caps: std::mem::transmute(sym(hid, b"HidP_GetCaps\0")?),
                    hid_set_num_input_buffers: std::mem::transmute(sym(
                        hid,
                        b"HidD_SetNumInputBuffers\0",
                    )?),
                    setup_get_class_devs: std::mem::transmute(sym(
                        setup,
                        b"SetupDiGetClassDevsW\0",
                    )?),
                    setup_enum_interfaces: std::mem::transmute(sym(
                        setup,
                        b"SetupDiEnumDeviceInterfaces\0",
                    )?),
                    setup_get_interface_detail: std::mem::transmute(sym(
                        setup,
                        b"SetupDiGetDeviceInterfaceDetailW\0",
                    )?),
                    setup_destroy_list: std::mem::transmute(sym(
                        setup,
                        b"SetupDiDestroyDeviceInfoList\0",
                    )?),
                })
            })
            .as_ref()
    }

    fn utf16_z_to_string(buf: &[u16]) -> Option<String> {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }

    pub fn enumerate_devices() -> Vec<HidEnumEntry> {
        let mut out = Vec::new();
        let Some(api) = win_hid_api() else {
            return out;
        };
        unsafe {
            let mut guid = Guid::default();
            (api.hid_get_guid)(&mut guid);
            let dev_info = (api.setup_get_class_devs)(
                &guid,
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if dev_info == INVALID_HANDLE_VALUE || dev_info.is_null() {
                return out;
            }
            let mut idx = 0u32;
            loop {
                let mut if_data = SpDeviceInterfaceData {
                    cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
                    interface_class_guid: Guid::default(),
                    flags: 0,
                    reserved: 0,
                };
                if (api.setup_enum_interfaces)(
                    dev_info,
                    std::ptr::null_mut(),
                    &guid,
                    idx,
                    &mut if_data,
                ) == 0
                {
                    break;
                }
                idx += 1;

                let mut req_size = 0u32;
                let _ = (api.setup_get_interface_detail)(
                    dev_info,
                    &mut if_data,
                    std::ptr::null_mut(),
                    0,
                    &mut req_size,
                    std::ptr::null_mut(),
                );
                if req_size < 8 || req_size > 8192 {
                    continue;
                }
                let mut detail = vec![0u8; req_size as usize];
                let cb_size: u32 = if cfg!(target_pointer_width = "64") {
                    8
                } else {
                    6
                };
                detail[0..4].copy_from_slice(&cb_size.to_le_bytes());
                if (api.setup_get_interface_detail)(
                    dev_info,
                    &mut if_data,
                    detail.as_mut_ptr(),
                    req_size,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == 0
                {
                    continue;
                }
                let path_u16: Vec<u16> = detail[4..]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let Some(path_str) = utf16_z_to_string(&path_u16) else {
                    continue;
                };

                let mut wide: Vec<u16> = path_str.encode_utf16().collect();
                wide.push(0);
                let h = CreateFileW(
                    wide.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                );
                if h == INVALID_HANDLE_VALUE || h.is_null() {
                    continue;
                }
                let mut attrs = HiddAttributes {
                    size: std::mem::size_of::<HiddAttributes>() as u32,
                    vendor_id: 0,
                    product_id: 0,
                    version_number: 0,
                };
                if (api.hid_get_attributes)(h, &mut attrs) != 0
                    && attrs.vendor_id == H7TOOL_USB_VID
                    && attrs.product_id == H7TOOL_USB_PID
                {
                    let mut preparsed: *mut c_void = std::ptr::null_mut();
                    let mut caps = HidpCaps::default();
                    let caps_ok = if (api.hid_get_preparsed)(h, &mut preparsed) != 0 {
                        let st = (api.hidp_get_caps)(preparsed, &mut caps);
                        let _ = (api.hid_free_preparsed)(preparsed);
                        st == HIDP_STATUS_SUCCESS
                    } else {
                        false
                    };
                    // Communication interface has 1025-byte reports (Report ID 0x00 + 1024B payload);
                    // CMSIS-DAP interface has 513-byte reports and is skipped.
                    if caps_ok
                        && caps.input_report_byte_length as usize == WIN_REPORT_BYTE_LEN
                        && caps.output_report_byte_length as usize == WIN_REPORT_BYTE_LEN
                    {
                        let mut sbuf = [0u16; 128];
                        let serial = if (api.hid_get_serial)(
                            h,
                            sbuf.as_mut_ptr().cast(),
                            (sbuf.len() * 2) as u32,
                        ) != 0
                        {
                            utf16_z_to_string(&sbuf)
                        } else {
                            None
                        };
                        out.push(HidEnumEntry {
                            vid: attrs.vendor_id,
                            pid: attrs.product_id,
                            serial,
                            hid_path: path_str,
                        });
                    }
                }
                let _ = CloseHandle(h);
            }
            let _ = (api.setup_destroy_list)(dev_info);
        }
        out
    }

    pub struct HidHandle {
        handle: Handle,
        rx_event: Handle,
        tx_event: Handle,
    }

    unsafe impl Send for HidHandle {}
    unsafe impl Sync for HidHandle {}

    impl Drop for HidHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.rx_event);
                let _ = CloseHandle(self.tx_event);
                let _ = CloseHandle(self.handle);
            }
        }
    }

    pub fn open_device(path: &str) -> Result<HidHandle, String> {
        let Some(api) = win_hid_api() else {
            return Err("无法加载 Windows hid.dll / setupapi.dll".into());
        };
        let mut wide: Vec<u16> = path.encode_utf16().collect();
        wide.push(0);
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                let err = GetLastError();
                if err == ERROR_ACCESS_DENIED {
                    return Err(format!(
                        "无法打开 H7-TOOL HID 设备（拒绝访问，可能正被 H7-TOOL PC 上位机占用）"
                    ));
                }
                return Err(format!("打开 H7-TOOL HID 设备失败 (Win32 错误码 {err})"));
            }
            let _ = (api.hid_set_num_input_buffers)(handle, 256);
            let rx_event = CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
            let tx_event = CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
            if rx_event.is_null() || tx_event.is_null() {
                if !rx_event.is_null() {
                    let _ = CloseHandle(rx_event);
                }
                if !tx_event.is_null() {
                    let _ = CloseHandle(tx_event);
                }
                let _ = CloseHandle(handle);
                return Err("创建 Windows OVERLAPPED 事件句柄失败".into());
            }
            Ok(HidHandle {
                handle,
                rx_event,
                tx_event,
            })
        }
    }

    impl HidHandle {
        pub fn write_report(&self, payload: &[u8; HID_REPORT_PAYLOAD_LEN]) -> Result<(), String> {
            let mut buf = [0u8; WIN_REPORT_BYTE_LEN];
            buf[0] = 0x00;
            buf[1..].copy_from_slice(payload);
            unsafe {
                let _ = ResetEvent(self.tx_event);
                let mut ov = Overlapped {
                    internal: 0,
                    internal_high: 0,
                    offset: 0,
                    offset_high: 0,
                    h_event: self.tx_event,
                };
                let mut written = 0u32;
                let ok = WriteFile(
                    self.handle,
                    buf.as_ptr().cast(),
                    buf.len() as u32,
                    &mut written,
                    &mut ov,
                );
                if ok == 0 {
                    let err = GetLastError();
                    if err != ERROR_IO_PENDING {
                        return Err(format!("H7-TOOL HID 写入失败 (Win32 {err})"));
                    }
                    let wait = WaitForSingleObject(self.tx_event, 500);
                    if wait != WAIT_OBJECT_0 {
                        let _ = CancelIoEx(self.handle, &mut ov);
                        return Err("H7-TOOL HID 写入超时".into());
                    }
                    if GetOverlappedResult(self.handle, &mut ov, &mut written, 0) == 0 {
                        return Err(format!(
                            "H7-TOOL HID 写入结果失败 (Win32 {})",
                            GetLastError()
                        ));
                    }
                }
                Ok(())
            }
        }

        pub fn read_report(
            &self,
            out: &mut [u8; HID_REPORT_PAYLOAD_LEN],
            timeout_ms: i32,
        ) -> Result<usize, String> {
            let mut raw = [0u8; WIN_REPORT_BYTE_LEN];
            unsafe {
                let _ = ResetEvent(self.rx_event);
                let mut ov = Overlapped {
                    internal: 0,
                    internal_high: 0,
                    offset: 0,
                    offset_high: 0,
                    h_event: self.rx_event,
                };
                let mut read_len = 0u32;
                let ok = ReadFile(
                    self.handle,
                    raw.as_mut_ptr().cast(),
                    raw.len() as u32,
                    &mut read_len,
                    &mut ov,
                );
                if ok == 0 {
                    let err = GetLastError();
                    if err != ERROR_IO_PENDING {
                        return Err(format!("H7-TOOL HID 读取失败 (Win32 {err})"));
                    }
                    let wait = WaitForSingleObject(self.rx_event, timeout_ms.max(0) as u32);
                    if wait == WAIT_TIMEOUT {
                        let _ = CancelIoEx(self.handle, &mut ov);
                        let _ = GetOverlappedResult(self.handle, &mut ov, &mut read_len, 1);
                        return Ok(0);
                    }
                    if wait != WAIT_OBJECT_0 {
                        let _ = CancelIoEx(self.handle, &mut ov);
                        return Err("H7-TOOL HID 读取等待失败".into());
                    }
                    if GetOverlappedResult(self.handle, &mut ov, &mut read_len, 0) == 0 {
                        return Err(format!(
                            "H7-TOOL HID 设备已断开 (Win32 {})",
                            GetLastError()
                        ));
                    }
                }
                let n = read_len as usize;
                if n <= 1 {
                    return Ok(0);
                }
                let copy_n = (n - 1).min(HID_REPORT_PAYLOAD_LEN);
                out[..copy_n].copy_from_slice(&raw[1..1 + copy_n]);
                Ok(copy_n)
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::*;

    pub fn enumerate_devices() -> Vec<HidEnumEntry> {
        Vec::new()
    }

    pub struct HidHandle;

    pub fn open_device(_path: &str) -> Result<HidHandle, String> {
        Err("当前操作系统暂不支持 H7-TOOL USB HID".into())
    }

    impl HidHandle {
        pub fn write_report(&self, _payload: &[u8; HID_REPORT_PAYLOAD_LEN]) -> Result<(), String> {
            Err("unsupported OS".into())
        }

        pub fn read_report(
            &self,
            _out: &mut [u8; HID_REPORT_PAYLOAD_LEN],
            _timeout_ms: i32,
        ) -> Result<usize, String> {
            Err("unsupported OS".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_monitor_core::{ArbBaud, DataBaud};

    #[test]
    fn modbus_crc16_matches_live_h7tool_capture() {
        // Captured live from H7-TOOL V2.33: Write 0xFF7F = 0x000D -> CRC 49 C3
        let req = build_write_single_reg_req(0xFF7F, 0x000D);
        assert_eq!(req, vec![0x01, 0x06, 0xFF, 0x7F, 0x00, 0x0D, 0x49, 0xC3]);
        assert!(verify_modbus_crc(&req));

        // Captured live: Read 0x0330 x 17 -> CRC 85 8D
        let rreq = build_read_holding_regs_req(0x0330, 17);
        assert_eq!(rreq, vec![0x01, 0x03, 0x03, 0x30, 0x00, 0x11, 0x85, 0x8D]);
        assert!(verify_modbus_crc(&rreq));

        // Captured live: Poll 0x61 empty response (plen=8 -> total 18 bytes)
        let resp = [
            0x01, 0x61, 0x00, 0x03, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xBC, 0x4B,
        ];
        assert_eq!(expected_modbus_resp_len(&resp), Some(18));
        assert!(verify_modbus_crc(&resp));
    }

    #[test]
    fn fdcan_timing_solver_covers_all_standard_presets() {
        let arb_all = [
            ArbBaud::Kbps1000,
            ArbBaud::Kbps800,
            ArbBaud::Kbps500,
            ArbBaud::Kbps400,
            ArbBaud::Kbps250,
            ArbBaud::Kbps200,
            ArbBaud::Kbps125,
            ArbBaud::Kbps100,
            ArbBaud::Kbps50,
            ArbBaud::Kbps40,
            ArbBaud::Kbps25,
            ArbBaud::Kbps20,
            ArbBaud::Kbps15,
            ArbBaud::Kbps10,
            ArbBaud::Kbps5,
        ];
        let data_all = [
            DataBaud::Kbps5000,
            DataBaud::Kbps4000,
            DataBaud::Kbps2000,
            DataBaud::Kbps1000,
            DataBaud::Kbps800,
            DataBaud::Kbps500,
            DataBaud::Kbps400,
            DataBaud::Kbps250,
            DataBaud::Kbps200,
            DataBaud::Kbps125,
            DataBaud::Kbps100,
        ];
        for arb in arb_all {
            for data in data_all {
                let d = data.kbps().max(arb.kbps());
                let t = solve_h7_fdcan_timing(arb.kbps(), d)
                    .unwrap_or_else(|e| panic!("failed {arb:?}/{d}k: {e}"));
                let arb_err =
                    (t.actual_arb_bps() - (arb.kbps() as f64 * 1000.0)).abs() / (arb.kbps() as f64 * 1000.0);
                let data_err =
                    (t.actual_data_bps() - (d as f64 * 1000.0)).abs() / (d as f64 * 1000.0);
                assert!(arb_err < 0.005, "arb {arb:?} err={arb_err}: {t:?}");
                assert!(data_err < 0.005, "data {d}k err={data_err}: {t:?}");
                assert!((1..=512).contains(&t.nom_prescaler));
                assert!((2..=256).contains(&t.nom_ts1));
                assert!((2..=128).contains(&t.nom_ts2));
                assert!((1..=32).contains(&t.data_prescaler));
                assert!((1..=32).contains(&t.data_ts1));
                assert!((1..=16).contains(&t.data_ts2));
            }
        }
    }

    #[test]
    fn parses_classic_ext_rtr_and_64b_canfd_lines() {
        let rx_std = "2         , Rx, 23:37:35.222.411, STD,DATA, 0x321,      8  , C0 FF EE 00 11 22 33 EC ";
        let p = parse_h7tool_can_line(rx_std, false, false, 1000).unwrap();
        assert_eq!(p.frame.direction, FrameDirection::Rx);
        assert_eq!(p.frame.id, 0x321);
        assert!(!p.frame.is_extended);
        assert!(!p.frame.is_remote);
        assert!(!p.frame.is_fd);
        assert_eq!(p.frame.len, 8);
        assert_eq!(p.frame.payload(), &[0xC0, 0xFF, 0xEE, 0x00, 0x11, 0x22, 0x33, 0xEC]);
        assert_eq!(
            p.hw_time_us,
            Some((23 * 3600 + 37 * 60 + 35) * 1_000_000 + 222_411)
        );

        let rtr = "2         , Rx, 23:38:13.228.139, EXT,RTR , 0x18DAF110, 0  , ";
        let pr = parse_h7tool_can_line(rtr, true, true, 2000).unwrap();
        assert!(pr.frame.is_extended);
        assert!(pr.frame.is_remote);
        assert!(!pr.frame.is_fd);
        assert_eq!(pr.frame.id, 0x18DA_F110);
        assert_eq!(pr.frame.len, 0);

        // 64-byte CAN-FD line with 4-space separator after byte 31 (captured live from H7-TOOL)
        let mut hex64 = String::new();
        for i in 0..32u8 {
            hex64.push_str(&format!("{i:02X} "));
        }
        hex64.push_str("    ");
        for i in 32..64u8 {
            hex64.push_str(&format!("{i:02X} "));
        }
        let fd_line = format!("2 , Rx, 23:40:30.205.487, EXT,DATA, 0x18FF0001, 64 , {hex64}");
        let pf = parse_h7tool_can_line(&fd_line, true, true, 3000).unwrap();
        assert!(pf.frame.is_extended);
        assert!(pf.frame.is_fd);
        assert!(pf.frame.is_brs);
        assert_eq!(pf.frame.len, 64);
        assert_eq!(pf.frame.data[0], 0x00);
        assert_eq!(pf.frame.data[31], 0x1F);
        assert_eq!(pf.frame.data[32], 0x20);
        assert_eq!(pf.frame.data[63], 0x3F);

        // No-timestamp line
        let no_ts = "1, Rx, STD,DATA, 0x100, 2, DE AD";
        let pn = parse_h7tool_can_line(no_ts, false, false, 4567).unwrap();
        assert_eq!(pn.hw_time_us, None);
        assert_eq!(pn.frame.id, 0x100);
        assert_eq!(pn.frame.payload(), &[0xDE, 0xAD]);
    }

    #[test]
    fn decodes_stm32_fdcan_ecr_and_psr() {
        // Captured live: Normal idle (ECR=0, PSR=0x070F)
        let normal = [0x3DCC, 0xCCCD, 0x0000, 0x0000, 0x0000, 0x070F];
        assert_eq!(
            decode_h7_status_regs(&normal),
            Some(H7BusStatus {
                bus_state: BusState::Normal,
                tec: 0,
                rec: 0,
                rx_fd_seen: false,
                rx_brs_seen: false,
            })
        );

        // Captured live: Error Passive + Warning (ECR=0x00100080 -> TEC=128, PSR=0x0016077F)
        let passive = [0x0000, 0x0000, 0x0010, 0x0080, 0x0016, 0x077F];
        assert_eq!(
            decode_h7_status_regs(&passive),
            Some(H7BusStatus {
                bus_state: BusState::Passive,
                tec: 128,
                rec: 0,
                rx_fd_seen: false,
                rx_brs_seen: false,
            })
        );

        // Bus-Off + CAN-FD BRS seen (PSR bit 7, bit 12, bit 13 = 1; ECR RP=1 + TEC=248)
        let bo = [0, 0, 0x0000, 0x80F8, 0x0000, 0x3780];
        assert_eq!(
            decode_h7_status_regs(&bo),
            Some(H7BusStatus {
                bus_state: BusState::BusOff,
                tec: 248,
                rec: 128,
                rx_fd_seen: true,
                rx_brs_seen: true,
            })
        );
    }

    #[test]
    fn formats_lua_can_send_correctly() {
        let f = CanFrame::new(0, 0x123, &[0x00, 0x11, 0xAB, 0xFF]).unwrap();
        assert_eq!(
            format_lua_can_send(&f),
            r#"can_bus("send",0,0,0x123,"\x00\x11\xAB\xFF")"#
        );

        let mut ext_rtr = CanFrame::new(0, 0x18DA_F110, &[]).unwrap();
        ext_rtr.is_extended = true;
        ext_rtr.is_remote = true;
        assert_eq!(
            format_lua_can_send(&ext_rtr),
            r#"can_bus("send",1,1,0x18DAF110,"")"#
        );
    }
}
