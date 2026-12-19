//! Pure-Rust cross-platform native USB HID driver for TOSUN TSMaster CAN / CAN-FD analyzers
//! (`VID 0x5453`), requiring **zero** external `.so` / `.dll` SDK libraries.
//!
//! Wire protocol (verified against TOSUN TC1016 / `TOSUN HS CANFD4.LIN2` hardware):
//! - Transport: USB HID Interrupt IN/OUT, 1024-byte report with Report ID `0xAA`
//!   - Byte `0`: `0xAA` (HID Report ID)
//!   - Byte `1`: rolling `u8` packet sequence number
//!   - Bytes `2..1024`: packed sub-records `[cmd: u16 LE][len: u16 LE][payload: len - 4 bytes]...`
//!     terminated by `cmd == 0x0000`, XORed symmetrically with `HID_XOR_MASK` (1022 bytes).
//! - OS HID access (zero external Cargo dependencies):
//!   - Linux: `/dev/hidrawX` (full-duplex `poll` + `read` / `write`), with automatic `USBDEVFS_CONNECT`
//!     recovery if a previous `libTSCAN`/`libusb` process left the kernel `usbhid` driver detached.
//!   - Windows: built-in `setupapi.dll` + `hid.dll` + `kernel32.dll` (`CreateFileW` + `OVERLAPPED`
//!     `ReadFile`/`WriteFile` + `HidD_SetNumInputBuffers(512)`), dynamically resolved via `LoadLibraryA`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use can_monitor_core::{BusState, CanFrame, DeviceKind, FrameDirection};

use crate::tsmaster::{
    LFDM_ACK_OFF, LFDM_NORMAL, LFDT_CAN, LFDT_ISO_CAN, MASK_CAN_PROP_DIR_TX, MASK_CAN_PROP_ERROR,
    MASK_CAN_PROP_EXTEND, MASK_CAN_PROP_REMOTE, MASK_CANFD_PROP_IS_BRS, MASK_CANFD_PROP_IS_FD,
    TOSUN_USB_VID, TSMASTER_PREFIX, TsMasterDeviceInfo, TsMasterEvent, dlc_to_len, len_to_dlc,
};

pub const TOSUN_CANFD_CLOCK_HZ: u32 = 40_000_000;

const HID_REPORT_ID: u8 = 0xAA;
const HID_PACKET_LEN: usize = 1024;
const HID_BODY_LEN: usize = 1022;

// Host -> Device sub-record command IDs
const TX_CMD_SESSION: u16 = 0x0001;
const TX_CMD_CAN_CLASSIC: u16 = 0x0005;
const TX_CMD_CANFD: u16 = 0x000E;
const TX_CMD_CONFIG_CANFD: u16 = 0x000F;
/// Mandatory 1 Hz host keep-alive & initial device info trigger (`TransmitKeepAliveMessage`).
/// Without a periodic `0x0019` every ~1 s, TOSUN firmware stops streaming RX after ~10 s.
const TX_CMD_KEEPALIVE: u16 = 0x0019;

const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);

// Device -> Host sub-record command IDs
const RX_CMD_HEARTBEAT: u16 = 0x0001;
const RX_CMD_DEVICE_INFO: u16 = 0x0002;
const RX_CMD_CAN_CLASSIC: u16 = 0x0003;
const RX_CMD_CANFD_64: u16 = 0x000C;
const RX_CMD_CONFIG_ACK: u16 = 0x000D;
const RX_CMD_CANFD_32: u16 = 0x000E;
const RX_CMD_CANFD_20: u16 = 0x000F;
const RX_CMD_CANFD_8_OR_ERR: u16 = 0x0010;
const RX_CMD_TIMESTAMP: u16 = 0x0018;

const RX_QUEUE_CAPACITY: usize = 65_536;

