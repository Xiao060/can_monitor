//! Dynamic `PCANBasic.dll` backend for Windows PEAK-System PCAN-USB adapters (`0c72:000c` etc.).
//!
//! Loads `PCANBasic.dll` lazily at runtime via Win32 `LoadLibraryA` / `GetProcAddress`, so there
//! is zero compile-time SDK dependency and the app still runs cleanly on machines without PEAK
//! drivers installed. On non-Windows platforms this module exposes empty stubs.

#[cfg(not(windows))]
use can_monitor_core::{BusState, CanFrame};
use can_monitor_core::DeviceKind;

pub const PCAN_PREFIX: &str = "pcan://";

#[derive(Debug, Clone)]
pub struct PcanDeviceInfo {
    pub channel_id: u16,
    pub port_name: String,
    pub label: String,
    pub model: String,
    pub vid: u16,
    pub pid: u16,
    pub kind: DeviceKind,
    pub supports_fd: bool,
}

#[cfg(not(windows))]
pub fn scan_pcan_devices() -> Vec<PcanDeviceInfo> {
    Vec::new()
}

#[cfg(not(windows))]
pub struct PcanChannel;

#[cfg(not(windows))]
impl PcanChannel {
    pub fn open(_port_name: &str, _arb_kbps: u32) -> Result<Self, String> {
        Err("PCAN-Basic DLL 后端仅适用于 Windows；在 Linux 上请使用自动识别的 socketcan://can0 接口".into())
    }

    pub fn send_frame(&self, _frame: &CanFrame) -> Result<(), String> {
        Err("unsupported on non-Windows".into())
    }

    pub fn try_read(&self, _timestamp_us: u64) -> Result<Option<CanFrame>, String> {
        Ok(None)
    }

    pub fn bus_state(&self) -> BusState {
        BusState::Normal
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use can_monitor_core::{BusState, CanFrame, DeviceKind, FrameDirection};

    use super::{PCAN_PREFIX, PcanDeviceInfo};

    const PCAN_ERROR_OK: u32 = 0x00000;
    const PCAN_ERROR_QRCVEMPTY: u32 = 0x00020;
    const PCAN_ERROR_BUSWARNING: u32 = 0x00008;
    const PCAN_ERROR_BUSPASSIVE: u32 = 0x40000;
    const PCAN_ERROR_BUSOFF: u32 = 0x00010;

    const PCAN_CHANNEL_CONDITION: u8 = 0x01;
    const PCAN_CHANNEL_AVAILABLE: u32 = 0x01;
    const PCAN_CHANNEL_OCCUPIED: u32 = 0x02;

    const PCAN_MESSAGE_RTR: u8 = 0x01;
    const PCAN_MESSAGE_EXTENDED: u8 = 0x02;
    const PCAN_MESSAGE_STATUS: u8 = 0x80;

    const PCAN_USBBUS_CHANNELS: [(u16, &str); 8] = [
        (0x51, "PCAN_USBBUS1"),
        (0x52, "PCAN_USBBUS2"),
        (0x53, "PCAN_USBBUS3"),
        (0x54, "PCAN_USBBUS4"),
        (0x55, "PCAN_USBBUS5"),
        (0x56, "PCAN_USBBUS6"),
        (0x57, "PCAN_USBBUS7"),
        (0x58, "PCAN_USBBUS8"),
    ];

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct TPcanMsg {
        id: u32,
        msgtype: u8,
        len: u8,
        data: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct TPcanTimestamp {
        millis: u32,
        millis_overflow: u16,
        micros: u16,
    }

    type FnCanInitialize = unsafe extern "system" fn(u16, u16, u8, u32, u16) -> u32;
    type FnCanUninitialize = unsafe extern "system" fn(u16) -> u32;
    type FnCanRead = unsafe extern "system" fn(u16, *mut TPcanMsg, *mut TPcanTimestamp) -> u32;
    type FnCanWrite = unsafe extern "system" fn(u16, *mut TPcanMsg) -> u32;
    type FnCanGetValue = unsafe extern "system" fn(u16, u8, *mut c_void, u32) -> u32;
    type FnCanGetStatus = unsafe extern "system" fn(u16) -> u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }

    struct PcanApi {
        initialize: FnCanInitialize,
        uninitialize: FnCanUninitialize,
        read: FnCanRead,
        write: FnCanWrite,
        get_value: FnCanGetValue,
        get_status: FnCanGetStatus,
    }

    // Raw function pointers loaded from process-lifetime DLL are thread-safe to invoke.
    unsafe impl Send for PcanApi {}
    unsafe impl Sync for PcanApi {}

    static PCAN_API: OnceLock<Option<PcanApi>> = OnceLock::new();

    fn load_api() -> Option<&'static PcanApi> {
        PCAN_API
            .get_or_init(|| unsafe {
                let h = LoadLibraryA(b"PCANBasic.dll\0".as_ptr());
                if h.is_null() {
                    return None;
                }
                let sym = |name: &[u8]| -> Option<*mut c_void> {
                    let p = GetProcAddress(h, name.as_ptr());
                    if p.is_null() { None } else { Some(p) }
                };
                Some(PcanApi {
                    initialize: std::mem::transmute(sym(b"CAN_Initialize\0")?),
                    uninitialize: std::mem::transmute(sym(b"CAN_Uninitialize\0")?),
                    read: std::mem::transmute(sym(b"CAN_Read\0")?),
                    write: std::mem::transmute(sym(b"CAN_Write\0")?),
                    get_value: std::mem::transmute(sym(b"CAN_GetValue\0")?),
                    get_status: std::mem::transmute(sym(b"CAN_GetStatus\0")?),
                })
            })
            .as_ref()
    }

