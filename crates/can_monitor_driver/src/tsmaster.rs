//! TOSUN TSMaster USB CAN / CAN-FD analyzer backend (`VID 0x5453`).
//!
//! **Native-first + automatic `libTSCAN` fallback**:
//! 1. **Built-in pure-Rust USB HID driver (`tosun_hid`)**: works out of the box on both Linux
//!    (`/dev/hidrawX`) and Windows (`hid.dll` + `setupapi.dll`) with **zero external `.so`/`.dll`
//!    SDK installation** for all modern TOSUN CAN-FD analyzers (TC1011, TC1012, TC1013, TC1014,
//!    TC1016 / `TOSUN HS CANFD4.LIN2`, TC1017, TC1018, TC1026, TC1034, TC1113, TC1114, etc.).
//! 2. **Dynamic `libTSCAN` fallback**: if an older/uncommon TOSUN model is connected (e.g. legacy
//!    SJA1000/MCP2515/MCP2517 hardware) or `TSCAN_FORCE_LIB=1` is set, seamlessly loads
//!    `libTSCANApiOnLinux.so` / `libTSCAN.dll` at runtime if installed.

use std::ffi::{CStr, CString, c_char, c_void};
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use can_monitor_core::{BusState, CanFrame, DeviceKind, FrameDirection};

use crate::tosun_hid::{NativeOpenError, TosunHidDevice, enumerate_native_tosun_devices};

pub const TSMASTER_PREFIX: &str = "tsmaster://";
pub const TOSUN_USB_VID: u16 = 0x5453;

// libTSCAN frame property bitmasks (from official TSCANDef.hpp / libTSCAN.h)
pub const MASK_CAN_PROP_DIR_TX: u8 = 0x01;
pub const MASK_CAN_PROP_REMOTE: u8 = 0x02;
pub const MASK_CAN_PROP_EXTEND: u8 = 0x04;
pub const MASK_CAN_PROP_ERROR: u8 = 0x80;

pub const MASK_CANFD_PROP_IS_FD: u8 = 0x01;
pub const MASK_CANFD_PROP_IS_BRS: u8 = 0x02;
pub const MASK_CANFD_PROP_IS_ESI: u8 = 0x04;

// TLIBCANFDControllerType
pub const LFDT_CAN: i32 = 0;
pub const LFDT_ISO_CAN: i32 = 1;
pub const LFDT_NON_ISO_CAN: i32 = 2;

// TLIBCANFDControllerMode
pub const LFDM_NORMAL: i32 = 0;
pub const LFDM_ACK_OFF: i32 = 1;
pub const LFDM_RESTRICTED: i32 = 2;

// READ_TX_RX_DEF
const ONLY_RX_MESSAGES: u8 = 0;

// Common libTSCAN return codes
const ERR_OK: u32 = 0;
#[cfg(target_os = "linux")]
const ERR_CONNECT_FAILED: u32 = 2;
const ERR_ALREADY_CONNECTED: u32 = 5;
const ERR_RX_BUFFER_EMPTY: u32 = 61;

const DLC_LEN_TABLE: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// Classic CAN frame layout matching `#pragma pack(1)` `TLIBCAN` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TLibCan {
    pub f_idx_chn: u8,
    pub f_properties: u8,
    pub f_dlc: u8,
    pub f_reserved: u8,
    pub f_identifier: i32,
    pub f_time_us: u64,
    pub f_data: [u8; 8],
}

/// CAN-FD frame layout matching `#pragma pack(1)` `TLIBCANFD` (80 bytes).
/// Note: every field is naturally aligned (`0, 1, 2, 3, 4, 8, 16`), so `#[repr(C)]` has exact
/// byte-for-byte parity with `#pragma pack(1)` without unaligned field access UB.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TLibCanFd {
    pub f_idx_chn: u8,
    pub f_properties: u8,
    pub f_dlc: u8,
    pub f_fd_properties: u8,
    pub f_identifier: i32,
    pub f_time_us: u64,
    pub f_data: [u8; 64],
}

impl Default for TLibCanFd {
    fn default() -> Self {
        Self {
            f_idx_chn: 0,
            f_properties: 0,
            f_dlc: 0,
            f_fd_properties: 0,
            f_identifier: 0,
            f_time_us: 0,
            f_data: [0u8; 64],
        }
    }
}

