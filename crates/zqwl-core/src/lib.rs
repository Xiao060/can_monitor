pub mod store;

use std::fmt;

use serde::{Deserialize, Serialize};

pub const ZQWL_USB_VID: u16 = 0x3562;
pub const ZQWL_CAN_CLOCK_HZ: u64 = 60_000_000;
pub const MAX_HW_FILTERS_PER_CHANNEL: u8 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    CanFd2Ch, // PID 0x0100 (e.g. ZQWL-UCANFD-200U / 200C)
    CanFd1Ch, // PID 0x0101
    Can2Ch,   // PID 0x0102
    Can1Ch,   // PID 0x0103
    Can4Ch,   // PID 0x0104
    CanFd4Ch, // PID 0x0105
}

impl DeviceKind {
    pub fn from_vid_pid(vid: u16, pid: u16) -> Option<Self> {
        if vid != ZQWL_USB_VID {
            return None;
        }
        match pid {
            0x0100 => Some(Self::CanFd2Ch),
            0x0101 => Some(Self::CanFd1Ch),
            0x0102 => Some(Self::Can2Ch),
            0x0103 => Some(Self::Can1Ch),
            0x0104 => Some(Self::Can4Ch),
            0x0105 => Some(Self::CanFd4Ch),
            _ => None,
        }
    }

    pub fn channel_count(self) -> u8 {
        match self {
            Self::Can1Ch | Self::CanFd1Ch => 1,
            Self::Can2Ch | Self::CanFd2Ch => 2,
            Self::Can4Ch | Self::CanFd4Ch => 4,
        }
    }

    pub fn supports_fd(self) -> bool {
        matches!(self, Self::CanFd1Ch | Self::CanFd2Ch | Self::CanFd4Ch)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CanFd2Ch => "2ch CANFD",
            Self::CanFd1Ch => "1ch CANFD",
            Self::Can2Ch => "2ch CAN",
            Self::Can1Ch => "1ch CAN",
            Self::Can4Ch => "4ch CAN",
            Self::CanFd4Ch => "4ch CANFD",
        }
    }
}

pub fn is_valid_can_len(len: u8, is_fd: bool) -> bool {
    if !is_fd {
        len <= 8
    } else {
        matches!(len, 0..=8 | 12 | 16 | 20 | 24 | 32 | 48 | 64)
    }
}