    fn kbps_to_pcan_btr(kbps: u32) -> Result<u16, String> {
        match kbps {
            1000 => Ok(0x0014),
            800 => Ok(0x0016),
            500 => Ok(0x001C),
            250 => Ok(0x011C),
            125 => Ok(0x031C),
            100 => Ok(0x432F),
            50 => Ok(0x472F),
            20 => Ok(0x532F),
            10 => Ok(0x672F),
            5 => Ok(0x7F7F),
            other => Err(format!(
                "PCAN-USB 经典模式不支持 {other} kbps（支持: 1000/800/500/250/125/100/50/20/10/5）"
            )),
        }
    }

    pub fn scan_pcan_devices() -> Vec<PcanDeviceInfo> {
        let Some(api) = load_api() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for &(ch_id, ch_name) in &PCAN_USBBUS_CHANNELS {
            let mut cond: u32 = 0;
            let status = unsafe {
                (api.get_value)(
                    ch_id,
                    PCAN_CHANNEL_CONDITION,
                    (&mut cond as *mut u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if status == PCAN_ERROR_OK && (cond & (PCAN_CHANNEL_AVAILABLE | PCAN_CHANNEL_OCCUPIED)) != 0 {
                out.push(PcanDeviceInfo {
                    channel_id: ch_id,
                    port_name: format!("{PCAN_PREFIX}{ch_name}"),
                    label: format!("PEAK PCAN-USB [PCAN-Basic {ch_name} · 1ch CAN]"),
                    model: format!("PEAK PCAN-USB ({ch_name})"),
                    vid: 0x0C72,
                    pid: 0x000C,
                    kind: DeviceKind::Can1Ch,
                    supports_fd: false,
                });
            }
        }
        out
    }

    pub struct PcanChannel {
        channel_id: u16,
    }

    impl Drop for PcanChannel {
        fn drop(&mut self) {
            if let Some(api) = load_api() {
                unsafe {
                    let _ = (api.uninitialize)(self.channel_id);
                }
            }
        }
    }

    impl PcanChannel {
        pub fn open(port_name: &str, arb_kbps: u32) -> Result<Self, String> {
            let api = load_api().ok_or_else(|| {
                "未找到 PCANBasic.dll，请先安装 PEAK-System PCAN-USB Windows 官方驱动".to_string()
            })?;
            let ch_name = port_name.strip_prefix(PCAN_PREFIX).unwrap_or(port_name);
            let ch_id = PCAN_USBBUS_CHANNELS
                .iter()
                .find(|(_, n)| n.eq_ignore_ascii_case(ch_name))
                .map(|(id, _)| *id)
                .ok_or_else(|| format!("未知的 PCAN 通道名: {ch_name}"))?;
            let btr = kbps_to_pcan_btr(arb_kbps)?;
            let status = unsafe { (api.initialize)(ch_id, btr, 0, 0, 0) };
            if status != PCAN_ERROR_OK {
                return Err(format!("PCAN CAN_Initialize({ch_name}) 失败: 0x{status:05X}"));
            }
            Ok(Self { channel_id: ch_id })
        }

        pub fn send_frame(&self, frame: &CanFrame) -> Result<(), String> {
            if frame.is_fd || frame.len > 8 {
                return Err("PCAN-Basic 经典通道仅支持 ≤8 字节经典 CAN 帧".into());
            }
            let api = load_api().ok_or("PCANBasic.dll unavailable")?;
            let mut msgtype = 0u8;
            if frame.is_extended {
                msgtype |= PCAN_MESSAGE_EXTENDED;
            }
            if frame.is_remote {
                msgtype |= PCAN_MESSAGE_RTR;
            }
            let mut data = [0u8; 8];
            let n = (frame.len as usize).min(8);
            data[..n].copy_from_slice(&frame.data[..n]);
            let mut msg = TPcanMsg {
                id: frame.id,
                msgtype,
                len: n as u8,
                data,
            };
            let status = unsafe { (api.write)(self.channel_id, &mut msg) };
            if status != PCAN_ERROR_OK {
                return Err(format!("PCAN CAN_Write 失败: 0x{status:05X}"));
            }
            Ok(())
        }

        pub fn try_read(&self, timestamp_us: u64) -> Result<Option<CanFrame>, String> {
            let api = load_api().ok_or("PCANBasic.dll unavailable")?;
            let mut msg = TPcanMsg::default();
            let mut ts = TPcanTimestamp::default();
            let status = unsafe { (api.read)(self.channel_id, &mut msg, &mut ts) };
            if status == PCAN_ERROR_QRCVEMPTY {
                return Ok(None);
            }
            if status != PCAN_ERROR_OK {
                return Err(format!("PCAN CAN_Read 失败: 0x{status:05X}"));
            }
            if (msg.msgtype & PCAN_MESSAGE_STATUS) != 0 {
                return Ok(None);
            }
            let mut data = [0u8; 64];
            let n = (msg.len as usize).min(8);
            data[..n].copy_from_slice(&msg.data[..n]);
            Ok(Some(CanFrame {
                timestamp_us,
                id: msg.id,
                channel: 0,
                len: n as u8,
                is_extended: (msg.msgtype & PCAN_MESSAGE_EXTENDED) != 0,
                is_remote: (msg.msgtype & PCAN_MESSAGE_RTR) != 0,
                is_fd: false,
                is_brs: false,
                single_shot: false,
                direction: FrameDirection::Rx,
                data,
            }))
        }

        pub fn bus_state(&self) -> BusState {
            let Some(api) = load_api() else {
                return BusState::Normal;
            };
            let st = unsafe { (api.get_status)(self.channel_id) };
            if (st & PCAN_ERROR_BUSOFF) != 0 {
                BusState::BusOff
            } else if (st & PCAN_ERROR_BUSPASSIVE) != 0 {
                BusState::Passive
            } else if (st & PCAN_ERROR_BUSWARNING) != 0 {
                BusState::Warning
            } else {
                BusState::Normal
            }
        }
    }
}

#[cfg(windows)]
pub use win_impl::{PcanChannel, scan_pcan_devices};