#[derive(Debug, Clone)]
pub struct TsMasterDeviceInfo {
    pub port_name: String,
    pub label: String,
    pub manufacturer: String,
    pub model: String,
    pub serial: Option<String>,
    pub vid: u16,
    pub pid: u16,
    pub kind: DeviceKind,
    pub channel_count: u8,
    pub supports_fd: bool,
    pub usb_dev_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TsMasterEvent {
    Frame(CanFrame),
    BusError { channel: u8, bus_state: BusState },
}

pub fn len_to_dlc(len: u8) -> u8 {
    match len {
        0..=8 => len,
        9..=12 => 9,
        13..=16 => 10,
        17..=20 => 11,
        21..=24 => 12,
        25..=32 => 13,
        33..=48 => 14,
        _ => 15,
    }
}

pub fn dlc_to_len(dlc: u8) -> u8 {
    DLC_LEN_TABLE[(dlc as usize).min(15)]
}

/// Infers `(DeviceKind, channel_count, supports_fd)` from TOSUN USB product strings.
pub fn infer_tosun_capabilities(product: &str) -> (DeviceKind, u8, bool) {
    let up = product.to_ascii_uppercase();
    let is_fd = up.contains("CANFD")
        || up.contains("FD")
        || up.contains("TC1011")
        || up.contains("TC1013")
        || up.contains("TC1014")
        || up.contains("TC1016")
        || up.contains("TC1018")
        || up.contains("TC1026")
        || up.contains("TC1034")
        || up.contains("TC1054");

    let ch = if up.contains("CANFD4")
        || up.contains("CAN4")
        || up.contains("TC1014")
        || up.contains("TC1016")
        || up.contains("TC1018")
        || up.contains("TC1034")
        || up.contains("TC1054")
    {
        4
    } else if up.contains("CANFD2")
        || up.contains("CAN2")
        || up.contains("TC1026")
        || up.contains("TC1012")
        || up.contains("TC1002")
    {
        2
    } else if up.contains("CANFD1")
        || up.contains("CAN1")
        || up.contains("TC1011")
        || up.contains("TC1013")
        || up.contains("TC1001")
    {
        1
    } else {
        2
    };

    let kind = match (ch, is_fd) {
        (1, true) => DeviceKind::CanFd1Ch,
        (1, false) => DeviceKind::Can1Ch,
        (4, true) => DeviceKind::CanFd4Ch,
        (4, false) => DeviceKind::Can4Ch,
        (_, true) => DeviceKind::CanFd2Ch,
        (_, false) => DeviceKind::Can2Ch,
    };
    (kind, ch, is_fd)
}

pub fn encode_tlib_canfd(frame: &CanFrame) -> TLibCanFd {
    let mut props = MASK_CAN_PROP_DIR_TX;
    if frame.is_extended {
        props |= MASK_CAN_PROP_EXTEND;
    }
    if frame.is_remote && !frame.is_fd {
        props |= MASK_CAN_PROP_REMOTE;
    }
    let mut fd_props = 0u8;
    if frame.is_fd {
        fd_props |= MASK_CANFD_PROP_IS_FD;
        if frame.is_brs {
            fd_props |= MASK_CANFD_PROP_IS_BRS;
        }
    }
    let n = (frame.len as usize).min(64);
    let mut data = [0u8; 64];
    data[..n].copy_from_slice(&frame.data[..n]);
    TLibCanFd {
        f_idx_chn: frame.channel,
        f_properties: props,
        f_dlc: if frame.is_fd {
            len_to_dlc(frame.len)
        } else {
            frame.len.min(8)
        },
        f_fd_properties: fd_props,
        f_identifier: frame.id as i32,
        f_time_us: 0,
        f_data: data,
    }
}

pub fn encode_tlib_can(frame: &CanFrame) -> Result<TLibCan, String> {
    if frame.is_fd || frame.len > 8 {
        return Err("当前 TOSUN 经典 CAN 通道不支持 >8 字节或 CAN-FD 帧".into());
    }
    let mut props = MASK_CAN_PROP_DIR_TX;
    if frame.is_extended {
        props |= MASK_CAN_PROP_EXTEND;
    }
    if frame.is_remote {
        props |= MASK_CAN_PROP_REMOTE;
    }
    let n = (frame.len as usize).min(8);
    let mut data = [0u8; 8];
    data[..n].copy_from_slice(&frame.data[..n]);
    Ok(TLibCan {
        f_idx_chn: frame.channel,
        f_properties: props,
        f_dlc: n as u8,
        f_reserved: 0,
        f_identifier: frame.id as i32,
        f_time_us: 0,
        f_data: data,
    })
}

pub fn decode_tlib_canfd(raw: &TLibCanFd, timestamp_us: u64) -> Option<TsMasterEvent> {
    if (raw.f_properties & MASK_CAN_PROP_ERROR) != 0 {
        return Some(TsMasterEvent::BusError {
            channel: raw.f_idx_chn,
            bus_state: BusState::Warning,
        });
    }
    // Filter out any TX echo frames (TX frames are already recorded by the TX worker).
    if (raw.f_properties & MASK_CAN_PROP_DIR_TX) != 0 {
        return None;
    }
    let is_fd = (raw.f_fd_properties & MASK_CANFD_PROP_IS_FD) != 0;
    let is_brs = is_fd && (raw.f_fd_properties & MASK_CANFD_PROP_IS_BRS) != 0;
    let is_extended = (raw.f_properties & MASK_CAN_PROP_EXTEND) != 0;
    let is_remote = !is_fd && (raw.f_properties & MASK_CAN_PROP_REMOTE) != 0;
    let id = if is_extended {
        (raw.f_identifier as u32) & 0x1FFF_FFFF
    } else {
        (raw.f_identifier as u32) & 0x0000_07FF
    };
    let len = if is_fd {
        dlc_to_len(raw.f_dlc)
    } else {
        raw.f_dlc.min(8)
    };
    let mut data = [0u8; 64];
    let n = (len as usize).min(64);
    data[..n].copy_from_slice(&raw.f_data[..n]);

    Some(TsMasterEvent::Frame(CanFrame {
        timestamp_us,
        id,
        channel: raw.f_idx_chn,
        len,
        is_extended,
        is_remote,
        is_fd,
        is_brs,
        single_shot: false,
        direction: FrameDirection::Rx,
        data,
    }))
}

pub fn tscan_error_text(code: u32) -> &'static str {
    match code {
        0 => "OK",
        1 => "Index out of range",
        2 => "Connect failed (设备打开失败或权限不足)",
        3 => "Device not found",
        4 => "Error code not valid",
        5 => "HID device already connected",
        6 => "HID write data failed",
        7 => "HID read data failed",
        8 => "HID TX buffer overrun",
        31 => "Transmit timed out",
        41 => "HW API parameter invalid",
        49 => "Software API parameter invalid",
        50 => "Software API timed out",
        51 => "Set hardware config failed",
        58 => "CAN message transmit failed",
        59 => "No response from hardware",
        61 => "Receive buffer empty",
        77 => "DLL/SO not ready",
        78 => "Feature not supported",
        106 => "Specified baudrate not available",
        117 => "FIFO not enabled",
        118 => "Invalid handle",
        _ => "libTSCAN operation error",
    }
}

// ── Dynamic FFI bindings (`extern "system"` = SysV C on Linux, stdcall/Win64 on Windows) ──

type FnInitLibTsCan = unsafe extern "system" fn(bool, bool, bool);
type FnFinalizeLibTsCan = unsafe extern "system" fn();
type FnScanDevices = unsafe extern "system" fn(*mut u32) -> u32;
type FnGetDeviceInfo =
    unsafe extern "system" fn(u32, *mut *const c_char, *mut *const c_char, *mut *const c_char) -> u32;
type FnConnect = unsafe extern "system" fn(*const c_char, *mut usize) -> u32;
type FnDisconnectByHandle = unsafe extern "system" fn(usize) -> u32;
type FnConfigCanByBaudrate = unsafe extern "system" fn(usize, i32, f64, u32) -> u32;
type FnConfigCanFdByBaudrate =
    unsafe extern "system" fn(usize, i32, f64, f64, i32, i32, u32) -> u32;
type FnTransmitCanAsync = unsafe extern "system" fn(usize, *const TLibCan) -> u32;
type FnTransmitCanFdAsync = unsafe extern "system" fn(usize, *const TLibCanFd) -> u32;
type FnReceiveCanFdMsgs =
    unsafe extern "system" fn(usize, *mut TLibCanFd, *mut i32, u8, u8) -> u32;
type FnClearCanFdBuffers = unsafe extern "system" fn(usize, i32) -> u32;
type FnGetCanChannelCount = unsafe extern "system" fn(usize, *mut i32) -> u32;

struct TsCanApi {
    lib_path: PathBuf,
    _init: FnInitLibTsCan,
    _finalize: FnFinalizeLibTsCan,
    scan_devices: FnScanDevices,
    get_device_info: FnGetDeviceInfo,
    connect: FnConnect,
    disconnect_by_handle: FnDisconnectByHandle,
    config_can_by_baudrate: FnConfigCanByBaudrate,
    config_canfd_by_baudrate: FnConfigCanFdByBaudrate,
    transmit_can_async: FnTransmitCanAsync,
    transmit_canfd_async: FnTransmitCanFdAsync,
    receive_canfd_msgs: FnReceiveCanFdMsgs,
    clear_canfd_buffers: FnClearCanFdBuffers,
    get_can_channel_count: Option<FnGetCanChannelCount>,
}

// Loaded process-lifetime shared library function pointers are thread-safe to invoke.
unsafe impl Send for TsCanApi {}
unsafe impl Sync for TsCanApi {}

static TSCAN_API: OnceLock<Result<TsCanApi, String>> = OnceLock::new();
static TSCAN_LIFECYCLE_LOCK: Mutex<()> = Mutex::new(());