/// Static 1022-byte symmetric XOR mask applied to bytes `2..1024` of every 1024-byte TOSUN HID
/// report (Report ID `0xAA`).
const HID_XOR_MASK: [u8; HID_BODY_LEN] = [
    0x6B, 0x30, 0x42, 0x1F, 0x62, 0x84, 0xDD, 0x36, 0x31, 0x40, 0x0E, 0xB2, 0xC5, 0x4F, 0xE9, 0xB2,
    0x5C, 0x09, 0x71, 0xAA, 0x9D, 0xF3, 0xD9, 0x20, 0x9D, 0xE8, 0x98, 0xB7, 0xD6, 0xF3, 0x4A, 0xF9,
    0xA3, 0xA2, 0x1B, 0x7E, 0x78, 0xAD, 0x76, 0x90, 0xCB, 0xA2, 0xC7, 0xBE, 0x19, 0x87, 0x76, 0x63,
    0x40, 0x46, 0x53, 0xD4, 0x15, 0x4F, 0x96, 0x1C, 0xA6, 0x62, 0x53, 0x1E, 0x82, 0x86, 0x3A, 0xFF,
    0x43, 0x0F, 0xD4, 0x29, 0x22, 0xB6, 0x16, 0x33, 0xBF, 0x09, 0xBE, 0x68, 0x79, 0xB3, 0x10, 0x53,
    0x49, 0x72, 0x92, 0x89, 0x96, 0x2C, 0xDB, 0x47, 0x2A, 0x64, 0xB2, 0xA4, 0xB3, 0x23, 0x5F, 0xD8,
    0xC2, 0xFF, 0x23, 0x9B, 0x23, 0xC5, 0x68, 0x23, 0x5B, 0xEB, 0x3E, 0x94, 0xC2, 0x06, 0xC5, 0xE5,
    0xE4, 0x7A, 0xF5, 0xB7, 0x26, 0x0E, 0x08, 0x02, 0x27, 0xDC, 0x2C, 0x65, 0x42, 0xF6, 0x1A, 0x67,
    0x38, 0x8B, 0x76, 0x3D, 0xCC, 0x0A, 0x6B, 0x98, 0x04, 0xC7, 0x74, 0xB1, 0x51, 0xA9, 0x3E, 0xCA,
    0xEC, 0x5C, 0x93, 0x32, 0xC0, 0x99, 0x87, 0x5A, 0xFF, 0x26, 0x91, 0x07, 0xDA, 0x08, 0x13, 0x44,
    0x99, 0x24, 0xA5, 0xAC, 0x02, 0x75, 0x09, 0x60, 0xE1, 0x77, 0xC9, 0x4C, 0xCB, 0xEC, 0x87, 0x07,
    0x29, 0x64, 0x81, 0xE0, 0x2B, 0x4E, 0xEB, 0xD7, 0xB3, 0xCD, 0x08, 0x52, 0x8D, 0xF1, 0x03, 0x49,
    0x61, 0x51, 0xD1, 0xC0, 0x0C, 0x68, 0x60, 0x79, 0x4B, 0xCE, 0xB9, 0xF6, 0xC4, 0x74, 0xA9, 0x33,
    0x50, 0x94, 0x43, 0x7C, 0x3A, 0x88, 0x7F, 0x1F, 0x67, 0xE1, 0x9E, 0x6C, 0xCE, 0x4A, 0xEF, 0x65,
    0x7C, 0x81, 0x55, 0x99, 0xCE, 0x68, 0x1D, 0x01, 0x6D, 0x7D, 0xDD, 0x82, 0xAD, 0x73, 0x27, 0xA9,
    0x03, 0xE3, 0xD5, 0x58, 0x97, 0x09, 0x5C, 0xA7, 0x4F, 0xB0, 0x60, 0x49, 0x3D, 0x71, 0x50, 0x51,
    0xFB, 0x42, 0x9A, 0x51, 0x75, 0x15, 0x85, 0x48, 0x7A, 0xCB, 0x29, 0x24, 0xDC, 0x18, 0x69, 0x79,
    0xD6, 0xCB, 0xCF, 0x1D, 0xE0, 0x0D, 0xFC, 0x4F, 0x04, 0xF3, 0x3B, 0x68, 0xCA, 0x87, 0x8B, 0xEB,
    0xE7, 0x3D, 0xB2, 0x8A, 0xB4, 0xD9, 0xDB, 0x29, 0xED, 0x4C, 0x58, 0x59, 0x34, 0x93, 0x12, 0x41,
    0x35, 0xDE, 0x3F, 0x81, 0x7D, 0xF4, 0x27, 0xD4, 0xEE, 0x71, 0xE0, 0x1F, 0xB5, 0x95, 0x59, 0xD8,
    0x67, 0x73, 0x11, 0xF6, 0x3D, 0x35, 0x9D, 0x93, 0x0B, 0x81, 0x89, 0x59, 0xF7, 0x86, 0x01, 0x6A,
    0xFC, 0x69, 0xF5, 0x80, 0x2D, 0x10, 0x8F, 0x79, 0xAF, 0x53, 0xC9, 0xFD, 0xCB, 0x4C, 0x2C, 0xDF,
    0x4A, 0xDF, 0x1D, 0x5B, 0x48, 0x48, 0x8F, 0xFA, 0x6F, 0x97, 0x8B, 0x52, 0xBC, 0xB9, 0x0F, 0x58,
    0xBB, 0xED, 0x88, 0x77, 0x45, 0x03, 0x45, 0x27, 0x11, 0x69, 0x6D, 0xB5, 0x89, 0xBE, 0xB9, 0x99,
    0x28, 0x4A, 0x49, 0xB5, 0xB8, 0xA8, 0xB0, 0x06, 0x4F, 0xBB, 0x53, 0x89, 0xAD, 0x78, 0x69, 0x67,
    0x65, 0x7F, 0xFD, 0xF4, 0x01, 0xFF, 0x89, 0xFB, 0xFC, 0x6A, 0x1D, 0x55, 0x79, 0xF8, 0x32, 0x27,
    0xF3, 0x14, 0x60, 0xE2, 0xE3, 0xDD, 0x1E, 0xA2, 0xCD, 0xDE, 0xC2, 0x36, 0xBD, 0x0E, 0x10, 0xB4,
    0x72, 0x28, 0x6E, 0xF3, 0x7F, 0xA2, 0x78, 0x2C, 0x44, 0x40, 0xEA, 0xFE, 0x39, 0xE4, 0x62, 0xD0,
    0xE1, 0x19, 0xE5, 0x22, 0x0A, 0x95, 0x3A, 0x9B, 0xA6, 0x11, 0x9E, 0x69, 0xDD, 0xEB, 0x5C, 0x1C,
    0x6F, 0x25, 0x1E, 0xBF, 0xD3, 0x60, 0xCD, 0x5B, 0x43, 0xBD, 0x20, 0xD4, 0xA7, 0x84, 0x42, 0x93,
    0x26, 0x26, 0x4D, 0xCA, 0x2E, 0x0C, 0xD4, 0x46, 0x9F, 0x2A, 0x21, 0xC3, 0x77, 0xE9, 0xF6, 0x8C,
    0xF1, 0x90, 0xEF, 0x34, 0xD2, 0x29, 0x9F, 0x03, 0x57, 0x44, 0x7E, 0x42, 0xCA, 0x7E, 0x38, 0x69,
    0x0F, 0x84, 0x35, 0xED, 0x4B, 0x5E, 0xE2, 0x64, 0xEF, 0x83, 0x4A, 0x26, 0xD7, 0x17, 0x01, 0x66,
    0x02, 0x38, 0x9C, 0x58, 0x07, 0x3E, 0xAC, 0xDD, 0x6D, 0x67, 0x56, 0x8F, 0xA5, 0x88, 0xB8, 0x89,
    0x50, 0x23, 0x5E, 0x71, 0xA0, 0x34, 0x1F, 0xFF, 0x39, 0x35, 0xDD, 0x33, 0xEB, 0x4A, 0x8F, 0xC0,
    0x08, 0x3C, 0x82, 0x20, 0x7D, 0x3F, 0xA9, 0xF2, 0x26, 0x6E, 0x34, 0x74, 0x2F, 0x26, 0x15, 0xCD,
    0x5D, 0xD6, 0x80, 0x6D, 0xBC, 0xB7, 0x33, 0x34, 0x15, 0xE7, 0x99, 0x17, 0xB8, 0x76, 0xDF, 0x1B,
    0xBA, 0xF5, 0xFD, 0x2C, 0x7F, 0xD3, 0xBD, 0x07, 0xDF, 0x7F, 0xDB, 0xAF, 0xEC, 0x62, 0xA5, 0xE3,
    0xD4, 0x6B, 0xA2, 0xD8, 0x3F, 0x54, 0xFD, 0xE8, 0x6E, 0x6F, 0x1E, 0x60, 0xF3, 0x11, 0x06, 0x4C,
    0x58, 0x79, 0xB7, 0x16, 0x8A, 0x91, 0xA6, 0x4D, 0x2E, 0xD3, 0xF7, 0x03, 0x0D, 0x25, 0x8A, 0xB7,
    0x53, 0xC9, 0x43, 0xF3, 0x4C, 0x55, 0x3C, 0xFB, 0x40, 0x5F, 0xBE, 0x66, 0xFF, 0xDB, 0xEF, 0x5F,
    0xF6, 0x9F, 0x2C, 0x04, 0x8D, 0xEB, 0xBC, 0xCA, 0xAB, 0x99, 0xEE, 0xE0, 0xEF, 0xF7, 0xF3, 0x69,
    0xE8, 0xF8, 0xFD, 0x94, 0x4A, 0x35, 0x54, 0x84, 0x28, 0xE0, 0xE0, 0x2A, 0xFA, 0x42, 0x82, 0xBF,
    0xAF, 0xE7, 0x1C, 0x5B, 0x0E, 0x20, 0xDA, 0x30, 0x8E, 0x0F, 0xBD, 0x47, 0xAD, 0xE9, 0x9C, 0xD2,
    0x65, 0xDB, 0xA3, 0x75, 0x32, 0x88, 0xAB, 0x10, 0x10, 0xB5, 0x4E, 0xB0, 0x93, 0x09, 0x62, 0xD2,
    0x8E, 0xC0, 0xB4, 0x1C, 0x6B, 0xDE, 0x3E, 0x00, 0x82, 0xD0, 0xFD, 0x09, 0x11, 0x79, 0xBB, 0x7A,
    0x08, 0x7C, 0x68, 0xC5, 0xA3, 0x1E, 0x45, 0x8A, 0x5F, 0xEF, 0xBC, 0x37, 0x48, 0x83, 0x65, 0x6F,
    0x27, 0xB0, 0x4D, 0x28, 0x8B, 0xBB, 0x9E, 0xC4, 0xF2, 0x38, 0x19, 0x2D, 0x21, 0x91, 0x80, 0x18,
    0x50, 0x3C, 0xB5, 0x7D, 0x0A, 0x98, 0x01, 0xB7, 0xB2, 0x91, 0x0A, 0x9B, 0xC3, 0x7C, 0x9C, 0x0F,
    0x6F, 0x8A, 0x49, 0x68, 0x72, 0xF5, 0x10, 0xCC, 0x7C, 0x78, 0x16, 0x0F, 0x97, 0xA8, 0xD8, 0xFD,
    0x10, 0x49, 0x3E, 0xEC, 0xF9, 0x17, 0xEC, 0xDA, 0x45, 0xE1, 0x33, 0xD7, 0x83, 0xBA, 0x9C, 0x05,
    0x3E, 0xF6, 0xFA, 0x45, 0xE6, 0xFB, 0xA8, 0x46, 0xE1, 0x6F, 0xEF, 0xFB, 0x71, 0xA2, 0xA9, 0xF1,
    0x5B, 0x4B, 0x9A, 0x0E, 0x30, 0x87, 0x91, 0xAF, 0xC5, 0xDA, 0xF8, 0x41, 0x62, 0x7B, 0x23, 0xF6,
    0x5D, 0xF6, 0x5E, 0xE9, 0x52, 0x84, 0x19, 0xD8, 0xCD, 0xB1, 0x5C, 0xB6, 0x30, 0x65, 0xE4, 0x97,
    0x09, 0x71, 0xAB, 0xCD, 0xE6, 0xDD, 0x86, 0x64, 0xF9, 0xE9, 0x29, 0x74, 0xCC, 0x91, 0x66, 0xF8,
    0xD4, 0xAA, 0xA8, 0x8B, 0x2B, 0x1D, 0x03, 0x13, 0xC7, 0x1B, 0xE4, 0x66, 0x63, 0x3C, 0x77, 0x21,
    0x42, 0x42, 0x69, 0xC7, 0xEC, 0xDE, 0x59, 0xA4, 0x6E, 0xEC, 0xA1, 0xBA, 0x5F, 0x05, 0xC5, 0xFA,
    0x45, 0x93, 0x27, 0x81, 0xD9, 0xAA, 0x01, 0x5D, 0xA0, 0xC6, 0x48, 0xCC, 0x18, 0x05, 0xD7, 0xFE,
    0xEC, 0x87, 0x9D, 0x7A, 0xED, 0xB0, 0x05, 0xD9, 0x3F, 0x64, 0xEE, 0xC7, 0xA8, 0x4D, 0x4F, 0xBF,
    0x19, 0x78, 0x10, 0xFE, 0x61, 0xB9, 0x1D, 0x70, 0x1C, 0x1C, 0xF2, 0xFD, 0x57, 0x7D, 0x01, 0xCC,
    0x84, 0xD7, 0x6B, 0xE7, 0x7D, 0x94, 0xAE, 0xAF, 0x90, 0x48, 0xA3, 0x76, 0x8F, 0x08, 0x10, 0xAB,
    0x77, 0x78, 0x33, 0x68, 0x77, 0x4E, 0xA6, 0x02, 0xE0, 0x21, 0xB4, 0x38, 0x10, 0x9F, 0x4E, 0x0F,
    0xE2, 0xB7, 0xDF, 0xA0, 0xCE, 0x82, 0x4F, 0x10, 0x09, 0x6E, 0x7D, 0x08, 0xBE, 0x52, 0x7A, 0x6A,
    0x34, 0xE8, 0x25, 0x56, 0xD8, 0x52, 0xD5, 0x6C, 0xA1, 0xA7, 0x4B, 0x32, 0xA5, 0xD8,
];

/// Reason why native HID open failed, used to decide whether `libTSCAN` fallback makes sense.
#[derive(Debug, Clone)]
pub enum NativeOpenError {
    /// No TOSUN USB HID device matched the requested URI.
    NotFound(String),
    /// Device is physically present but the OS denied read/write access (e.g. missing Linux udev).
    PermissionDenied(String),
    /// Connected TOSUN model uses a legacy non-CAN-FD protocol; try `libTSCAN` fallback.
    UnsupportedModel(String),
    /// Transport / handshake error; `libTSCAN` fallback may still be attempted if available.
    Transport(String),
}