pub fn is_valid_wire_dlc_len(len: u8) -> bool {
    matches!(len, 0..=8 | 12 | 16 | 20 | 24 | 32 | 48 | 64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FrameDirection {
    Rx,
    Tx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanFrame {
    pub timestamp_us: u64,
    pub id: u32,
    pub channel: u8,
    pub len: u8,
    pub is_extended: bool,
    pub is_remote: bool,
    pub is_fd: bool,
    pub is_brs: bool,
    pub single_shot: bool,
    pub direction: FrameDirection,
    pub data: [u8; 64],
}

impl CanFrame {
    pub fn new(channel: u8, id: u32, payload: &[u8]) -> Result<Self, &'static str> {
        if channel > 7 {
            return Err("channel out of range 0..=7");
        }
        if payload.len() > 64 || !is_valid_wire_dlc_len(payload.len() as u8) {
            return Err("invalid CAN/CAN-FD payload length");
        }
        let mut data = [0u8; 64];
        data[..payload.len()].copy_from_slice(payload);
        let is_fd = payload.len() > 8;
        let is_extended = id > 0x7FF;
        Ok(Self {
            timestamp_us: 0,
            id,
            channel,
            len: payload.len() as u8,
            is_extended,
            is_remote: false,
            is_fd,
            is_brs: is_fd,
            single_shot: false,
            direction: FrameDirection::Tx,
            data,
        })
    }

    pub fn payload(&self) -> &[u8] {
        &self.data[..(self.len as usize).min(64)]
    }

    /// Estimates physical bus airtime in microseconds (including ~10% stuff margin).
    /// Used both for bus-load percentage calculation and TX FIFO overflow pacing.
    pub fn estimate_airtime_us(&self, arb_kbps: u32, data_kbps: u32) -> f64 {
        let arb = arb_kbps.max(1) as f64;
        let data = data_kbps.max(1) as f64;
        let payload_bits = (self.len as f64) * 8.0;
        if !self.is_fd {
            let base_bits = if self.is_extended { 67.0 } else { 47.0 };
            let total_bits = (base_bits + payload_bits) * 1.10;
            total_bits * 1000.0 / arb
        } else {
            let arb_bits = if self.is_extended { 52.0 } else { 32.0 };
            let crc_bits = if self.len <= 16 { 27.0 } else { 32.0 };
            let data_bits = (5.0 + payload_bits + crc_bits) * 1.10;
            let data_rate = if self.is_brs { data } else { arb };
            (arb_bits * 1.05 * 1000.0 / arb) + (data_bits * 1000.0 / data_rate)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusState {
    Normal = 0,
    Warning = 1,
    Passive = 2,
    BusOff = 3,
}

impl BusState {
    pub fn from_bits(bits: u8) -> Self {
        match bits & 0x03 {
            0 => Self::Normal,
            1 => Self::Warning,
            2 => Self::Passive,
            _ => Self::BusOff,
        }
    }
}

impl fmt::Display for BusState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Normal => write!(f, "Normal"),
            Self::Warning => write!(f, "Warning"),
            Self::Passive => write!(f, "Passive"),
            Self::BusOff => write!(f, "Bus-Off"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChannelHeartbeat {
    pub enabled: bool,
    pub bus_state: Option<BusState>,
    pub tx_fps: u16,
    pub rx_fps: u16,
    pub tec: u8,
    pub rec: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub timestamp_us: u64,
    pub channel_count: u8,
    pub channels: [ChannelHeartbeat; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ArbBaud {
    Kbps1000 = 0x0,
    Kbps800 = 0x1,
    Kbps500 = 0x2,
    Kbps400 = 0x3,
    Kbps250 = 0x4,
    Kbps200 = 0x5,
    Kbps125 = 0x6,
    Kbps100 = 0x7,
    Kbps50 = 0x8,
    Kbps40 = 0x9,
    Kbps25 = 0xA,
    Kbps20 = 0xB,
    Kbps15 = 0xC,
    Kbps10 = 0xD,
    Kbps5 = 0xE,
}

impl ArbBaud {
    pub fn from_code(code: u8) -> Option<Self> {
        match code & 0x0F {
            0x0 => Some(Self::Kbps1000),
            0x1 => Some(Self::Kbps800),
            0x2 => Some(Self::Kbps500),
            0x3 => Some(Self::Kbps400),
            0x4 => Some(Self::Kbps250),
            0x5 => Some(Self::Kbps200),
            0x6 => Some(Self::Kbps125),
            0x7 => Some(Self::Kbps100),
            0x8 => Some(Self::Kbps50),
            0x9 => Some(Self::Kbps40),
            0xA => Some(Self::Kbps25),
            0xB => Some(Self::Kbps20),
            0xC => Some(Self::Kbps15),
            0xD => Some(Self::Kbps10),
            0xE => Some(Self::Kbps5),
            _ => None,
        }
    }

    pub fn from_kbps(kbps: u32) -> Option<Self> {
        match kbps {
            1000 => Some(Self::Kbps1000),
            800 => Some(Self::Kbps800),
            500 => Some(Self::Kbps500),
            400 => Some(Self::Kbps400),
            250 => Some(Self::Kbps250),
            200 => Some(Self::Kbps200),
            125 => Some(Self::Kbps125),
            100 => Some(Self::Kbps100),
            50 => Some(Self::Kbps50),
            40 => Some(Self::Kbps40),
            25 => Some(Self::Kbps25),
            20 => Some(Self::Kbps20),
            15 => Some(Self::Kbps15),
            10 => Some(Self::Kbps10),
            5 => Some(Self::Kbps5),
            _ => None,
        }
    }

    pub fn kbps(self) -> u32 {
        match self {
            Self::Kbps1000 => 1000,
            Self::Kbps800 => 800,
            Self::Kbps500 => 500,
            Self::Kbps400 => 400,
            Self::Kbps250 => 250,
            Self::Kbps200 => 200,
            Self::Kbps125 => 125,
            Self::Kbps100 => 100,
            Self::Kbps50 => 50,
            Self::Kbps40 => 40,
            Self::Kbps25 => 25,
            Self::Kbps20 => 20,
            Self::Kbps15 => 15,
            Self::Kbps10 => 10,
            Self::Kbps5 => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DataBaud {
    Kbps5000 = 0x0,
    Kbps4000 = 0x1,
    Kbps2000 = 0x2,
    Kbps1000 = 0x3,
    Kbps800 = 0x4,
    Kbps500 = 0x5,
    Kbps400 = 0x6,
    Kbps250 = 0x7,
    Kbps200 = 0x8,
    Kbps125 = 0x9,
    Kbps100 = 0xA,
}

impl DataBaud {
    pub fn from_code(code: u8) -> Option<Self> {
        match code & 0x0F {
            0x0 => Some(Self::Kbps5000),
            0x1 => Some(Self::Kbps4000),
            0x2 => Some(Self::Kbps2000),
            0x3 => Some(Self::Kbps1000),
            0x4 => Some(Self::Kbps800),
            0x5 => Some(Self::Kbps500),
            0x6 => Some(Self::Kbps400),
            0x7 => Some(Self::Kbps250),
            0x8 => Some(Self::Kbps200),
            0x9 => Some(Self::Kbps125),
            0xA => Some(Self::Kbps100),
            _ => None,
        }
    }

    pub fn from_kbps(kbps: u32) -> Option<Self> {
        match kbps {
            5000 => Some(Self::Kbps5000),
            4000 => Some(Self::Kbps4000),
            2000 => Some(Self::Kbps2000),
            1000 => Some(Self::Kbps1000),
            800 => Some(Self::Kbps800),
            500 => Some(Self::Kbps500),
            400 => Some(Self::Kbps400),
            250 => Some(Self::Kbps250),
            200 => Some(Self::Kbps200),
            125 => Some(Self::Kbps125),
            100 => Some(Self::Kbps100),
            _ => None,
        }
    }

    pub fn kbps(self) -> u32 {
        match self {
            Self::Kbps5000 => 5000,
            Self::Kbps4000 => 4000,
            Self::Kbps2000 => 2000,
            Self::Kbps1000 => 1000,
            Self::Kbps800 => 800,
            Self::Kbps500 => 500,
            Self::Kbps400 => 400,
            Self::Kbps250 => 250,
            Self::Kbps200 => 200,
            Self::Kbps125 => 125,
            Self::Kbps100 => 100,
        }
    }
}

/// Custom CAN timing matching ZQWL V1.05 60 MHz formula:
/// Baud = 60_000_000 / ((sjw + 1) + (tseg1 + 1) + (tseg2 + 1)) / brp
/// SMP  = ((sjw + 1) + (tseg1 + 1)) / ((sjw + 1) + (tseg1 + 1) + (tseg2 + 1))
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomTiming {
    pub sjw: u8,   // 0..=3
    pub tseg1: u8, // 0..=15
    pub tseg2: u8, // 0..=7
    pub brp: u16,  // 1..=1024
}

impl CustomTiming {
    pub fn is_valid(&self) -> bool {
        self.sjw <= 3 && self.tseg1 <= 15 && self.tseg2 <= 7 && (1..=0x0400).contains(&self.brp)
    }

    pub fn total_tq(&self) -> u32 {
        (self.sjw as u32 + 1) + (self.tseg1 as u32 + 1) + (self.tseg2 as u32 + 1)
    }

    pub fn baud_hz(&self) -> Option<f64> {
        if !self.is_valid() {
            return None;
        }
        Some(ZQWL_CAN_CLOCK_HZ as f64 / (self.total_tq() as f64 * self.brp as f64))
    }

    pub fn sample_point_pct(&self) -> Option<f64> {
        if !self.is_valid() {
            return None;
        }
        let num = (self.sjw as u32 + 1) + (self.tseg1 as u32 + 1);
        Some(100.0 * num as f64 / self.total_tq() as f64)
    }

    pub fn solve(target_baud_hz: u32, target_sp_pct: f64) -> Option<Self> {
        if target_baud_hz == 0 {
            return None;
        }
        let mut best: Option<(f64, Self)> = None;
        for sjw in 0..=3u8 {
            for tseg1 in 0..=15u8 {
                for tseg2 in 0..=7u8 {
                    let tq = (sjw as u64 + 1) + (tseg1 as u64 + 1) + (tseg2 as u64 + 1);
                    let denom = target_baud_hz as u64 * tq;
                    let brp = ((ZQWL_CAN_CLOCK_HZ + denom / 2) / denom).clamp(1, 0x0400) as u16;
                    let candidate = Self {
                        sjw,
                        tseg1,
                        tseg2,
                        brp,
                    };
                    let actual_baud = candidate.baud_hz()?;
                    let actual_sp = candidate.sample_point_pct()?;
                    let baud_err = (actual_baud - target_baud_hz as f64).abs() / target_baud_hz as f64;
                    let sp_err = (actual_sp - target_sp_pct).abs() / 100.0;
                    let score = baud_err * 1000.0 + sp_err + (1.0 / tq as f64) * 0.001;
                    if best.is_none_or(|(b, _)| score < b) {
                        best = Some((score, candidate));
                    }
                }
            }
        }
        best.map(|(_, c)| c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanChannelConfig {
    pub channel: u8,
    pub use_custom_baud: bool,
    pub arb_baud: ArbBaud,
    pub data_baud: DataBaud,
    pub arb_timing: CustomTiming,
    pub data_timing: CustomTiming,
    pub filter_master_enable: bool,
    #[serde(default)]
    pub term_120_ohm: bool,
    pub reserved: [u8; 2],
}

impl CanChannelConfig {
    pub fn preset(channel: u8, arb_baud: ArbBaud, data_baud: DataBaud) -> Self {
        Self {
            channel,
            use_custom_baud: false,
            arb_baud,
            data_baud,
            arb_timing: CustomTiming::default(),
            data_timing: CustomTiming::default(),
            filter_master_enable: false,
            term_120_ohm: false,
            reserved: [0, 0],
        }
    }

    pub fn effective_arb_kbps(&self) -> u32 {
        if self.use_custom_baud
            && let Some(hz) = self.arb_timing.baud_hz()
        {
            return (hz / 1000.0).round().max(1.0) as u32;
        }
        self.arb_baud.kbps()
    }

    pub fn effective_data_kbps(&self) -> u32 {
        if self.use_custom_baud
            && let Some(hz) = self.data_timing.baud_hz()
        {
            return (hz / 1000.0).round().max(1.0) as u32;
        }
        self.data_baud.kbps()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareFilter {
    pub channel: u8,
    pub group: u8,
    pub enabled: bool,
    pub is_extended: bool,
    pub acceptance_id: u32,
    pub mask: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SystemControl {
    pub save_to_flash: bool,
    pub reset: bool,
    pub channel_enable: [bool; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub model: String,
    pub firmware: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_timing_solves_common_rates() {
        let t500k = CustomTiming::solve(500_000, 80.0).unwrap();
        assert!((t500k.baud_hz().unwrap() - 500_000.0).abs() < 1.0);
        assert!((t500k.sample_point_pct().unwrap() - 80.0).abs() < 5.0);

        let t5m = CustomTiming::solve(5_000_000, 75.0).unwrap();
        assert!((t5m.baud_hz().unwrap() - 5_000_000.0).abs() < 1.0);
        assert!((t5m.sample_point_pct().unwrap() - 75.0).abs() < 5.0);
    }

    #[test]
    fn valid_lengths_match_can_and_canfd() {
        for n in 0..=8 {
            assert!(is_valid_can_len(n, false));
            assert!(is_valid_can_len(n, true));
        }
        assert!(!is_valid_can_len(12, false));
        assert!(is_valid_can_len(12, true));
        assert!(!is_valid_can_len(13, true));
        assert!(is_valid_can_len(64, true));
        assert!(!is_valid_can_len(65, true));
    }
}