fn candidate_lib_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(env_path) = std::env::var("TSCAN_LIB_PATH") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            if let Some(parent) = p.parent() {
                dirs.push(parent.to_path_buf());
            }
        } else if !p.as_os_str().is_empty() {
            dirs.push(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        dirs.push(exe_dir.to_path_buf());
        dirs.push(exe_dir.join("libs"));
        dirs.push(exe_dir.join("libs").join("tsmaster"));
        dirs.push(exe_dir.join("tsmaster"));
        // Dev/release binary inside target/{debug,release}/ -> walk up to repo root
        if let Some(p2) = exe_dir.parent().and_then(|p| p.parent()) {
            dirs.push(p2.join("libs"));
            dirs.push(p2.join("libs").join("tsmaster"));
            dirs.push(p2.join("docs").join("protocol").join("tsmaster-api"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("libs"));
        dirs.push(cwd.join("libs").join("tsmaster"));
        dirs.push(cwd.join("docs").join("protocol").join("tsmaster-api"));
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/local/lib"));
        dirs.push(PathBuf::from("/usr/lib"));
        dirs.push(PathBuf::from("/usr/lib64"));
        dirs.push(PathBuf::from("/opt/tosun/lib"));
        dirs.push(PathBuf::from("/opt/tsmaster/lib"));
    }
    #[cfg(windows)]
    {
        dirs.push(PathBuf::from(r"C:\Program Files\TOSUN\TSMaster\bin64"));
        dirs.push(PathBuf::from(r"C:\Program Files (x86)\TOSUN\TSMaster\bin64"));
        dirs.push(PathBuf::from(r"C:\Program Files (x86)\TOSUN\TSMaster\bin"));
        dirs.push(PathBuf::from(r"C:\Program Files\TOSUN\TSMaster\bin"));
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            dirs.push(PathBuf::from(&local_app).join(r"Programs\TOSUN\TSMaster\bin64"));
            dirs.push(PathBuf::from(&local_app).join(r"Programs\TOSUN\TSMaster\bin"));
        }
    }
    dirs
}

#[cfg(target_os = "linux")]
mod linux_tsh_shim {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::sync::atomic::{AtomicPtr, Ordering};

    static TSH_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    pub fn register_tsh_handle(handle: *mut c_void) {
        TSH_HANDLE.store(handle, Ordering::Release);
    }

    #[inline]
    fn resolve(cache: &AtomicPtr<c_void>, sym: &CStr) -> *mut c_void {
        let p = cache.load(Ordering::Acquire);
        if !p.is_null() {
            return p;
        }
        let h = TSH_HANDLE.load(Ordering::Acquire);
        if !h.is_null() {
            let resolved = unsafe { libc::dlsym(h, sym.as_ptr()) };
            if !resolved.is_null() {
                cache.store(resolved, Ordering::Release);
                return resolved;
            }
        }
        unsafe { libc::dlsym(libc::RTLD_NEXT, sym.as_ptr()) }
    }

    /// Workaround 1: TOSUN's Linux `libTSH.so` (`HIDControl.cpp:AddHIDDevice`) calls
    /// `pthread_setschedparam(tRead.native_handle(), ...)` after `tRead.detach()` (passing `0`),
    /// which SIGSEGVs on glibc >= 2.34. Return `ESRCH` for `thread == 0`, else forward `RTLD_NEXT`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pthread_setschedparam(
        thread: libc::pthread_t,
        policy: c_int,
        param: *const libc::sched_param,
    ) -> c_int {
        if thread == 0 {
            return libc::ESRCH;
        }
        type RealFn =
            unsafe extern "C" fn(libc::pthread_t, c_int, *const libc::sched_param) -> c_int;
        let sym = unsafe { libc::dlsym(libc::RTLD_NEXT, c"pthread_setschedparam".as_ptr()) };
        if sym.is_null() {
            return libc::ENOSYS;
        }
        let real: RealFn = unsafe { std::mem::transmute(sym) };
        unsafe { real(thread, policy, param) }
    }

    /// Workaround 2: WebKitGTK (`libwebkit2gtk-4.1.so.0` in Tauri GUI builds) links
    /// `libhidapi-hidraw.so.0` into the global ELF scope, which hijacks `libTSH.so`'s embedded
    /// `hidapi-libusb` `hid_*@plt` calls (causing `tscan_scan_devices` to return 0).
    /// Exporting these thin forwarders in the main binary routes `libTSH.so`'s `hid_*` calls
    /// directly back to `libTSH.so` itself via `dlsym(TSH_HANDLE, ...)`, while keeping
    /// `pthread_setschedparam` interposition intact (which `RTLD_DEEPBIND` would break).
    macro_rules! hid_forward {
        ($name:ident, $cname:literal, ($($arg:ident : $ty:ty),*) -> $ret:ty, $fallback:expr) => {
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $name($($arg : $ty),*) -> $ret {
                static CACHE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
                let sym = resolve(&CACHE, $cname);
                if sym.is_null() {
                    return $fallback;
                }
                let f: unsafe extern "C" fn($($ty),*) -> $ret = unsafe { std::mem::transmute(sym) };
                unsafe { f($($arg),*) }
            }
        };
    }

    hid_forward!(hid_init, c"hid_init", () -> c_int, -1);
    hid_forward!(hid_exit, c"hid_exit", () -> c_int, -1);
    hid_forward!(hid_enumerate, c"hid_enumerate", (vid: u16, pid: u16) -> *mut c_void, std::ptr::null_mut());
    hid_forward!(hid_free_enumeration, c"hid_free_enumeration", (devs: *mut c_void) -> (), ());
    hid_forward!(hid_open, c"hid_open", (vid: u16, pid: u16, serial: *const c_void) -> *mut c_void, std::ptr::null_mut());
    hid_forward!(hid_open_path, c"hid_open_path", (path: *const c_char) -> *mut c_void, std::ptr::null_mut());
    hid_forward!(hid_write, c"hid_write", (dev: *mut c_void, data: *const u8, len: usize) -> c_int, -1);
    hid_forward!(hid_read_timeout, c"hid_read_timeout", (dev: *mut c_void, data: *mut u8, len: usize, ms: c_int) -> c_int, -1);
    hid_forward!(hid_read, c"hid_read", (dev: *mut c_void, data: *mut u8, len: usize) -> c_int, -1);
    hid_forward!(hid_set_nonblocking, c"hid_set_nonblocking", (dev: *mut c_void, nonblock: c_int) -> c_int, -1);
    hid_forward!(hid_send_feature_report, c"hid_send_feature_report", (dev: *mut c_void, data: *const u8, len: usize) -> c_int, -1);
    hid_forward!(hid_get_feature_report, c"hid_get_feature_report", (dev: *mut c_void, data: *mut u8, len: usize) -> c_int, -1);
    hid_forward!(hid_close, c"hid_close", (dev: *mut c_void) -> (), ());
    hid_forward!(hid_get_manufacturer_string, c"hid_get_manufacturer_string", (dev: *mut c_void, s: *mut c_void, maxlen: usize) -> c_int, -1);
    hid_forward!(hid_get_product_string, c"hid_get_product_string", (dev: *mut c_void, s: *mut c_void, maxlen: usize) -> c_int, -1);
    hid_forward!(hid_get_serial_number_string, c"hid_get_serial_number_string", (dev: *mut c_void, s: *mut c_void, maxlen: usize) -> c_int, -1);
    hid_forward!(hid_get_indexed_string, c"hid_get_indexed_string", (dev: *mut c_void, idx: c_int, s: *mut c_void, maxlen: usize) -> c_int, -1);
    hid_forward!(hid_error, c"hid_error", (dev: *mut c_void) -> *const c_void, std::ptr::null());

    #[allow(dead_code)]
    struct SyncPtr(*const c_void);
    unsafe impl Sync for SyncPtr {}

    #[used]
    static KEEP_SHIMS: [SyncPtr; 19] = [
        SyncPtr(pthread_setschedparam as *const c_void),
        SyncPtr(hid_init as *const c_void),
        SyncPtr(hid_exit as *const c_void),
        SyncPtr(hid_enumerate as *const c_void),
        SyncPtr(hid_free_enumeration as *const c_void),
        SyncPtr(hid_open as *const c_void),
        SyncPtr(hid_open_path as *const c_void),
        SyncPtr(hid_write as *const c_void),
        SyncPtr(hid_read_timeout as *const c_void),
        SyncPtr(hid_read as *const c_void),
        SyncPtr(hid_set_nonblocking as *const c_void),
        SyncPtr(hid_send_feature_report as *const c_void),
        SyncPtr(hid_get_feature_report as *const c_void),
        SyncPtr(hid_close as *const c_void),
        SyncPtr(hid_get_manufacturer_string as *const c_void),
        SyncPtr(hid_get_product_string as *const c_void),
        SyncPtr(hid_get_serial_number_string as *const c_void),
        SyncPtr(hid_get_indexed_string as *const c_void),
        SyncPtr(hid_error as *const c_void),
    ];
}