impl NativeOpenError {
    pub fn into_message(self) -> String {
        match self {
            Self::NotFound(s)
            | Self::PermissionDenied(s)
            | Self::UnsupportedModel(s)
            | Self::Transport(s) => s,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NativeHidEnumEntry {
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: String,
    pub product: String,
    pub serial: Option<String>,
    /// OS HID device path (`/dev/hidrawX` on Linux, `\\?\hid#...` on Windows).
    pub hid_path: Option<String>,
    /// Linux `/dev/bus/usb/BBB/DDD` node for `usbhid` re-attach & permission diagnostics.
    pub usb_dev_path: Option<String>,
}

/// Decoded firmware metadata returned by `RX_CMD_DEVICE_INFO (0x0002)`.
#[derive(Debug, Clone)]
pub struct TosunHardwareInfo {
    pub hw_type: u8,
    pub model_name: &'static str,
    pub can_channels: u8,
    pub supports_fd: bool,
    pub supports_native_canfd: bool,
    pub cpu_clock_hz: u32,
    pub fw_code: Option<String>,
}

/// 1-based CAN/CAN-FD bit-timing parameters (encoded on wire as value - 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitTiming {
    pub brp: u16, // 1..=256
    pub ts1: u16, // arb: 2..=256, data: 2..=32
    pub ts2: u16, // arb: 1..=128, data: 1..=16
    pub sjw: u16, // 1..=ts2
}

impl BitTiming {
    pub fn actual_baud_hz(&self, clock_hz: u32) -> f64 {
        let tq = 1 + self.ts1 as u32 + self.ts2 as u32;
        clock_hz as f64 / (self.brp as f64 * tq as f64)
    }

    pub fn sample_point_pct(&self) -> f64 {
        let tq = 1 + self.ts1 as u32 + self.ts2 as u32;
        (1 + self.ts1 as u32) as f64 * 100.0 / tq as f64
    }

    fn to_wire_bytes(self) -> [u8; 4] {
        [
            self.brp.saturating_sub(1).min(255) as u8,
            self.ts1.saturating_sub(1).min(255) as u8,
            self.ts2.saturating_sub(1).min(255) as u8,
            self.sjw.saturating_sub(1).min(255) as u8,
        ]
    }
}

/// Lookup table matching TOSUN's hardware type enum (`hw_type: 0..=23`).
/// Returns `(model_name, default_can_channels, supports_fd, supports_native_canfd_hid)`.
pub fn lookup_hw_model(hw_type: u8) -> (&'static str, u8, bool, bool) {
    match hw_type {
        1 => ("TS.CAN Pro", 4, false, false),
        2 => ("TS.CAN Lite1", 2, false, false),
        3 => ("TC1001", 1, false, false),
        4 => ("TL1001", 0, false, false),
        5 => ("TC1011", 1, true, true),
        6 => ("TM5011", 1, true, true),
        7 => ("TC1002", 2, false, false),
        8 => ("TC1014", 4, true, true),
        9 => ("TS.CAN FD 2517", 1, true, false),
        10 => ("TC1026", 1, true, true),
        11 => ("TC1016", 4, true, true),
        12 => ("TC1012", 1, true, true),
        13 => ("TC1013", 2, true, true),
        14 => ("TLog1002", 2, true, true),
        15 => ("TC1034", 2, true, true),
        16 => ("TC1018", 12, true, true),
        17 => ("GW2116", 2, true, true),
        18 => ("TC2115", 4, true, true),
        19 => ("MP1013", 2, true, true),
        20 => ("TC1113", 2, true, true),
        21 => ("TC1114", 4, true, true),
        22 => ("TP1013", 2, true, true),
        23 => ("TC1017", 8, true, true),
        _ => ("TOSUN Unknown", 0, false, false),
    }
}

/// Solves STM32H7/MCAN 40 MHz CAN/CAN-FD bit timing matching TOSUN's official sample-point
/// window (`70%..=80%`, preferring minimal prescaler `brp` for maximum TQ resolution).
pub fn solve_canfd_timing(baud_kbps: u32, is_data: bool) -> Result<BitTiming, String> {
    if baud_kbps < 5 || (!is_data && baud_kbps > 1_000) || (is_data && baud_kbps > 8_000) {
        return Err(format!(
            "不支持的 TOSUN {} 波特率: {baud_kbps} kbps",
            if is_data { "数据域" } else { "仲裁域" }
        ));
    }

    let target_hz = baud_kbps as u64 * 1_000;
    let clk = TOSUN_CANFD_CLOCK_HZ as u64;
    let (max_brp, max_ts1, max_ts2, target_sp) = if is_data {
        (32u16, 32u16, 16u16, 75.0f64)
    } else {
        (256u16, 256u16, 128u16, 78.5f64)
    };

    let mut best: Option<(f64, u16, f64, BitTiming)> = None;

    for brp in 1..=max_brp {
        let denom = brp as u64 * target_hz;
        let tq_rounded = ((clk + denom / 2) / denom) as u32;
        if tq_rounded < 4 || tq_rounded > (1 + max_ts1 as u32 + max_ts2 as u32) {
            continue;
        }
        let actual_hz = clk as f64 / (brp as f64 * tq_rounded as f64);
        let rel_err = ((actual_hz - target_hz as f64) / target_hz as f64).abs();
        if rel_err > 0.005 {
            continue;
        }

        // Compute ideal ts1 so `(1 + ts1) / tq` lands as close as possible to `target_sp`.
        let mut ts1 = ((tq_rounded as f64 * target_sp / 100.0).round() as i32 - 1)
            .clamp(2, max_ts1 as i32) as u16;
        let mut ts2 = tq_rounded.saturating_sub(1 + ts1 as u32) as u16;
        if ts2 < 1 {
            ts2 = 1;
            ts1 = (tq_rounded - 2) as u16;
        } else if ts2 > max_ts2 {
            ts2 = max_ts2;
            ts1 = (tq_rounded - 1 - ts2 as u32) as u16;
        }
        if ts1 < 2 || ts1 > max_ts1 || ts2 < 1 || ts2 > max_ts2 {
            continue;
        }

        let sp = (1 + ts1 as u32) as f64 * 100.0 / tq_rounded as f64;
        // Prefer exact baudrate (err ~ 0), then sample point inside [70%, 80%], then smallest brp.
        let in_window = (70.0..=80.0).contains(&sp);
        let sp_penalty = (sp - target_sp).abs() + if in_window { 0.0 } else { 50.0 };
        let sjw = ts2.min(2).max(1);
        let cand = BitTiming { brp, ts1, ts2, sjw };

        let better = match best {
            None => true,
            Some((best_err, best_brp, best_sp_pen, _)) => {
                if (rel_err - best_err).abs() > 1e-6 {
                    rel_err < best_err
                } else if (in_window && best_sp_pen >= 50.0) || (!in_window && best_sp_pen < 50.0) {
                    in_window
                } else if brp != best_brp {
                    brp < best_brp
                } else {
                    sp_penalty < best_sp_pen
                }
            }
        };
        if better {
            best = Some((rel_err, brp, sp_penalty, cand));
        }
    }

    best.map(|(_, _, _, t)| t).ok_or_else(|| {
        format!(
            "无法在 40 MHz CAN 时钟下求解 {} kbps 的合法位时序",
            baud_kbps
        )
    })
}

/// Packs one or more `(cmd, payload)` sub-records into a 1024-byte XOR-masked TOSUN HID report.
pub fn encode_hid_packet(seq: u8, records: &[(u16, &[u8])]) -> Result<[u8; HID_PACKET_LEN], String> {
    let mut body = [0u8; HID_BODY_LEN];
    let mut pos = 0usize;
    for &(cmd, payload) in records {
        let rlen = 4 + payload.len();
        if pos + rlen > HID_BODY_LEN {
            return Err(format!(
                "TOSUN HID 报文溢出: pos={pos}, record_len={rlen}, max={HID_BODY_LEN}"
            ));
        }
        body[pos..pos + 2].copy_from_slice(&cmd.to_le_bytes());
        body[pos + 2..pos + 4].copy_from_slice(&(rlen as u16).to_le_bytes());
        body[pos + 4..pos + rlen].copy_from_slice(payload);
        pos += rlen;
    }

    let mut pkt = [0u8; HID_PACKET_LEN];
    pkt[0] = HID_REPORT_ID;
    pkt[1] = seq;
    for i in 0..HID_BODY_LEN {
        pkt[2 + i] = body[i] ^ HID_XOR_MASK[i];
    }
    Ok(pkt)
}

/// Unmasks a received 1024-byte TOSUN HID report and iterates every valid `(cmd, payload)` record.
pub fn decode_hid_packet(raw: &[u8], mut on_record: impl FnMut(u16, &[u8])) {
    if raw.len() < 6 || raw[0] != HID_REPORT_ID {
        return;
    }
    let blen = (raw.len() - 2).min(HID_BODY_LEN);
    let mut body = [0u8; HID_BODY_LEN];
    for i in 0..blen {
        body[i] = raw[2 + i] ^ HID_XOR_MASK[i];
    }
    let mut pos = 0usize;
    while pos + 4 <= blen {
        let cmd = u16::from_le_bytes([body[pos], body[pos + 1]]);
        if cmd == 0 {
            break;
        }
        let rlen = u16::from_le_bytes([body[pos + 2], body[pos + 3]]) as usize;
        if rlen < 4 || pos + rlen > blen {
            break;
        }
        on_record(cmd, &body[pos + 4..pos + rlen]);
        pos += rlen;
    }
}

pub fn encode_session_payload(disconnect: bool, unix_ts: u32) -> [u8; 10] {
    let mut p = [0u8; 10];
    p[1] = if disconnect { 1 } else { 0 };
    p[2..6].copy_from_slice(&unix_ts.to_le_bytes());
    p
}

pub fn encode_config_canfd_payload(
    channel: u8,
    arb: BitTiming,
    data: BitTiming,
    term_120: bool,
    ctrl_type: u8,
    ctrl_mode: u8,
    enable: bool,
) -> [u8; 16] {
    let a = arb.to_wire_bytes();
    let d = data.to_wire_bytes();
    [
        0x00,
        0x00,
        channel,
        0x03,
        a[0],
        a[1],
        a[2],
        a[3],
        d[0],
        d[1],
        d[2],
        d[3],
        u8::from(term_120),
        ctrl_type,
        ctrl_mode,
        u8::from(enable),
    ]
}

pub fn encode_tx_classic_payload(frame: &CanFrame) -> Result<[u8; 16], String> {
    if frame.is_fd || frame.len > 8 {
        return Err("经典 CAN 发送帧长度不能超过 8 字节".into());
    }
    let mut props = 0u8;
    if frame.is_remote {
        props |= MASK_CAN_PROP_REMOTE;
    }
    if frame.is_extended {
        props |= MASK_CAN_PROP_EXTEND;
    }
    let id = if frame.is_extended {
        frame.id & 0x1FFF_FFFF
    } else {
        frame.id & 0x0000_07FF
    };
    let mut p = [0u8; 16];
    p[0] = frame.channel;
    p[1] = 0;
    p[2..6].copy_from_slice(&id.to_le_bytes());
    p[6] = props;
    p[7] = frame.len.min(8);
    let n = (frame.len as usize).min(8);
    p[8..8 + n].copy_from_slice(&frame.data[..n]);
    Ok(p)
}

pub fn encode_tx_canfd_payload(frame: &CanFrame) -> [u8; 73] {
    let mut props = 0u8;
    if frame.is_extended {
        props |= MASK_CAN_PROP_EXTEND;
    }
    let mut fd_props = MASK_CANFD_PROP_IS_FD;
    if frame.is_brs {
        fd_props |= MASK_CANFD_PROP_IS_BRS;
    }
    let id = if frame.is_extended {
        frame.id & 0x1FFF_FFFF
    } else {
        frame.id & 0x0000_07FF
    };
    let mut p = [0u8; 73];
    p[0] = frame.channel;
    p[1] = 0;
    p[2..6].copy_from_slice(&id.to_le_bytes());
    p[6] = props;
    p[7] = fd_props;
    p[8] = len_to_dlc(frame.len);
    let n = (frame.len as usize).min(64);
    p[9..9 + n].copy_from_slice(&frame.data[..n]);
    p
}

/// Parses `RX_CMD_DEVICE_INFO (0x0002)` payload (332 bytes).
pub fn parse_device_info_payload(payload: &[u8]) -> Option<TosunHardwareInfo> {
    if payload.len() < 32 {
        return None;
    }
    let hw_type = payload[16];
    let (model_name, default_ch, supports_fd, supports_native_canfd) = lookup_hw_model(hw_type);
    let cpu_clock_hz = u32::from_le_bytes([payload[28], payload[29], payload[30], payload[31]]);
    let fw_code = if payload.len() >= 76 {
        let slen = payload[68] as usize;
        if (1..=16).contains(&slen) && 69 + slen <= payload.len() {
            let bytes = &payload[69..69 + slen];
            if bytes.iter().all(|b| b.is_ascii_graphic()) {
                Some(String::from_utf8_lossy(bytes).to_string())
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let reported_ch = if payload.len() >= 84 {
        let c = u32::from_le_bytes([payload[80], payload[81], payload[82], payload[83]]);
        if (1..=16).contains(&c) {
            c as u8
        } else {
            default_ch
        }
    } else {
        default_ch
    };
    let can_channels = if reported_ch > 0 {
        reported_ch
    } else {
        default_ch.max(1)
    };
    Some(TosunHardwareInfo {
        hw_type,
        model_name,
        can_channels,
        supports_fd,
        supports_native_canfd,
        cpu_clock_hz,
        fw_code,
    })
}

/// Decodes an RX CAN/CAN-FD/Error sub-record (`0x0003`, `0x000C`, `0x000E`, `0x000F`, `0x0010`).
pub fn decode_rx_can_record(cmd: u16, payload: &[u8]) -> Option<TsMasterEvent> {
    if !matches!(
        cmd,
        RX_CMD_CAN_CLASSIC
            | RX_CMD_CANFD_64
            | RX_CMD_CANFD_32
            | RX_CMD_CANFD_20
            | RX_CMD_CANFD_8_OR_ERR
    ) || payload.len() < 16
    {
        return None;
    }

    let hw_ts_us = u64::from_le_bytes(payload[0..8].try_into().ok()?);
    let raw_id = u32::from_le_bytes(payload[8..12].try_into().ok()?);
    let channel = payload[12];
    let dlc = payload[13];
    let props = payload[14];
    let fd_props = payload[15];

    if (props & MASK_CAN_PROP_ERROR) != 0 {
        return Some(TsMasterEvent::BusError {
            channel,
            bus_state: BusState::Warning,
        });
    }
    // Filter out hardware TX echo frames (TX frames are recorded by our TX path).
    if (props & MASK_CAN_PROP_DIR_TX) != 0 {
        return None;
    }

    let is_fd = cmd != RX_CMD_CAN_CLASSIC && (fd_props & MASK_CANFD_PROP_IS_FD) != 0;
    let is_brs = is_fd && (fd_props & MASK_CANFD_PROP_IS_BRS) != 0;
    let is_extended = (props & MASK_CAN_PROP_EXTEND) != 0;
    let is_remote = !is_fd && (props & MASK_CAN_PROP_REMOTE) != 0;
    let id = if is_extended {
        raw_id & 0x1FFF_FFFF
    } else {
        raw_id & 0x0000_07FF
    };
    let len = if is_fd {
        dlc_to_len(dlc)
    } else {
        dlc.min(8)
    };
    let mut data = [0u8; 64];
    if !is_remote {
        let avail = payload.len().saturating_sub(16);
        let copy_n = (len as usize).min(avail).min(64);
        data[..copy_n].copy_from_slice(&payload[16..16 + copy_n]);
    }

    Some(TsMasterEvent::Frame(CanFrame {
        timestamp_us: hw_ts_us,
        channel,
        id,
        is_extended,
        is_remote,
        is_fd,
        is_brs,
        len,
        data,
        direction: FrameDirection::Rx,
        single_shot: false,
    }))
}

fn unix_timestamp_secs() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

// ── Shared RX/Handshake state ───────────────────────────────────────────────────────────────

struct SharedState {
    rx_queue: Mutex<VecDeque<TsMasterEvent>>,
    hw_info: Mutex<Option<TosunHardwareInfo>>,
    hw_info_cv: Condvar,
    ack_seq: Mutex<(u64, Option<u8>)>,
    ack_cv: Condvar,
    stop: AtomicBool,
    disconnected: AtomicBool,
}

impl SharedState {
    fn new() -> Self {
        Self {
            rx_queue: Mutex::new(VecDeque::with_capacity(1024)),
            hw_info: Mutex::new(None),
            hw_info_cv: Condvar::new(),
            ack_seq: Mutex::new((0, None)),
            ack_cv: Condvar::new(),
            stop: AtomicBool::new(false),
            disconnected: AtomicBool::new(false),
        }
    }

    fn process_rx_packet(&self, raw: &[u8]) {
        let mut pending_events: Vec<TsMasterEvent> = Vec::new();
        decode_hid_packet(raw, |cmd, payload| match cmd {
            RX_CMD_HEARTBEAT | RX_CMD_TIMESTAMP => {}
            RX_CMD_DEVICE_INFO => {
                if let Some(info) = parse_device_info_payload(payload) {
                    let mut guard = self.hw_info.lock().unwrap();
                    *guard = Some(info);
                    self.hw_info_cv.notify_all();
                }
            }
            RX_CMD_CONFIG_ACK => {
                let ch = payload.get(10).copied();
                let mut guard = self.ack_seq.lock().unwrap();
                guard.0 = guard.0.wrapping_add(1);
                guard.1 = ch;
                self.ack_cv.notify_all();
            }
            RX_CMD_CAN_CLASSIC
            | RX_CMD_CANFD_64
            | RX_CMD_CANFD_32
            | RX_CMD_CANFD_20
            | RX_CMD_CANFD_8_OR_ERR => {
                if let Some(ev) = decode_rx_can_record(cmd, payload) {
                    pending_events.push(ev);
                }
            }
            _ => {}
        });

        if !pending_events.is_empty() {
            let mut q = self.rx_queue.lock().unwrap();
            for ev in pending_events {
                if q.len() >= RX_QUEUE_CAPACITY {
                    let _ = q.pop_front();
                }
                q.push_back(ev);
            }
        }
    }
}

// ── Platform HID transport (Linux hidraw / Windows SetupAPI + HidD) ─────────────────────────

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::ffi::CString;
    use std::path::{Path, PathBuf};

    const USBDEVFS_IOCTL: libc::c_ulong = 0xC010_5512;
    const USBDEVFS_CONNECT: libc::c_int = 0x0000_5517;

    #[repr(C)]
    struct UsbDevfsIoctl {
        ifno: libc::c_int,
        ioctl_code: libc::c_int,
        data: *mut libc::c_void,
    }

    pub struct HidHandle {
        fd: libc::c_int,
    }

    // Raw file descriptor supports concurrent poll/read on RX thread and mutex-serialized write on TX.
    unsafe impl Send for HidHandle {}
    unsafe impl Sync for HidHandle {}

    impl Drop for HidHandle {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.fd);
            }
        }
    }

    fn read_trim(p: PathBuf) -> Option<String> {
        let s = std::fs::read_to_string(p).ok()?;
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    }

    fn find_hidraw_for_usb_sysfs(usb_dir: &Path, serial: Option<&str>) -> Option<String> {
        // 1. Direct sysfs walk beneath `<usb_dir>/<usb_dir_name>:1.*/*/hidraw/hidraw*`
        if let Ok(entries) = std::fs::read_dir(usb_dir) {
            for ent in entries.flatten() {
                let name = ent.file_name();
                let name_s = name.to_string_lossy();
                if !name_s.contains(':') {
                    continue;
                }
                if let Ok(sub) = std::fs::read_dir(ent.path()) {
                    for s in sub.flatten() {
                        let hr_dir = s.path().join("hidraw");
                        if let Ok(hrs) = std::fs::read_dir(hr_dir) {
                            for h in hrs.flatten() {
                                let hname = h.file_name().to_string_lossy().to_string();
                                if hname.starts_with("hidraw") {
                                    return Some(format!("/dev/{hname}"));
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback: match `/sys/class/hidraw/hidraw*/device/uevent` by VID 5453 & serial
        let usb_canon = std::fs::canonicalize(usb_dir).ok();
        let Ok(hrs) = std::fs::read_dir("/sys/class/hidraw") else {
            return None;
        };
        for ent in hrs.flatten() {
            let hname = ent.file_name().to_string_lossy().to_string();
            let dev_link = ent.path().join("device");
            if let (Some(uc), Ok(hc)) = (&usb_canon, std::fs::canonicalize(&dev_link))
                && hc.starts_with(uc)
            {
                return Some(format!("/dev/{hname}"));
            }
            if let Some(ue) = read_trim(dev_link.join("uevent")) {
                let mut is_tosun = false;
                let mut uniq: Option<String> = None;
                for line in ue.lines() {
                    if let Some(v) = line.strip_prefix("HID_ID=")
                        && v.to_ascii_uppercase().contains(":00005453:")
                    {
                        is_tosun = true;
                    }
                    if let Some(u) = line.strip_prefix("HID_UNIQ=") {
                        uniq = Some(u.trim().to_string());
                    }
                }
                if is_tosun {
                    match (serial, uniq.as_deref()) {
                        (Some(s), Some(u)) if s.eq_ignore_ascii_case(u) => {
                            return Some(format!("/dev/{hname}"));
                        }
                        (None, _) => return Some(format!("/dev/{hname}")),
                        _ => {}
                    }
                }
            }
        }
        None
    }

    pub fn enumerate_devices() -> Vec<NativeHidEnumEntry> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else {
            return out;
        };
        for ent in entries.flatten() {
            let dir = ent.path();
            let Some(vid_str) = read_trim(dir.join("idVendor")) else {
                continue;
            };
            let Ok(vid) = u16::from_str_radix(&vid_str, 16) else {
                continue;
            };
            if vid != TOSUN_USB_VID {
                continue;
            }
            let pid = read_trim(dir.join("idProduct"))
                .and_then(|s| u16::from_str_radix(&s, 16).ok())
                .unwrap_or(0);
            let manufacturer =
                read_trim(dir.join("manufacturer")).unwrap_or_else(|| "TOSUN".into());
            let product = read_trim(dir.join("product"))
                .unwrap_or_else(|| format!("TOSUN USB ({vid:04X}:{pid:04X})"));
            let serial = read_trim(dir.join("serial"));
            let usb_dev_path = match (
                read_trim(dir.join("busnum")).and_then(|s| s.parse::<u32>().ok()),
                read_trim(dir.join("devnum")).and_then(|s| s.parse::<u32>().ok()),
            ) {
                (Some(b), Some(d)) => Some(format!("/dev/bus/usb/{b:03}/{d:03}")),
                _ => None,
            };
            let hid_path = find_hidraw_for_usb_sysfs(&dir, serial.as_deref());
            out.push(NativeHidEnumEntry {
                vid,
                pid,
                manufacturer,
                product,
                serial,
                hid_path,
                usb_dev_path,
            });
        }
        out
    }

    /// Re-attaches Linux kernel `usbhid` driver on interface 0 if a prior `libTSCAN`/`libusb`
    /// session detached it, causing `/dev/hidrawX` to re-appear automatically.
    fn try_reattach_usbhid(usb_dev_path: &str) -> Result<(), NativeOpenError> {
        let cpath = CString::new(usb_dev_path).map_err(|_| {
            NativeOpenError::Transport(format!("无效 USB 设备路径: {usb_dev_path}"))
        })?;
        let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EACCES) || err.raw_os_error() == Some(libc::EPERM) {
                return Err(NativeOpenError::PermissionDenied(format!(
                    "无法打开 TOSUN USB 设备（{usb_dev_path} 缺少写权限）。\
                     请运行 `sudo ./scripts/install-udev.sh` 安装 VID=5453 udev 规则后重新插拔设备"
                )));
            }
            return Err(NativeOpenError::Transport(format!(
                "打开 {usb_dev_path} 以恢复 usbhid 失败: {err}"
            )));
        }
        let mut req = UsbDevfsIoctl {
            ifno: 0,
            ioctl_code: USBDEVFS_CONNECT,
            data: std::ptr::null_mut(),
        };
        unsafe {
            let _ = libc::ioctl(fd, USBDEVFS_IOCTL as _, &mut req as *mut UsbDevfsIoctl);
            libc::close(fd);
        }
        Ok(())
    }

    pub fn open_device(entry: &NativeHidEnumEntry) -> Result<HidHandle, NativeOpenError> {
        let mut hid_path = entry.hid_path.clone();

        if hid_path.is_none()
            && let Some(ref usb_path) = entry.usb_dev_path
        {
            try_reattach_usbhid(usb_path)?;
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
                if let Some(found) = enumerate_devices()
                    .into_iter()
                    .find(|d| d.usb_dev_path.as_deref() == Some(usb_path.as_str()))
                    .and_then(|d| d.hid_path)
                {
                    hid_path = Some(found);
                    break;
                }
            }
        }

        let path = hid_path.ok_or_else(|| {
            NativeOpenError::Transport(
                "未找到 TOSUN 设备的 /dev/hidraw 节点（usbhid 驱动未绑定）".into(),
            )
        })?;

        let cpath = CString::new(path.as_str())
            .map_err(|_| NativeOpenError::Transport(format!("无效 hidraw 路径: {path}")))?;
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EACCES) || err.raw_os_error() == Some(libc::EPERM) {
                return Err(NativeOpenError::PermissionDenied(format!(
                    "无法打开 TOSUN HID 设备（{path} 缺少读写权限）。\
                     请运行 `sudo ./scripts/install-udev.sh` 安装 VID=5453 udev 规则后重新插拔设备"
                )));
            }
            return Err(NativeOpenError::Transport(format!(
                "打开 {path} 失败: {err}"
            )));
        }

        Ok(HidHandle { fd })
    }

    impl HidHandle {
        /// Reads one 1024-byte HID report with timeout (`0` bytes on timeout, `Err` on disconnect).
        pub fn read_report(
            &self,
            buf: &mut [u8; HID_PACKET_LEN],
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
                return Err(format!("hidraw poll 失败: {err}"));
            }
            if prc == 0 {
                return Ok(0);
            }
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                return Err("TOSUN USB HID 设备已断开".into());
            }
            self.try_read_nonblock(buf)
        }

        /// Non-blocking drain read after `read_report` returned data.
        pub fn try_read_nonblock(&self, buf: &mut [u8; HID_PACKET_LEN]) -> Result<usize, String> {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                let raw = err.raw_os_error();
                if raw == Some(libc::EAGAIN)
                    || raw == Some(libc::EWOULDBLOCK)
                    || raw == Some(libc::EINTR)
                {
                    return Ok(0);
                }
                return Err(format!("hidraw 读取失败: {err}"));
            }
            Ok(n as usize)
        }