#[cfg(target_os = "linux")]
fn load_tscan_api_impl() -> Result<TsCanApi, String> {
    const MAIN_LIB: &str = "libTSCANApiOnLinux.so";
    const HELPER_LIB: &str = "libTSH.so";

    let mut target_file: Option<PathBuf> = None;
    if let Ok(env_path) = std::env::var("TSCAN_LIB_PATH") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            target_file = Some(p);
        }
    }
    if target_file.is_none() {
        for dir in candidate_lib_dirs() {
            let candidate = dir.join(MAIN_LIB);
            if candidate.is_file() {
                target_file = Some(candidate);
                break;
            }
        }
    }

    let Some(so_path) = target_file else {
        return Err(format!(
            "未找到 TOSUN 官方驱动库 {MAIN_LIB}（及同目录 {HELPER_LIB}）。\
             请将二者放入 ./libs/tsmaster/、/usr/local/lib/ 或设置环境变量 TSCAN_LIB_PATH 指向库目录"
        ));
    };

    let lib_dir = so_path.parent().map(Path::to_path_buf);
    let prev_cwd = std::env::current_dir().ok();

    // Critical: `libTSCANApiOnLinux.so` resolves `./libTSH.so` relative to CWD during
    // `initialize_lib_tscan`, so temporarily switch CWD to the library folder for one-time init.
    if let Some(ref dir) = lib_dir {
        let _ = std::env::set_current_dir(dir);
    }

    let load_res = (|| -> Result<TsCanApi, String> {
        unsafe {
            if let Some(ref dir) = lib_dir {
                let tsh_path = dir.join(HELPER_LIB);
                if tsh_path.is_file()
                    && let Ok(c_tsh) = CString::new(tsh_path.to_string_lossy().as_bytes())
                {
                    let tsh_h = libc::dlopen(c_tsh.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                    if !tsh_h.is_null() {
                        linux_tsh_shim::register_tsh_handle(tsh_h);
                    }
                }
            }
            let c_main = CString::new(so_path.to_string_lossy().as_bytes())
                .map_err(|_| "invalid library path".to_string())?;
            let handle = libc::dlopen(c_main.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                let err_ptr = libc::dlerror();
                let msg = if err_ptr.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    CStr::from_ptr(err_ptr).to_string_lossy().into_owned()
                };
                return Err(format!("加载 {} 失败: {msg}", so_path.display()));
            }

            let sym = |name: &[u8]| -> Result<*mut c_void, String> {
                let p = libc::dlsym(handle, name.as_ptr().cast());
                if p.is_null() {
                    Err(format!(
                        "{} 缺少导出符号 {}",
                        so_path.display(),
                        String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                    ))
                } else {
                    Ok(p)
                }
            };
            let opt_sym = |name: &[u8]| -> Option<*mut c_void> {
                let p = libc::dlsym(handle, name.as_ptr().cast());
                if p.is_null() { None } else { Some(p) }
            };

            let init: FnInitLibTsCan = std::mem::transmute(sym(b"initialize_lib_tscan\0")?);
            let finalize: FnFinalizeLibTsCan = std::mem::transmute(sym(b"finalize_lib_tscan\0")?);
            let api = TsCanApi {
                lib_path: so_path.clone(),
                _init: init,
                _finalize: finalize,
                scan_devices: std::mem::transmute(sym(b"tscan_scan_devices\0")?),
                get_device_info: std::mem::transmute(sym(b"tscan_get_device_info\0")?),
                connect: std::mem::transmute(sym(b"tscan_connect\0")?),
                disconnect_by_handle: std::mem::transmute(sym(b"tscan_disconnect_by_handle\0")?),
                config_can_by_baudrate: std::mem::transmute(sym(b"tscan_config_can_by_baudrate\0")?),
                config_canfd_by_baudrate: std::mem::transmute(sym(
                    b"tscan_config_canfd_by_baudrate\0",
                )?),
                transmit_can_async: std::mem::transmute(sym(b"tscan_transmit_can_async\0")?),
                transmit_canfd_async: std::mem::transmute(sym(b"tscan_transmit_canfd_async\0")?),
                receive_canfd_msgs: std::mem::transmute(sym(b"tsfifo_receive_canfd_msgs\0")?),
                clear_canfd_buffers: std::mem::transmute(sym(
                    b"tsfifo_clear_canfd_receive_buffers\0",
                )?),
                get_can_channel_count: opt_sym(b"tscan_get_can_channel_count\0")
                    .map(|p| std::mem::transmute(p)),
            };
            // Initialize with FIFO enabled, error frames enabled, host-aligned timing
            (api._init)(true, true, false);
            Ok(api)
        }
    })();

    if let Some(orig) = prev_cwd {
        let _ = std::env::set_current_dir(orig);
    }

    load_res
}