        pub fn write_report(&self, buf: &[u8; HID_PACKET_LEN]) -> Result<(), String> {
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
                            return Err("TOSUN HID 写入超时".into());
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
                    return Err(format!("TOSUN HID 写入失败: {err}"));
                }
                return Err(format!("TOSUN HID 写入不完整: {n}/{}", buf.len()));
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
        hid_get_manufacturer: unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
        hid_get_product: unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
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
                    hid_get_manufacturer: std::mem::transmute(sym(
                        hid,
                        b"HidD_GetManufacturerString\0",
                    )?),
                    hid_get_product: std::mem::transmute(sym(hid, b"HidD_GetProductString\0")?),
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

    fn query_hid_string(
        getter: unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
        handle: Handle,
    ) -> Option<String> {
        let mut buf = [0u16; 128];
        if unsafe { getter(handle, buf.as_mut_ptr().cast(), (buf.len() * 2) as u32) } != 0 {
            utf16_z_to_string(&buf)
        } else {
            None
        }
    }

    pub fn enumerate_devices() -> Vec<NativeHidEnumEntry> {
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

                // Open with access=0 just to query HID attributes & strings safely.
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
                let ok_attr = (api.hid_get_attributes)(h, &mut attrs) != 0;
                if ok_attr && attrs.vendor_id == TOSUN_USB_VID {
                    let mut preparsed: *mut c_void = std::ptr::null_mut();
                    let mut caps = HidpCaps::default();
                    let caps_ok = if (api.hid_get_preparsed)(h, &mut preparsed) != 0 {
                        let st = (api.hidp_get_caps)(preparsed, &mut caps);
                        let _ = (api.hid_free_preparsed)(preparsed);
                        st == HIDP_STATUS_SUCCESS
                    } else {
                        false
                    };
                    if caps_ok
                        && caps.input_report_byte_length as usize == HID_PACKET_LEN
                        && caps.output_report_byte_length as usize == HID_PACKET_LEN
                    {
                        let manufacturer = query_hid_string(api.hid_get_manufacturer, h)
                            .unwrap_or_else(|| "TOSUN".into());
                        let product = query_hid_string(api.hid_get_product, h).unwrap_or_else(
                            || {
                                format!(
                                    "TOSUN USB ({:04X}:{:04X})",
                                    attrs.vendor_id, attrs.product_id
                                )
                            },
                        );
                        let serial = query_hid_string(api.hid_get_serial, h);
                        out.push(NativeHidEnumEntry {
                            vid: attrs.vendor_id,
                            pid: attrs.product_id,
                            manufacturer,
                            product,
                            serial,
                            hid_path: Some(path_str),
                            usb_dev_path: None,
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

    pub fn open_device(entry: &NativeHidEnumEntry) -> Result<HidHandle, NativeOpenError> {
        let Some(api) = win_hid_api() else {
            return Err(NativeOpenError::Transport(
                "无法加载 Windows hid.dll / setupapi.dll".into(),
            ));
        };
        let path = entry.hid_path.as_deref().ok_or_else(|| {
            NativeOpenError::NotFound("未找到 TOSUN Windows HID 设备路径".into())
        })?;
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
                    return Err(NativeOpenError::PermissionDenied(
                        "无法打开 TOSUN HID 设备（访问被拒绝，可能已被 TSMaster 或其他进程占用）"
                            .into(),
                    ));
                }
                return Err(NativeOpenError::Transport(format!(
                    "CreateFileW 打开 TOSUN HID 失败: Win32 error={err}"
                )));
            }
            // Increase kernel HID input buffer ring from default 32 to 512 to prevent burst loss.
            let _ = (api.hid_set_num_input_buffers)(handle, 512);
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
                return Err(NativeOpenError::Transport(
                    "CreateEventW 创建 HID OVERLAPPED 事件失败".into(),
                ));
            }
            Ok(HidHandle {
                handle,
                rx_event,
                tx_event,
            })
        }
    }

    impl HidHandle {
        pub fn read_report(
            &self,
            buf: &mut [u8; HID_PACKET_LEN],
            timeout_ms: i32,
        ) -> Result<usize, String> {
            unsafe {
                let _ = ResetEvent(self.rx_event);
                let mut ov = Overlapped {
                    internal: 0,
                    internal_high: 0,
                    offset: 0,
                    offset_high: 0,
                    h_event: self.rx_event,
                };
                let mut read_bytes = 0u32;
                let ok = ReadFile(
                    self.handle,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut read_bytes,
                    &mut ov,
                );
                if ok != 0 {
                    return Ok(read_bytes as usize);
                }
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    return Err(format!("TOSUN HID ReadFile 失败: Win32 error={err}"));
                }
                let wait = WaitForSingleObject(self.rx_event, timeout_ms.max(0) as u32);
                if wait == WAIT_OBJECT_0 {
                    if GetOverlappedResult(self.handle, &mut ov, &mut read_bytes, 0) != 0 {
                        return Ok(read_bytes as usize);
                    }
                    return Err(format!(
                        "TOSUN HID GetOverlappedResult 失败: Win32 error={}",
                        GetLastError()
                    ));
                }
                if wait == WAIT_TIMEOUT {
                    // Must cancel pending overlapped I/O before `buf` / `ov` leave scope!
                    let _ = CancelIoEx(self.handle, &mut ov);
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(self.handle, &mut ov, &mut dummy, 1);
                    return Ok(0);
                }
                Err(format!(
                    "TOSUN HID WaitForSingleObject 异常: wait={wait}, err={}",
                    GetLastError()
                ))
            }
        }

        pub fn try_read_nonblock(&self, _buf: &mut [u8; HID_PACKET_LEN]) -> Result<usize, String> {
            // On Windows overlapped I/O, the outer loop calls `read_report` directly with short timeout.
            Ok(0)
        }

        pub fn write_report(&self, buf: &[u8; HID_PACKET_LEN]) -> Result<(), String> {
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
                if ok != 0 {
                    return Ok(());
                }
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    return Err(format!("TOSUN HID WriteFile 失败: Win32 error={err}"));
                }
                let wait = WaitForSingleObject(self.tx_event, 500);
                if wait == WAIT_OBJECT_0
                    && GetOverlappedResult(self.handle, &mut ov, &mut written, 0) != 0
                {
                    return Ok(());
                }
                let _ = CancelIoEx(self.handle, &mut ov);
                let mut dummy = 0u32;
                let _ = GetOverlappedResult(self.handle, &mut ov, &mut dummy, 1);
                Err(format!(
                    "TOSUN HID 写入超时或失败: wait={wait}, err={}",
                    GetLastError()
                ))
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::*;
    pub struct HidHandle;
    pub fn enumerate_devices() -> Vec<NativeHidEnumEntry> {
        Vec::new()
    }
    pub fn open_device(_entry: &NativeHidEnumEntry) -> Result<HidHandle, NativeOpenError> {
        Err(NativeOpenError::NotFound(
            "当前操作系统暂不支持原生 TOSUN USB HID 驱动".into(),
        ))
    }
    impl HidHandle {
        pub fn read_report(&self, _buf: &mut [u8; HID_PACKET_LEN], _ms: i32) -> Result<usize, String> {
            Ok(0)
        }
        pub fn try_read_nonblock(&self, _buf: &mut [u8; HID_PACKET_LEN]) -> Result<usize, String> {
            Ok(0)
        }
        pub fn write_report(&self, _buf: &[u8; HID_PACKET_LEN]) -> Result<(), String> {
            Err("unsupported OS".into())
        }
    }
}

pub fn enumerate_native_tosun_devices() -> Vec<NativeHidEnumEntry> {
    platform::enumerate_devices()
}

/// Pure-Rust live TOSUN USB HID analyzer handle.
pub struct TosunHidDevice {
    handle: Arc<platform::HidHandle>,
    shared: Arc<SharedState>,
    tx_lock: Arc<Mutex<u8>>, // serializes writes + owns rolling packet seq
    active_timings: Mutex<[Option<(BitTiming, BitTiming, bool)>; 4]>,
    rx_thread: Option<JoinHandle<()>>,
    pub hw_info: TosunHardwareInfo,
    pub info: TsMasterDeviceInfo,
}

impl Drop for TosunHidDevice {
    fn drop(&mut self) {
        self.stop_channels();
        let sess = encode_session_payload(true, unix_timestamp_secs());
        let _ = self.send_records(&[(TX_CMD_SESSION, &sess)]);
        self.shared.stop.store(true, Ordering::Release);
        if let Some(t) = self.rx_thread.take() {
            let _ = t.join();
        }
    }
}

impl TosunHidDevice {
    /// Opens a TOSUN USB HID analyzer directly without any external `.so` / `.dll`.
    pub fn open(port_name: &str) -> Result<Self, NativeOpenError> {
        let entries = enumerate_native_tosun_devices();
        if entries.is_empty() {
            return Err(NativeOpenError::NotFound(
                "未扫描到在线的 TOSUN TSMaster USB 硬件，请检查 USB 连接".into(),
            ));
        }

        let target_key = port_name.strip_prefix(TSMASTER_PREFIX).unwrap_or(port_name);
        let entry = if let Some(idx_str) = target_key.strip_prefix("index-") {
            let idx = idx_str.parse::<usize>().unwrap_or(0);
            entries.get(idx).cloned()
        } else if let Ok(idx) = target_key.parse::<usize>() {
            entries.get(idx).cloned()
        } else if target_key.is_empty() {
            entries.first().cloned()
        } else {
            entries
                .iter()
                .find(|e| {
                    e.serial
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(target_key))
                })
                .cloned()
                .or_else(|| {
                    if entries.len() == 1 {
                        entries.first().cloned()
                    } else {
                        None
                    }
                })
        }
        .ok_or_else(|| {
            NativeOpenError::NotFound(format!("未找到匹配的 TOSUN USB 设备: {port_name}"))
        })?;

        let handle = Arc::new(platform::open_device(&entry)?);
        let shared = Arc::new(SharedState::new());
        let tx_lock = Arc::new(Mutex::new(0u8));

        let rx_handle = Arc::clone(&handle);
        let rx_shared = Arc::clone(&shared);
        let rx_tx_lock = Arc::clone(&tx_lock);
        let rx_thread = std::thread::Builder::new()
            .name("tosun-hid-rx".into())
            .spawn(move || {
                let mut buf = [0u8; HID_PACKET_LEN];
                let mut last_keepalive = Instant::now();
                let keepalive_payload = [0u8; 4];
                while !rx_shared.stop.load(Ordering::Acquire) {
                    match rx_handle.read_report(&mut buf, 20) {
                        Ok(0) => {}
                        Ok(n) => {
                            rx_shared.process_rx_packet(&buf[..n]);
                            // Drain additional queued reports (bounded so 1 Hz keep-alive never starves under flood).
                            let mut drained = 0usize;
                            while drained < 64 && !rx_shared.stop.load(Ordering::Acquire) {
                                match rx_handle.try_read_nonblock(&mut buf) {
                                    Ok(0) => break,
                                    Ok(m) => {
                                        rx_shared.process_rx_packet(&buf[..m]);
                                        drained += 1;
                                    }
                                    Err(_) => {
                                        rx_shared.disconnected.store(true, Ordering::Release);
                                        return;
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            rx_shared.disconnected.store(true, Ordering::Release);
                            return;
                        }
                    }

                    // Send 1 Hz keep-alive (`cmd=0x0019`), matching libTSH `TransmitKeepAliveMessage()`.
                    if last_keepalive.elapsed() >= KEEPALIVE_INTERVAL
                        && !rx_shared.stop.load(Ordering::Acquire)
                    {
                        let mut seq = rx_tx_lock.lock().unwrap();
                        if let Ok(pkt) =
                            encode_hid_packet(*seq, &[(TX_CMD_KEEPALIVE, &keepalive_payload)])
                        {
                            *seq = seq.wrapping_add(1);
                            if rx_handle.write_report(&pkt).is_err() {
                                rx_shared.disconnected.store(true, Ordering::Release);
                                return;
                            }
                        }
                        last_keepalive = Instant::now();
                    }
                }
            })
            .map_err(|e| NativeOpenError::Transport(format!("启动 TOSUN HID 接收线程失败: {e}")))?;

        let mut dev = Self {
            handle,
            shared,
            tx_lock,
            active_timings: Mutex::new([None; 4]),
            rx_thread: Some(rx_thread),
            hw_info: TosunHardwareInfo {
                hw_type: 0,
                model_name: "TOSUN",
                can_channels: 2,
                supports_fd: true,
                supports_native_canfd: true,
                cpu_clock_hz: 0,
                fw_code: None,
            },
            info: TsMasterDeviceInfo {
                port_name: match entry.serial.as_deref() {
                    Some(sn) if !sn.is_empty() => format!("{TSMASTER_PREFIX}{sn}"),
                    _ => port_name.to_string(),
                },
                label: entry.product.clone(),
                manufacturer: entry.manufacturer.clone(),
                model: entry.product.clone(),
                serial: entry.serial.clone(),
                vid: entry.vid,
                pid: entry.pid,
                kind: DeviceKind::CanFd2Ch,
                channel_count: 2,
                supports_fd: true,
                usb_dev_path: entry.usb_dev_path.clone(),
            },
        };

        // Handshake: SET_TIME (0x0001) + KEEPALIVE/GET_INFO (0x0019), wait for RX_CMD_DEVICE_INFO (0x0002).
        let sess = encode_session_payload(false, unix_timestamp_secs());
        let get_info = [0u8; 4];
        dev.send_records(&[(TX_CMD_SESSION, &sess), (TX_CMD_KEEPALIVE, &get_info)])
            .map_err(NativeOpenError::Transport)?;

        let hw_info = {
            let guard = dev.shared.hw_info.lock().unwrap();
            let (guard, _) = dev
                .shared
                .hw_info_cv
                .wait_timeout_while(guard, Duration::from_millis(1200), |opt| opt.is_none())
                .unwrap();
            guard.clone()
        };

        let Some(hw_info) = hw_info else {
            return Err(NativeOpenError::Transport(
                "TOSUN HID 握手超时（未收到硬件信息报文 0x0002）".into(),
            ));
        };

        if !hw_info.supports_native_canfd {
            return Err(NativeOpenError::UnsupportedModel(format!(
                "型号 {} (hw_type={}) 暂未接入原生 HID 协议，尝试回退 libTSCAN",
                hw_info.model_name, hw_info.hw_type
            )));
        }

        let ch_count = hw_info.can_channels.clamp(1, 4);
        let kind = match (ch_count, hw_info.supports_fd) {
            (1, true) => DeviceKind::CanFd1Ch,
            (1, false) => DeviceKind::Can1Ch,
            (4, true) => DeviceKind::CanFd4Ch,
            (4, false) => DeviceKind::Can4Ch,
            (_, true) => DeviceKind::CanFd2Ch,
            (_, false) => DeviceKind::Can2Ch,
        };
        let display_model = if entry.product.contains(hw_info.model_name) {
            entry.product.clone()
        } else {
            format!("{} ({})", entry.product, hw_info.model_name)
        };
        dev.info.model = display_model;
        dev.info.channel_count = ch_count;
        dev.info.supports_fd = hw_info.supports_fd;
        dev.info.kind = kind;
        dev.info.label = match dev.info.serial.as_deref() {
            Some(sn) if !sn.is_empty() => {
                let short = if sn.len() > 8 { &sn[sn.len() - 8..] } else { sn };
                format!(
                    "{} [TSMaster 原生 · {} · #{short}]",
                    dev.info.model,
                    kind.label()
                )
            }
            _ => format!("{} [TSMaster 原生 · {}]", dev.info.model, kind.label()),
        };
        dev.hw_info = hw_info;
        Ok(dev)
    }

    pub fn backend_label(&self) -> String {
        match self.hw_info.fw_code.as_deref() {
            Some(fw) => format!(
                "TOSUN Native HID ({} · {}ch · FW {fw})",
                self.hw_info.model_name, self.info.channel_count
            ),
            None => format!(
                "TOSUN Native HID ({} · {}ch)",
                self.hw_info.model_name, self.info.channel_count
            ),
        }
    }

    fn send_records(&self, records: &[(u16, &[u8])]) -> Result<(), String> {
        if self.shared.disconnected.load(Ordering::Acquire) {
            return Err("TOSUN USB HID 设备已断开".into());
        }
        let mut seq_guard = self.tx_lock.lock().unwrap();
        let pkt = encode_hid_packet(*seq_guard, records)?;
        *seq_guard = seq_guard.wrapping_add(1);
        self.handle.write_report(&pkt)
    }

    pub fn configure_channel(
        &self,
        channel: u8,
        arb_kbps: u32,
        data_kbps: u32,
        listen_only: bool,
        enable_120_ohm: bool,
    ) -> Result<(), String> {
        if channel >= self.info.channel_count {
            return Err(format!(
                "通道 CAN{channel} 超出设备通道数（共 {} 路）",
                self.info.channel_count
            ));
        }

        let eff_120 = match std::env::var("TSCAN_120OHM").ok().as_deref() {
            Some("0" | "false" | "off" | "none") => false,
            Some("1" | "true" | "on" | "all") => true,
            Some("ch0") => channel == 0,
            Some("ch1") => channel == 1,
            _ => enable_120_ohm,
        };

        let arb = solve_canfd_timing(arb_kbps, false)?;
        let eff_data_kbps = if self.info.supports_fd {
            data_kbps.max(arb_kbps)
        } else {
            arb_kbps
        };
        let data = solve_canfd_timing(eff_data_kbps, true)?;
        let ctrl_type = if self.info.supports_fd {
            LFDT_ISO_CAN as u8
        } else {
            LFDT_CAN as u8
        };
        let ctrl_mode = if listen_only {
            LFDM_ACK_OFF as u8
        } else {
            LFDM_NORMAL as u8
        };

        let payload =
            encode_config_canfd_payload(channel, arb, data, eff_120, ctrl_type, ctrl_mode, true);

        let before_ack = self.shared.ack_seq.lock().unwrap().0;
        self.send_records(&[(TX_CMD_CONFIG_CANFD, &payload)])?;

        let acked = {
            let guard = self.shared.ack_seq.lock().unwrap();
            let (guard, _) = self
                .shared
                .ack_cv
                .wait_timeout_while(guard, Duration::from_millis(1000), |s| s.0 == before_ack)
                .unwrap();
            guard.0 != before_ack
        };
        if !acked {
            return Err(format!(
                "TOSUN Native HID CAN{channel} 配置波特率 ({arb_kbps}k/{eff_data_kbps}k) 响应超时"
            ));
        }

        if (channel as usize) < 4 {
            self.active_timings.lock().unwrap()[channel as usize] =
                Some((arb, data, self.info.supports_fd));
        }
        self.clear_channel_queue(channel);
        Ok(())
    }

    /// Cleanly disables all previously enabled CAN channels (stops retransmissions & clears LEDs).
    pub fn stop_channels(&self) {
        let mut active = self.active_timings.lock().unwrap();
        for (ch, slot) in active.iter_mut().enumerate() {
            if let Some((arb, data, supports_fd)) = slot.take() {
                let ctrl_type = if supports_fd {
                    LFDT_ISO_CAN as u8
                } else {
                    LFDT_CAN as u8
                };
                let payload = encode_config_canfd_payload(
                    ch as u8,
                    arb,
                    data,
                    false,
                    ctrl_type,
                    LFDM_NORMAL as u8,
                    false,
                );
                let _ = self.send_records(&[(TX_CMD_CONFIG_CANFD, &payload)]);
            }
        }
        self.clear_buffers();
    }

    fn clear_channel_queue(&self, channel: u8) {
        let mut q = self.shared.rx_queue.lock().unwrap();
        q.retain(|ev| match ev {
            TsMasterEvent::Frame(f) => f.channel != channel,
            TsMasterEvent::BusError { channel: c, .. } => *c != channel,
        });
    }

    pub fn clear_buffers(&self) {
        self.shared.rx_queue.lock().unwrap().clear();
    }

    pub fn send_frame(&self, frame: &CanFrame) -> Result<(), String> {
        if frame.channel >= self.info.channel_count {
            return Err(format!(
                "通道 CAN{} 超出当前 TOSUN 设备通道数（共 {} 路：CAN0..CAN{}）",
                frame.channel,
                self.info.channel_count,
                self.info.channel_count.saturating_sub(1)
            ));
        }
        if frame.is_fd {
            if !self.info.supports_fd {
                return Err("当前 TOSUN 经典 CAN 通道不支持 CAN-FD 帧".into());
            }
            let payload = encode_tx_canfd_payload(frame);
            self.send_records(&[(TX_CMD_CANFD, &payload)])
        } else {
            let payload = encode_tx_classic_payload(frame)?;
            self.send_records(&[(TX_CMD_CAN_CLASSIC, &payload)])
        }
    }

    pub fn receive_batch(
        &self,
        enabled: &[bool],
        timestamp_us: u64,
        out: &mut Vec<TsMasterEvent>,
    ) -> Result<usize, String> {
        if self.shared.disconnected.load(Ordering::Acquire) {
            return Err("TOSUN USB HID 设备已断开连接".into());
        }
        let mut q = self.shared.rx_queue.lock().unwrap();
        let mut count = 0usize;
        while let Some(ev) = q.pop_front() {
            match ev {
                TsMasterEvent::Frame(mut f) => {
                    if enabled.get(f.channel as usize).copied().unwrap_or(false) {
                        f.timestamp_us = timestamp_us;
                        out.push(TsMasterEvent::Frame(f));
                        count += 1;
                    }
                }
                TsMasterEvent::BusError { channel, bus_state } => {
                    if enabled.get(channel as usize).copied().unwrap_or(false) {
                        out.push(TsMasterEvent::BusError { channel, bus_state });
                        count += 1;
                    }
                }
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_xor_packet_roundtrip_multiple_records() {
        let sess = encode_session_payload(false, 0x6B26_CC06);
        let get_info = [0u8; 4];
        let pkt = encode_hid_packet(
            0x42,
            &[(TX_CMD_SESSION, &sess), (TX_CMD_KEEPALIVE, &get_info)],
        )
        .unwrap();
        assert_eq!(pkt[0], HID_REPORT_ID);
        assert_eq!(pkt[1], 0x42);

        let mut decoded = Vec::new();
        decode_hid_packet(&pkt, |cmd, payload| {
            decoded.push((cmd, payload.to_vec()));
        });
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0], (TX_CMD_SESSION, sess.to_vec()));
        assert_eq!(decoded[1], (TX_CMD_KEEPALIVE, get_info.to_vec()));
    }

    #[test]
    fn bit_timing_solver_matches_standard_arb_and_data_rates() {
        // Arbitration rates: 5k..1000k on 40 MHz clock
        for &kbps in &[5u32, 10, 20, 50, 100, 125, 250, 500, 800, 1000] {
            let t = solve_canfd_timing(kbps, false).unwrap();
            let err = (t.actual_baud_hz(TOSUN_CANFD_CLOCK_HZ) - kbps as f64 * 1000.0).abs()
                / (kbps as f64 * 1000.0);
            assert!(err < 1e-4, "arb {kbps}k err={err} timing={t:?}");
            assert!(
                (70.0..=82.0).contains(&t.sample_point_pct()),
                "arb {kbps}k sp={}",
                t.sample_point_pct()
            );
        }

        // Data rates: 500k..8000k on 40 MHz clock
        for &kbps in &[500u32, 1000, 2000, 4000, 5000, 8000] {
            let t = solve_canfd_timing(kbps, true).unwrap();
            let err = (t.actual_baud_hz(TOSUN_CANFD_CLOCK_HZ) - kbps as f64 * 1000.0).abs()
                / (kbps as f64 * 1000.0);
            assert!(err < 1e-4, "data {kbps}k err={err} timing={t:?}");
            assert!(t.ts1 <= 32 && t.ts2 <= 16 && t.brp <= 32, "data {kbps}k out of range: {t:?}");
        }

        // Verify exact match on 1000k/5000k and 500k/2000k captured from live TC1016
        let t1m = solve_canfd_timing(1000, false).unwrap();
        assert_eq!((t1m.brp, t1m.ts1, t1m.ts2), (1, 30, 9));
        let t5m = solve_canfd_timing(5000, true).unwrap();
        assert_eq!((t5m.brp, t5m.ts1, t5m.ts2), (1, 5, 2));
        let t500k = solve_canfd_timing(500, false).unwrap();
        assert_eq!((t500k.brp, t500k.ts1, t500k.ts2), (1, 62, 17));
        let t2m = solve_canfd_timing(2000, true).unwrap();
        assert_eq!((t2m.brp, t2m.ts1, t2m.ts2), (1, 14, 5));
    }

    #[test]
    fn decode_rx_can_classic_fd_and_error_records() {
        // Classic CAN RX on CH1, ID 0x123, DLC 8
        let mut classic = [0u8; 24];
        classic[8..12].copy_from_slice(&0x123u32.to_le_bytes());
        classic[12] = 1;
        classic[13] = 8;
        classic[14] = 0x00; // RX, STD
        classic[16..24].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let Some(TsMasterEvent::Frame(f)) = decode_rx_can_record(RX_CMD_CAN_CLASSIC, &classic)
        else {
            panic!("expected classic RX frame");
        };
        assert_eq!((f.channel, f.id, f.len, f.is_fd, f.is_extended), (1, 0x123, 8, false, false));
        assert_eq!(&f.data[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);

        // TX echo must be filtered out
        classic[14] = MASK_CAN_PROP_DIR_TX;
        assert!(decode_rx_can_record(RX_CMD_CAN_CLASSIC, &classic).is_none());

        // CAN-FD 64B + BRS + EXT on CH2
        let mut fd64 = [0u8; 80];
        fd64[8..12].copy_from_slice(&0x18DA_F110u32.to_le_bytes());
        fd64[12] = 2;
        fd64[13] = 15; // 64 bytes
        fd64[14] = MASK_CAN_PROP_EXTEND;
        fd64[15] = MASK_CANFD_PROP_IS_FD | MASK_CANFD_PROP_IS_BRS;
        for i in 0..64 {
            fd64[16 + i] = i as u8;
        }
        let Some(TsMasterEvent::Frame(f)) = decode_rx_can_record(RX_CMD_CANFD_64, &fd64) else {
            panic!("expected CAN-FD 64B frame");
        };
        assert!(f.is_fd && f.is_brs && f.is_extended);
        assert_eq!((f.channel, f.id, f.len), (2, 0x18DA_F110, 64));
        assert_eq!(f.data[63], 63);

        // Short CAN-FD 12B (0x000F) and 24B (0x000E) and 8B (0x0010)
        let mut fd12 = [0u8; 36];
        fd12[8..12].copy_from_slice(&0x321u32.to_le_bytes());
        fd12[12] = 0;
        fd12[13] = 9; // 12 bytes
        fd12[15] = MASK_CANFD_PROP_IS_FD;
        fd12[16..28].copy_from_slice(&[0xAA; 12]);
        let Some(TsMasterEvent::Frame(f)) = decode_rx_can_record(RX_CMD_CANFD_20, &fd12) else {
            panic!("expected CAN-FD 12B frame");
        };
        assert_eq!((f.len, f.is_fd, f.is_brs), (12, true, false));
        assert_eq!(&f.data[..12], &[0xAA; 12]);

        // Error frame (0x0010 with props=0x80)
        let mut err_rec = [0u8; 24];
        err_rec[8..12].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        err_rec[12] = 0;
        err_rec[14] = MASK_CAN_PROP_ERROR;
        assert_eq!(
            decode_rx_can_record(RX_CMD_CANFD_8_OR_ERR, &err_rec),
            Some(TsMasterEvent::BusError {
                channel: 0,
                bus_state: BusState::Warning
            })
        );
    }

    #[test]
    fn parse_tc1016_device_info_payload() {
        let mut info = [0u8; 332];
        info[16] = 11; // TC1016
        info[28..32].copy_from_slice(&200_000_000u32.to_le_bytes());
        info[68] = 7;
        info[69..76].copy_from_slice(b"Q124893");
        info[80..84].copy_from_slice(&4u32.to_le_bytes());
        let parsed = parse_device_info_payload(&info).unwrap();
        assert_eq!(parsed.model_name, "TC1016");
        assert_eq!(parsed.can_channels, 4);
        assert!(parsed.supports_fd && parsed.supports_native_canfd);
        assert_eq!(parsed.cpu_clock_hz, 200_000_000);
        assert_eq!(parsed.fw_code.as_deref(), Some("Q124893"));
    }
}