#[cfg(windows)]
fn load_tscan_api_impl() -> Result<TsCanApi, String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }

    const MAIN_LIB: &str = "libTSCAN.dll";
    const HELPER_LIB: &str = "libTSH.dll";

    let mut target_file: Option<PathBuf> = None;
    if let Ok(env_path) = std::env::var("TSCAN_LIB_PATH") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            target_file = Some(p);
        }
    }
    if target_file.is_none() {
        for dir in candidate_lib_dirs() {
            let candidate = dir.join(MAIN_LIB);
            if candidate.is_file() {
                target_file = Some(candidate);
                break;
            }
        }
    }

    unsafe {
        if let Some(ref dll_path) = target_file
            && let Some(dir) = dll_path.parent()
        {
            let tsh_path = dir.join(HELPER_LIB);
            if tsh_path.is_file()
                && let Ok(c_tsh) = CString::new(tsh_path.to_string_lossy().as_bytes())
            {
                let _ = LoadLibraryA(c_tsh.as_bytes_with_nul().as_ptr());
            }
        }
        let load_path = target_file
            .clone()
            .unwrap_or_else(|| PathBuf::from(MAIN_LIB));
        let c_main = CString::new(load_path.to_string_lossy().as_bytes())
            .map_err(|_| "invalid dll path".to_string())?;
        let handle = LoadLibraryA(c_main.as_bytes_with_nul().as_ptr());
        if handle.is_null() {
            return Err(
                "未找到 TOSUN libTSCAN.dll（请安装 TSMaster，或将 libTSCAN.dll + libTSH.dll 放入程序目录 / ./libs/tsmaster/ 或配置 TSCAN_LIB_PATH）"
                    .into(),
            );
        }
        let sym = |name: &[u8]| -> Result<*mut c_void, String> {
            let p = GetProcAddress(handle, name.as_ptr());
            if p.is_null() {
                Err(format!(
                    "{} 缺少导出符号 {}",
                    load_path.display(),
                    String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                ))
            } else {
                Ok(p)
            }
        };
        let opt_sym = |name: &[u8]| -> Option<*mut c_void> {
            let p = GetProcAddress(handle, name.as_ptr());
            if p.is_null() { None } else { Some(p) }
        };

        let init: FnInitLibTsCan = std::mem::transmute(sym(b"initialize_lib_tscan\0")?);
        let finalize: FnFinalizeLibTsCan = std::mem::transmute(sym(b"finalize_lib_tscan\0")?);
        let api = TsCanApi {
            lib_path: load_path.clone(),
            _init: init,
            _finalize: finalize,
            scan_devices: std::mem::transmute(sym(b"tscan_scan_devices\0")?),
            get_device_info: std::mem::transmute(sym(b"tscan_get_device_info\0")?),
            connect: std::mem::transmute(sym(b"tscan_connect\0")?),
            disconnect_by_handle: std::mem::transmute(sym(b"tscan_disconnect_by_handle\0")?),
            config_can_by_baudrate: std::mem::transmute(sym(b"tscan_config_can_by_baudrate\0")?),
            config_canfd_by_baudrate: std::mem::transmute(sym(
                b"tscan_config_canfd_by_baudrate\0",
            )?),
            transmit_can_async: std::mem::transmute(sym(b"tscan_transmit_can_async\0")?),
            transmit_canfd_async: std::mem::transmute(sym(b"tscan_transmit_canfd_async\0")?),
            receive_canfd_msgs: std::mem::transmute(sym(b"tsfifo_receive_canfd_msgs\0")?),
            clear_canfd_buffers: std::mem::transmute(sym(b"tsfifo_clear_canfd_receive_buffers\0")?),
            get_can_channel_count: opt_sym(b"tscan_get_can_channel_count\0")
                .map(|p| std::mem::transmute(p)),
        };
        (api._init)(true, true, false);
        Ok(api)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn load_tscan_api_impl() -> Result<TsCanApi, String> {
    Err("TOSUN TSMaster libTSCAN 后端当前仅支持 Linux 与 Windows 平台".into())
}

fn load_api() -> Result<&'static TsCanApi, String> {
    TSCAN_API
        .get_or_init(load_tscan_api_impl)
        .as_ref()
        .map_err(Clone::clone)
}

pub fn loaded_library_path() -> Option<String> {
    load_api()
        .ok()
        .map(|api| api.lib_path.display().to_string())
}

// ── Linux sysfs USB enumeration (VID 0x5453) for model/serial enrichment & permission diagnostics ──

#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
struct LinuxSysfsTosun {
    vid: u16,
    pid: u16,
    manufacturer: String,
    product: String,
    serial: Option<String>,
    usb_dev_path: Option<String>,
}

#[cfg(target_os = "linux")]
fn scan_linux_sysfs_tosun() -> Vec<LinuxSysfsTosun> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else {
        return out;
    };
    let read_trim = |p: PathBuf| -> Option<String> {
        let s = std::fs::read_to_string(p).ok()?;
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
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
        let manufacturer = read_trim(dir.join("manufacturer")).unwrap_or_else(|| "TOSUN".into());
        let product =
            read_trim(dir.join("product")).unwrap_or_else(|| format!("TOSUN USB ({vid:04X}:{pid:04X})"));
        let serial = read_trim(dir.join("serial"));
        let usb_dev_path = match (
            read_trim(dir.join("busnum")).and_then(|s| s.parse::<u32>().ok()),
            read_trim(dir.join("devnum")).and_then(|s| s.parse::<u32>().ok()),
        ) {
            (Some(b), Some(d)) => Some(format!("/dev/bus/usb/{b:03}/{d:03}")),
            _ => None,
        };
        out.push(LinuxSysfsTosun {
            vid,
            pid,
            manufacturer,
            product,
            serial,
            usb_dev_path,
        });
    }
    out
}

unsafe fn c_ptr_to_opt_string(p: *const c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn format_device_label(model: &str, kind: DeviceKind, serial: Option<&str>) -> String {
    match serial {
        Some(sn) if !sn.is_empty() => {
            let short = if sn.len() > 8 { &sn[sn.len() - 8..] } else { sn };
            format!("{model} [TSMaster · {} · #{short}]", kind.label())
        }
        _ => format!("{model} [TSMaster · {}]", kind.label()),
    }
}

fn force_lib_tscan() -> bool {
    matches!(
        std::env::var("TSCAN_FORCE_LIB").ok().as_deref(),
        Some("1" | "true" | "yes")
    )
}

/// Scans online TOSUN TSMaster USB analyzers.
///
/// Prefers pure-Rust native OS HID enumeration (zero `.so`/`.dll` loaded). Only queries
/// `libTSCAN` if `TSCAN_FORCE_LIB=1` is set or no native HID TOSUN devices were discovered.
pub fn scan_tsmaster_devices() -> Vec<TsMasterDeviceInfo> {
    let mut out: Vec<TsMasterDeviceInfo> = Vec::new();

    // 1. Pure-Rust native HID enumeration (Linux sysfs/hidraw + Windows SetupAPI/HidD)
    if !force_lib_tscan() {
        for (idx, d) in enumerate_native_tosun_devices().into_iter().enumerate() {
            let (kind, channel_count, supports_fd) = infer_tosun_capabilities(&d.product);
            let port_name = match d.serial.as_deref() {
                Some(sn) if !sn.is_empty() => format!("{TSMASTER_PREFIX}{sn}"),
                _ => format!("{TSMASTER_PREFIX}index-{idx}"),
            };
            let label = format_device_label(&d.product, kind, d.serial.as_deref());
            out.push(TsMasterDeviceInfo {
                port_name,
                label,
                manufacturer: d.manufacturer,
                model: d.product,
                serial: d.serial,
                vid: d.vid,
                pid: d.pid,
                kind,
                channel_count,
                supports_fd,
                usb_dev_path: d.usb_dev_path,
            });
        }
        if !out.is_empty() {
            return out;
        }
    }

    // 2. Fallback: dynamic libTSCAN enumeration (only when native HID found nothing or forced)
    let _guard = TSCAN_LIFECYCLE_LOCK.lock().unwrap();

    #[cfg(target_os = "linux")]
    let sysfs_list = scan_linux_sysfs_tosun();

    if let Ok(api) = load_api() {
        let mut count: u32 = 0;
        let rc = unsafe { (api.scan_devices)(&mut count) };
        if rc == ERR_OK && count > 0 {
            for idx in 0..count {
                let mut mfg_p: *const c_char = std::ptr::null();
                let mut prod_p: *const c_char = std::ptr::null();
                let mut sn_p: *const c_char = std::ptr::null();
                let _ = unsafe { (api.get_device_info)(idx, &mut mfg_p, &mut prod_p, &mut sn_p) };
                #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
                let mut mfg = unsafe { c_ptr_to_opt_string(mfg_p) };
                #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
                let mut prod = unsafe { c_ptr_to_opt_string(prod_p) };
                #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
                let mut serial = unsafe { c_ptr_to_opt_string(sn_p) };
                #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
                let mut vid = TOSUN_USB_VID;
                #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
                let mut pid = 0x0001u16;
                #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
                let mut usb_dev_path: Option<String> = None;

                #[cfg(target_os = "linux")]
                {
                    let matched = if let Some(ref sn) = serial {
                        sysfs_list
                            .iter()
                            .find(|s| s.serial.as_deref() == Some(sn.as_str()))
                            .or_else(|| sysfs_list.get(idx as usize))
                    } else {
                        sysfs_list.get(idx as usize)
                    };
                    if let Some(s) = matched {
                        vid = s.vid;
                        pid = s.pid;
                        if mfg.is_none() {
                            mfg = Some(s.manufacturer.clone());
                        }
                        if prod.is_none() {
                            prod = Some(s.product.clone());
                        }
                        if serial.is_none() {
                            serial = s.serial.clone();
                        }
                        usb_dev_path = s.usb_dev_path.clone();
                    }
                }

                let model = prod.unwrap_or_else(|| format!("TOSUN TSMaster Device #{idx}"));
                let manufacturer = mfg.unwrap_or_else(|| "TOSUN".into());
                let (kind, channel_count, supports_fd) = infer_tosun_capabilities(&model);
                let port_name = match serial.as_deref() {
                    Some(sn) if !sn.is_empty() => format!("{TSMASTER_PREFIX}{sn}"),
                    _ => format!("{TSMASTER_PREFIX}index-{idx}"),
                };
                let label = format_device_label(&model, kind, serial.as_deref());
                out.push(TsMasterDeviceInfo {
                    port_name,
                    label,
                    manufacturer,
                    model,
                    serial,
                    vid,
                    pid,
                    kind,
                    channel_count,
                    supports_fd,
                    usb_dev_path,
                });
            }
        }
    }

    #[cfg(target_os = "linux")]
    if out.is_empty() && !sysfs_list.is_empty() {
        for (idx, s) in sysfs_list.into_iter().enumerate() {
            let (kind, channel_count, supports_fd) = infer_tosun_capabilities(&s.product);
            let port_name = match s.serial.as_deref() {
                Some(sn) if !sn.is_empty() => format!("{TSMASTER_PREFIX}{sn}"),
                _ => format!("{TSMASTER_PREFIX}index-{idx}"),
            };
            let label = format_device_label(&s.product, kind, s.serial.as_deref());
            out.push(TsMasterDeviceInfo {
                port_name,
                label,
                manufacturer: s.manufacturer,
                model: s.product,
                serial: s.serial,
                vid: s.vid,
                pid: s.pid,
                kind,
                channel_count,
                supports_fd,
                usb_dev_path: s.usb_dev_path,
            });
        }
    }

    out
}

enum TsMasterBackend {
    Native(TosunHidDevice),
    LibTsCan { handle: usize, io_lock: Mutex<()> },
}

/// Live connected handle to a TOSUN TSMaster hardware analyzer (Native HID or `libTSCAN` fallback).
pub struct TsMasterDevice {
    backend: TsMasterBackend,
    pub info: TsMasterDeviceInfo,
}

unsafe impl Send for TsMasterDevice {}
unsafe impl Sync for TsMasterDevice {}

impl Drop for TsMasterDevice {
    fn drop(&mut self) {
        if let TsMasterBackend::LibTsCan { handle, .. } = self.backend {
            let _guard = TSCAN_LIFECYCLE_LOCK.lock().unwrap();
            if let Ok(api) = load_api() {
                unsafe {
                    let _ = (api.disconnect_by_handle)(handle);
                }
            }
        }
    }
}

impl TsMasterDevice {
    pub fn open(port_name: &str) -> Result<Self, String> {
        let mut native_err: Option<NativeOpenError> = None;

        // 1. Try pure-Rust native USB HID first (zero external .so/.dll required).
        if !force_lib_tscan() {
            match TosunHidDevice::open(port_name) {
                Ok(native) => {
                    let info = native.info.clone();
                    return Ok(Self {
                        backend: TsMasterBackend::Native(native),
                        info,
                    });
                }
                Err(NativeOpenError::PermissionDenied(msg)) => {
                    return Err(msg);
                }
                Err(err) => {
                    native_err = Some(err);
                }
            }
        }

        // 2. Automatic fallback to dynamic `libTSCAN` (for legacy/non-HID TOSUN hardware or forced).
        match Self::open_via_libtscan(port_name) {
            Ok(dev) => Ok(dev),
            Err(lib_err) => match native_err {
                Some(NativeOpenError::UnsupportedModel(msg)) => {
                    Err(format!("{msg}；但回退 libTSCAN 失败: {lib_err}"))
                }
                Some(NativeOpenError::Transport(msg)) => {
                    Err(format!("TOSUN 原生 HID 打开失败 ({msg})，且未启用 libTSCAN 回退 ({lib_err})"))
                }
                Some(NativeOpenError::NotFound(msg)) => {
                    if load_api().is_ok() {
                        Err(lib_err)
                    } else {
                        Err(msg)
                    }
                }
                Some(NativeOpenError::PermissionDenied(msg)) => Err(msg),
                None => Err(lib_err),
            },
        }
    }

    fn open_via_libtscan(port_name: &str) -> Result<Self, String> {
        let api = load_api()?;
        let _guard = TSCAN_LIFECYCLE_LOCK.lock().unwrap();

        #[cfg(target_os = "linux")]
        let sysfs_list = scan_linux_sysfs_tosun();

        let target_key = port_name.strip_prefix(TSMASTER_PREFIX).unwrap_or(port_name);

        let mut dev_count: u32 = 0;
        let _ = unsafe { (api.scan_devices)(&mut dev_count) };
        if dev_count == 0 {
            return Err("未扫描到在线的 TOSUN TSMaster USB 硬件，请检查 USB 连接".into());
        }

        let mut info = TsMasterDeviceInfo {
            port_name: port_name.to_string(),
            label: format!("TOSUN TSMaster ({target_key})"),
            manufacturer: "TOSUN".into(),
            model: "TOSUN TSMaster Analyzer".into(),
            serial: if target_key.is_empty()
                || target_key.starts_with("index-")
                || target_key.parse::<usize>().is_ok()
            {
                None
            } else {
                Some(target_key.to_string())
            },
            vid: TOSUN_USB_VID,
            pid: 0x0001,
            kind: DeviceKind::CanFd4Ch,
            channel_count: 4,
            supports_fd: true,
            usb_dev_path: None,
        };

        for idx in 0..dev_count {
            let mut mfg_p: *const c_char = std::ptr::null();
            let mut prod_p: *const c_char = std::ptr::null();
            let mut sn_p: *const c_char = std::ptr::null();
            let _ = unsafe { (api.get_device_info)(idx, &mut mfg_p, &mut prod_p, &mut sn_p) };
            let mfg = unsafe { c_ptr_to_opt_string(mfg_p) };
            let prod = unsafe { c_ptr_to_opt_string(prod_p) };
            let serial = unsafe { c_ptr_to_opt_string(sn_p) };
            let matches = idx == 0
                || serial
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(target_key));
            if matches {
                if let Some(m) = mfg {
                    info.manufacturer = m;
                }
                if let Some(p) = prod {
                    let (kind, ch, fd) = infer_tosun_capabilities(&p);
                    info.model = p;
                    info.kind = kind;
                    info.channel_count = ch;
                    info.supports_fd = fd;
                }
                if serial.is_some() {
                    info.serial = serial;
                }
                #[cfg(target_os = "linux")]
                if let Some(s) = sysfs_list.get(idx as usize) {
                    info.vid = s.vid;
                    info.pid = s.pid;
                    info.usb_dev_path = s.usb_dev_path.clone();
                    if info.model == "TOSUN TSMaster Analyzer" {
                        let (kind, ch, fd) = infer_tosun_capabilities(&s.product);
                        info.model = s.product.clone();
                        info.kind = kind;
                        info.channel_count = ch;
                        info.supports_fd = fd;
                    }
                    if info.serial.is_none() {
                        info.serial = s.serial.clone();
                    }
                }
                if info
                    .serial
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(target_key))
                {
                    break;
                }
            }
        }
        info.label = format_device_label(&info.model, info.kind, info.serial.as_deref());

        let mut handle: usize = 0;
        let rc = if let Some(ref sn) = info.serial
            && !sn.is_empty()
            && !sn.starts_with("index-")
        {
            let c_sn = CString::new(sn.as_str()).map_err(|_| "invalid serial".to_string())?;
            let r = unsafe { (api.connect)(c_sn.as_ptr(), &mut handle) };
            if r != ERR_OK && r != ERR_ALREADY_CONNECTED {
                let mut h2: usize = 0;
                let r2 = unsafe { (api.connect)(std::ptr::null(), &mut h2) };
                if r2 == ERR_OK || r2 == ERR_ALREADY_CONNECTED {
                    handle = h2;
                    r2
                } else {
                    r
                }
            } else {
                r
            }
        } else {
            unsafe { (api.connect)(std::ptr::null(), &mut handle) }
        };

        if (rc != ERR_OK && rc != ERR_ALREADY_CONNECTED) || handle == 0 {
            #[cfg(target_os = "linux")]
            if rc == ERR_CONNECT_FAILED {
                let node = info
                    .usb_dev_path
                    .as_deref()
                    .unwrap_or("/dev/bus/usb (VID=5453)");
                let writable = info
                    .usb_dev_path
                    .as_deref()
                    .and_then(|p| std::fs::OpenOptions::new().read(true).write(true).open(p).ok())
                    .is_some();
                if !writable {
                    return Err(format!(
                        "无法打开 TOSUN USB 设备（{node} 缺少写权限，libTSCAN error={rc}）。\
                         请运行 `sudo ./scripts/install-udev.sh` 安装 VID=5453 udev 规则后重新插拔设备"
                    ));
                }
            }
            return Err(format!(
                "TOSUN tscan_connect({port_name}) 失败: error={rc} ({})",
                tscan_error_text(rc)
            ));
        }

        if let Some(get_ch_cnt) = api.get_can_channel_count {
            let mut ch_cnt: i32 = 0;
            if unsafe { get_ch_cnt(handle, &mut ch_cnt) } == ERR_OK && (1..=4).contains(&ch_cnt) {
                info.channel_count = ch_cnt as u8;
                info.kind = match (info.channel_count, info.supports_fd) {
                    (1, true) => DeviceKind::CanFd1Ch,
                    (1, false) => DeviceKind::Can1Ch,
                    (4, true) => DeviceKind::CanFd4Ch,
                    (4, false) => DeviceKind::Can4Ch,
                    (_, true) => DeviceKind::CanFd2Ch,
                    (_, false) => DeviceKind::Can2Ch,
                };
            }
        }

        Ok(Self {
            backend: TsMasterBackend::LibTsCan {
                handle,
                io_lock: Mutex::new(()),
            },
            info,
        })
    }

    pub fn is_native(&self) -> bool {
        matches!(self.backend, TsMasterBackend::Native(_))
    }

    pub fn backend_label(&self) -> String {
        match &self.backend {
            TsMasterBackend::Native(native) => native.backend_label(),
            TsMasterBackend::LibTsCan { .. } => {
                format!("TOSUN libTSCAN ({}ch)", self.info.channel_count)
            }
        }
    }

    pub fn configure_channel(
        &self,
        channel: u8,
        arb_kbps: u32,
        data_kbps: u32,
        listen_only: bool,
        enable_120_ohm: bool,
    ) -> Result<(), String> {
        match &self.backend {
            TsMasterBackend::Native(native) => {
                native.configure_channel(channel, arb_kbps, data_kbps, listen_only, enable_120_ohm)
            }
            TsMasterBackend::LibTsCan { handle, io_lock } => {
                let api = load_api()?;
                let _io = io_lock.lock().unwrap();
                let eff_120 = match std::env::var("TSCAN_120OHM").ok().as_deref() {
                    Some("0" | "false" | "off" | "none") => false,
                    Some("1" | "true" | "on" | "all") => true,
                    Some("ch0") => channel == 0,
                    Some("ch1") => channel == 1,
                    _ => enable_120_ohm,
                };
                let term = if eff_120 { 1u32 } else { 0u32 };
                let rc = if self.info.supports_fd {
                    let mode = if listen_only {
                        LFDM_ACK_OFF
                    } else {
                        LFDM_NORMAL
                    };
                    unsafe {
                        (api.config_canfd_by_baudrate)(
                            *handle,
                            channel as i32,
                            arb_kbps as f64,
                            data_kbps as f64,
                            LFDT_ISO_CAN,
                            mode,
                            term,
                        )
                    }
                } else {
                    unsafe {
                        (api.config_can_by_baudrate)(*handle, channel as i32, arb_kbps as f64, term)
                    }
                };
                if rc != ERR_OK {
                    return Err(format!(
                        "TOSUN CAN{} 配置波特率 ({arb_kbps}k/{data_kbps}k) 失败: error={rc} ({})",
                        channel,
                        tscan_error_text(rc)
                    ));
                }
                unsafe {
                    let _ = (api.clear_canfd_buffers)(*handle, channel as i32);
                }
                Ok(())
            }
        }
    }

    pub fn clear_buffers(&self, channel_count: u8) {
        match &self.backend {
            TsMasterBackend::Native(native) => native.clear_buffers(),
            TsMasterBackend::LibTsCan { handle, io_lock } => {
                if let Ok(api) = load_api() {
                    let _io = io_lock.lock().unwrap();
                    for ch in 0..channel_count {
                        unsafe {
                            let _ = (api.clear_canfd_buffers)(*handle, ch as i32);
                        }
                    }
                }
            }
        }
    }

    pub fn stop_channels(&self, channel_count: u8) {
        match &self.backend {
            TsMasterBackend::Native(native) => native.stop_channels(),
            TsMasterBackend::LibTsCan { .. } => self.clear_buffers(channel_count),
        }
    }

    pub fn send_frame(&self, frame: &CanFrame) -> Result<(), String> {
        match &self.backend {
            TsMasterBackend::Native(native) => native.send_frame(frame),
            TsMasterBackend::LibTsCan { handle, io_lock } => {
                if frame.channel >= self.info.channel_count {
                    return Err(format!(
                        "通道 CAN{} 超出当前 TOSUN 设备通道数（共 {} 路：CAN0..CAN{}）",
                        frame.channel,
                        self.info.channel_count,
                        self.info.channel_count.saturating_sub(1)
                    ));
                }
                let api = load_api()?;
                let _io = io_lock.lock().unwrap();
                let rc = if frame.is_fd {
                    if !self.info.supports_fd {
                        return Err("当前 TOSUN 经典 CAN 通道不支持 CAN-FD 帧".into());
                    }
                    let msg = encode_tlib_canfd(frame);
                    unsafe { (api.transmit_canfd_async)(*handle, &msg) }
                } else {
                    let msg = encode_tlib_can(frame)?;
                    unsafe { (api.transmit_can_async)(*handle, &msg) }
                };
                if rc != ERR_OK {
                    return Err(format!(
                        "TOSUN CAN{} 发送失败: error={rc} ({})",
                        frame.channel,
                        tscan_error_text(rc)
                    ));
                }
                Ok(())
            }
        }
    }

    /// Drains all currently queued RX CAN/CAN-FD frames across enabled channels.
    pub fn receive_batch(
        &self,
        enabled: &[bool],
        timestamp_us: u64,
        out: &mut Vec<TsMasterEvent>,
    ) -> Result<usize, String> {
        match &self.backend {
            TsMasterBackend::Native(native) => native.receive_batch(enabled, timestamp_us, out),
            TsMasterBackend::LibTsCan { handle, io_lock } => {
                let api = load_api()?;
                let _io = io_lock.lock().unwrap();
                let mut buf = [TLibCanFd::default(); 256];
                let mut total = 0usize;

                for (ch, &en) in enabled
                    .iter()
                    .enumerate()
                    .take(self.info.channel_count as usize)
                {
                    if !en {
                        continue;
                    }
                    loop {
                        let mut count: i32 = buf.len() as i32;
                        let rc = unsafe {
                            (api.receive_canfd_msgs)(
                                *handle,
                                buf.as_mut_ptr(),
                                &mut count,
                                ch as u8,
                                ONLY_RX_MESSAGES,
                            )
                        };
                        if rc != ERR_OK && rc != ERR_RX_BUFFER_EMPTY {
                            return Err(format!(
                                "TOSUN CAN{ch} 接收失败: error={rc} ({})",
                                tscan_error_text(rc)
                            ));
                        }
                        let n = count.clamp(0, buf.len() as i32) as usize;
                        for raw in &buf[..n] {
                            if let Some(ev) = decode_tlib_canfd(raw, timestamp_us) {
                                out.push(ev);
                                total += 1;
                            }
                        }
                        if n < buf.len() {
                            break;
                        }
                    }
                }
                Ok(total)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_struct_sizes_match_official_headers() {
        assert_eq!(std::mem::size_of::<TLibCan>(), 24);
        assert_eq!(std::mem::size_of::<TLibCanFd>(), 80);
    }

    #[test]
    fn dlc_length_roundtrip_all_fd_sizes() {
        for &(len, dlc) in &[
            (0u8, 0u8),
            (8, 8),
            (12, 9),
            (16, 10),
            (20, 11),
            (24, 12),
            (32, 13),
            (48, 14),
            (64, 15),
        ] {
            assert_eq!(len_to_dlc(len), dlc);
            assert_eq!(dlc_to_len(dlc), len);
        }
    }

    #[test]
    fn infer_tosun_model_capabilities() {
        assert_eq!(
            infer_tosun_capabilities("TOSUN HS CANFD4.LIN2"),
            (DeviceKind::CanFd4Ch, 4, true)
        );
        assert_eq!(
            infer_tosun_capabilities("TOSUN TC1016"),
            (DeviceKind::CanFd4Ch, 4, true)
        );
        assert_eq!(
            infer_tosun_capabilities("TOSUN TC1026"),
            (DeviceKind::CanFd2Ch, 2, true)
        );
        assert_eq!(
            infer_tosun_capabilities("TOSUN TC1011"),
            (DeviceKind::CanFd1Ch, 1, true)
        );
    }

    #[test]
    fn encode_and_decode_canfd_brs_extended_roundtrip() {
        let payload: Vec<u8> = (0u8..64).collect();
        let mut f = CanFrame::new(2, 0x18DA_F110, &payload).unwrap();
        f.is_extended = true;
        f.is_fd = true;
        f.is_brs = true;

        let mut raw = encode_tlib_canfd(&f);
        assert_eq!(raw.f_idx_chn, 2);
        assert_eq!(raw.f_dlc, 15);
        assert_eq!(raw.f_properties, MASK_CAN_PROP_DIR_TX | MASK_CAN_PROP_EXTEND);
        assert_eq!(
            raw.f_fd_properties,
            MASK_CANFD_PROP_IS_FD | MASK_CANFD_PROP_IS_BRS
        );

        // TX echo is ignored by decoder
        assert!(decode_tlib_canfd(&raw, 1234).is_none());

        // Flip direction to RX and decode
        raw.f_properties &= !MASK_CAN_PROP_DIR_TX;
        let Some(TsMasterEvent::Frame(rx)) = decode_tlib_canfd(&raw, 5678) else {
            panic!("expected decoded CAN-FD frame");
        };
        assert_eq!(rx.channel, 2);
        assert_eq!(rx.id, 0x18DA_F110);
        assert_eq!(rx.len, 64);
        assert!(rx.is_extended && rx.is_fd && rx.is_brs && !rx.is_remote);
        assert_eq!(rx.timestamp_us, 5678);
        assert_eq!(rx.payload(), payload.as_slice());
    }

    #[test]
    fn decode_error_frame_as_bus_error() {
        let raw = TLibCanFd {
            f_idx_chn: 1,
            f_properties: MASK_CAN_PROP_ERROR,
            ..TLibCanFd::default()
        };
        assert_eq!(
            decode_tlib_canfd(&raw, 99),
            Some(TsMasterEvent::BusError {
                channel: 1,
                bus_state: BusState::Warning,
            })
        );
    }
}
