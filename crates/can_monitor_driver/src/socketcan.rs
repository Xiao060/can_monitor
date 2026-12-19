//! Native Linux SocketCAN (`PF_CAN` / `SOCK_RAW` / `CAN_RAW`) backend.
//!
//! Automatically discovers any Linux CAN / CAN-FD netdev (`ARPHRD_CAN = 280`), including
//! PEAK PCAN-USB (`0c72:000c`, `peak_usb`), PCAN-USB FD (`0c72:0012`), Kvaser, Candlelight
//! (`gs_usb`), MCP251x, SLCAN, and virtual `vcan*` interfaces.

#[cfg(target_os = "linux")]
use std::ffi::CString;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::mem;
#[cfg(target_os = "linux")]
use std::os::fd::RawFd;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;

use can_monitor_core::{BusState, CanFrame, DeviceKind, FrameDirection, HardwareFilter};

pub const SOCKETCAN_PREFIX: &str = "socketcan://";

/// Known PEAK-System USB Vendor ID (`0x0C72`).
pub const PEAK_USB_VID: u16 = 0x0C72;

// Linux <linux/can.h> & <linux/can/raw.h> frozen kernel ABI constants.
pub const CAN_EFF_FLAG: u32 = 0x8000_0000;
pub const CAN_RTR_FLAG: u32 = 0x4000_0000;
pub const CAN_ERR_FLAG: u32 = 0x2000_0000;
pub const CAN_SFF_MASK: u32 = 0x0000_07FF;
pub const CAN_EFF_MASK: u32 = 0x1FFF_FFFF;
pub const CAN_ERR_MASK: u32 = 0x1FFF_FFFF;

pub const CAN_ERR_CRTL: u32 = 0x0000_0004;
pub const CAN_ERR_BUSOFF: u32 = 0x0000_0040;
pub const CAN_ERR_CRTL_RX_WARNING: u8 = 0x04;
pub const CAN_ERR_CRTL_TX_WARNING: u8 = 0x08;
pub const CAN_ERR_CRTL_RX_PASSIVE: u8 = 0x10;
pub const CAN_ERR_CRTL_TX_PASSIVE: u8 = 0x20;
pub const CAN_ERR_CRTL_ACTIVE: u8 = 0x40;

pub const CANFD_BRS: u8 = 0x01;
pub const CANFD_ESI: u8 = 0x02;

pub const CAN_MTU: usize = 16;
pub const CANFD_MTU: usize = 72;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxCanFrame {
    pub can_id: u32,
    pub can_dlc: u8,
    pub pad: u8,
    pub res0: u8,
    pub res1: u8,
    pub data: [u8; 8],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct LinuxCanFdFrame {
    pub can_id: u32,
    pub len: u8,
    pub flags: u8,
    pub res0: u8,
    pub res1: u8,
    pub data: [u8; 64],
}

impl Default for LinuxCanFdFrame {
    fn default() -> Self {
        Self {
            can_id: 0,
            len: 0,
            flags: 0,
            res0: 0,
            res1: 0,
            data: [0u8; 64],
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinuxCanFilter {
    pub can_id: u32,
    pub can_mask: u32,
}

#[derive(Debug, Clone)]
pub struct SocketCanDeviceInfo {
    pub iface: String,
    pub port_name: String,
    pub label: String,
    pub model: String,
    pub driver: String,
    pub vid: u16,
    pub pid: u16,
    pub kind: DeviceKind,
    pub supports_fd: bool,
    pub serial: Option<String>,
    pub is_up: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketCanEvent {
    Frame(CanFrame),
    BusError {
        bus_state: BusState,
        tec: Option<u8>,
        rec: Option<u8>,
    },
}

pub fn encode_classic_frame(frame: &CanFrame) -> Result<LinuxCanFrame, String> {
    if frame.is_fd || frame.len > 8 {
        return Err(format!(
            "当前 CAN 接口仅支持经典 CAN (≤8 字节)，无法发送 {}B CAN-FD 帧",
            frame.len
        ));
    }
    let mut can_id = if frame.is_extended {
        (frame.id & CAN_EFF_MASK) | CAN_EFF_FLAG
    } else {
        frame.id & CAN_SFF_MASK
    };
    if frame.is_remote {
        can_id |= CAN_RTR_FLAG;
    }
    let mut data = [0u8; 8];
    let n = (frame.len as usize).min(8);
    data[..n].copy_from_slice(&frame.data[..n]);
    Ok(LinuxCanFrame {
        can_id,
        can_dlc: n as u8,
        pad: 0,
        res0: 0,
        res1: 0,
        data,
    })
}

pub fn encode_fd_frame(frame: &CanFrame) -> LinuxCanFdFrame {
    let mut can_id = if frame.is_extended {
        (frame.id & CAN_EFF_MASK) | CAN_EFF_FLAG
    } else {
        frame.id & CAN_SFF_MASK
    };
    if frame.is_remote && !frame.is_fd {
        can_id |= CAN_RTR_FLAG;
    }
    let mut flags = 0u8;
    if frame.is_fd && frame.is_brs {
        flags |= CANFD_BRS;
    }
    let mut data = [0u8; 64];
    let n = (frame.len as usize).min(64);
    data[..n].copy_from_slice(&frame.data[..n]);
    LinuxCanFdFrame {
        can_id,
        len: n as u8,
        flags,
        res0: 0,
        res1: 0,
        data,
    }
}

pub fn decode_raw_socketcan_bytes(buf: &[u8], channel: u8, timestamp_us: u64) -> Option<SocketCanEvent> {
    if buf.len() != CAN_MTU && buf.len() != CANFD_MTU {
        return None;
    }
    let can_id = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let raw_len = buf[4];
    let flags = buf[5];

    if (can_id & CAN_ERR_FLAG) != 0 {
        let err_class = can_id & CAN_ERR_MASK;
        let d = &buf[8..16];
        let bus_state = if (err_class & CAN_ERR_BUSOFF) != 0 {
            BusState::BusOff
        } else if (err_class & CAN_ERR_CRTL) != 0 {
            let crtl = d[1];
            if (crtl & (CAN_ERR_CRTL_RX_PASSIVE | CAN_ERR_CRTL_TX_PASSIVE)) != 0 {
                BusState::Passive
            } else if (crtl & (CAN_ERR_CRTL_RX_WARNING | CAN_ERR_CRTL_TX_WARNING)) != 0 {
                BusState::Warning
            } else if (crtl & CAN_ERR_CRTL_ACTIVE) != 0 {
                BusState::Normal
            } else {
                BusState::Warning
            }
        } else {
            BusState::Normal
        };
        let tec = if d[6] > 0 || (err_class & CAN_ERR_CRTL) != 0 {
            Some(d[6])
        } else {
            None
        };
        let rec = if d[7] > 0 || (err_class & CAN_ERR_CRTL) != 0 {
            Some(d[7])
        } else {
            None
        };
        return Some(SocketCanEvent::BusError { bus_state, tec, rec });
    }

    let is_fd = buf.len() == CANFD_MTU;
    let is_extended = (can_id & CAN_EFF_FLAG) != 0;
    let is_remote = !is_fd && (can_id & CAN_RTR_FLAG) != 0;
    let is_brs = is_fd && (flags & CANFD_BRS) != 0;
    let id = if is_extended {
        can_id & CAN_EFF_MASK
    } else {
        can_id & CAN_SFF_MASK
    };
    let len = if is_fd {
        raw_len.min(64)
    } else {
        raw_len.min(8)
    };
    let mut data = [0u8; 64];
    let n = len as usize;
    data[..n].copy_from_slice(&buf[8..8 + n]);

    Some(SocketCanEvent::Frame(CanFrame {
        timestamp_us,
        id,
        channel,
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

pub fn build_kernel_filters(filters: &[HardwareFilter]) -> Vec<LinuxCanFilter> {
    filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| {
            if f.is_extended {
                LinuxCanFilter {
                    can_id: (f.acceptance_id & CAN_EFF_MASK) | CAN_EFF_FLAG,
                    can_mask: (f.mask & CAN_EFF_MASK) | CAN_EFF_FLAG | CAN_RTR_FLAG,
                }
            } else {
                LinuxCanFilter {
                    can_id: f.acceptance_id & CAN_SFF_MASK,
                    can_mask: (f.mask & CAN_SFF_MASK) | CAN_EFF_FLAG | CAN_RTR_FLAG,
                }
            }
        })
        .collect()
}

pub fn describe_peak_pid(pid: u16) -> Option<(&'static str, bool)> {
    match pid {
        0x000C => Some(("PEAK PCAN-USB", false)),
        0x000D => Some(("PEAK PCAN-USB Pro", false)),
        0x0011 => Some(("PEAK PCAN-USB Pro FD", true)),
        0x0012 => Some(("PEAK PCAN-USB FD", true)),
        0x0013 => Some(("PEAK PCAN-Chip USB FD", true)),
        0x0014 => Some(("PEAK PCAN-USB X6", true)),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn read_hex_u16(path: &Path) -> Option<u16> {
    let s = read_trimmed(path)?;
    u16::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

#[cfg(target_os = "linux")]
fn find_usb_parent(start: &Path) -> Option<PathBuf> {
    let mut cur = fs::canonicalize(start).ok()?;
    for _ in 0..5 {
        if cur.join("idVendor").exists() && cur.join("idProduct").exists() {
            return Some(cur);
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub fn scan_socketcan_devices() -> Vec<SocketCanDeviceInfo> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/net") else {
        return out;
    };

    let mut ifaces: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    ifaces.sort();

    for iface in ifaces {
        let base = PathBuf::from("/sys/class/net").join(&iface);
        // ARPHRD_CAN == 280 in Linux <uapi/linux/if_arp.h>
        let is_can = read_trimmed(&base.join("type")).as_deref() == Some("280");
        if !is_can {
            continue;
        }

        let mtu: usize = read_trimmed(&base.join("mtu"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(CAN_MTU);
        let flags_hex = read_trimmed(&base.join("flags")).unwrap_or_default();
        let flags_val = u32::from_str_radix(
            flags_hex.trim_start_matches("0x").trim_start_matches("0X"),
            16,
        )
        .unwrap_or(0);
        let is_up = (flags_val & 0x1) != 0; // IFF_UP

        let dev_path = base.join("device");
        let driver = fs::read_link(dev_path.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| {
                if iface.starts_with("vcan") {
                    "vcan".to_string()
                } else {
                    "socketcan".to_string()
                }
            });
        let is_virtual = driver == "vcan" || iface.starts_with("vcan");

        let (vid, pid, product, serial) = if let Some(usb_dir) = find_usb_parent(&dev_path) {
            (
                read_hex_u16(&usb_dir.join("idVendor")).unwrap_or(0),
                read_hex_u16(&usb_dir.join("idProduct")).unwrap_or(0),
                read_trimmed(&usb_dir.join("product")),
                read_trimmed(&usb_dir.join("serial")),
            )
        } else {
            (0, 0, None, None)
        };

        let peak_desc = if vid == PEAK_USB_VID {
            describe_peak_pid(pid)
        } else {
            None
        };

        // MTU == 72 means CAN-FD capable, OR known PEAK FD PIDs (which expose MTU 16 when down until fd on).
        let supports_fd = mtu >= CANFD_MTU || peak_desc.is_some_and(|(_, fd)| fd);
        let kind = if supports_fd {
            DeviceKind::CanFd1Ch
        } else {
            DeviceKind::Can1Ch
        };

        let model = if let Some((peak_name, _)) = peak_desc {
            if let Some(ref prod) = product
                && !prod.eq_ignore_ascii_case(peak_name)
            {
                format!("{peak_name} / {prod}")
            } else {
                peak_name.to_string()
            }
        } else if let Some(ref prod) = product {
            prod.clone()
        } else {
            format!("SocketCAN ({driver})")
        };

        let mode_tag = if supports_fd { "CAN-FD" } else { "CAN" };
        let label = format!("{model} [SocketCAN {iface} · 1ch {mode_tag}]");

        out.push(SocketCanDeviceInfo {
            port_name: format!("{SOCKETCAN_PREFIX}{iface}"),
            iface,
            label,
            model,
            driver,
            vid,
            pid,
            kind,
            supports_fd,
            serial,
            is_up,
            is_virtual,
        });
    }
    out
}

#[cfg(not(target_os = "linux"))]
pub fn scan_socketcan_devices() -> Vec<SocketCanDeviceInfo> {
    Vec::new()
}

#[cfg(target_os = "linux")]
pub fn inspect_socketcan_device(iface: &str) -> Option<SocketCanDeviceInfo> {
    scan_socketcan_devices()
        .into_iter()
        .find(|d| d.iface == iface)
}

#[cfg(target_os = "linux")]
fn validate_iface_name(iface: &str) -> Result<(), String> {
    if iface.is_empty()
        || iface.len() > 15
        || !iface
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("非法的 SocketCAN 接口名: '{iface}'"));
    }
    Ok(())
}

/// Reads current bitrate (bps) and UP flag via `ip -details link show <iface>` (no root required).
#[cfg(target_os = "linux")]
pub fn query_iface_bitrate_and_up(iface: &str) -> (bool, Option<u32>, Option<u32>) {
    let base = PathBuf::from("/sys/class/net").join(iface);
    let flags_hex = read_trimmed(&base.join("flags")).unwrap_or_default();
    let flags_val = u32::from_str_radix(
        flags_hex.trim_start_matches("0x").trim_start_matches("0X"),
        16,
    )
    .unwrap_or(0);
    let is_up = (flags_val & 0x1) != 0;

    let Ok(out) = Command::new("ip")
        .args(["-details", "link", "show", iface])
        .output()
    else {
        return (is_up, None, None);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut arb_bps = None;
    let mut data_bps = None;
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for w in tokens.windows(2) {
        if w[0] == "bitrate" && arb_bps.is_none() {
            arb_bps = w[1].parse::<u32>().ok();
        } else if w[0] == "dbitrate" && data_bps.is_none() {
            data_bps = w[1].parse::<u32>().ok();
        }
    }
    (is_up, arb_bps, data_bps)
}

/// Ensures the Linux SocketCAN interface is configured with the requested bitrate and brought UP.
///
/// Strategy:
/// 1. If already UP with matching bitrate (or virtual `vcan*` already UP), succeed with zero privileges.
/// 2. Try `ip link set ...` directly (succeeds if root or `CAP_NET_ADMIN`).
/// 3. If denied in a desktop session and `pkexec` is available, prompt once via Polkit (`pkexec`).
/// 4. Otherwise return an actionable error showing the exact `sudo ip link` command.
#[cfg(target_os = "linux")]
pub fn bring_up_socketcan_interface(
    iface: &str,
    arb_bps: u32,
    data_bps: Option<u32>,
    is_virtual: bool,
) -> Result<(), String> {
    validate_iface_name(iface)?;
    let (is_up, cur_arb, cur_data) = query_iface_bitrate_and_up(iface);

    if is_virtual && is_up {
        return Ok(());
    }
    if is_up && cur_arb == Some(arb_bps) && (data_bps.is_none() || cur_data == data_bps) {
        return Ok(());
    }

    let type_cmd = if is_virtual {
        format!("ip link set {iface} up")
    } else if let Some(dbps) = data_bps {
        format!(
            "ip link set {iface} down; ip link set {iface} type can bitrate {arb_bps} dbitrate {dbps} fd on && ip link set {iface} up"
        )
    } else {
        format!(
            "ip link set {iface} down; ip link set {iface} type can bitrate {arb_bps} && ip link set {iface} up"
        )
    };

    // 1) Try direct execution (root / CAP_NET_ADMIN)
    let direct = Command::new("sh").args(["-c", &type_cmd]).output();
    if let Ok(ref res) = direct
        && res.status.success()
    {
        return Ok(());
    }

    // 2) Try desktop Polkit elevation (`pkexec`) when graphical session is active
    let has_gui = std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    if has_gui && Path::new("/usr/bin/pkexec").exists() {
        let elev = Command::new("/usr/bin/pkexec")
            .args(["/bin/sh", "-c", &type_cmd])
            .output();
        if let Ok(ref res) = elev {
            if res.status.success() {
                return Ok(());
            }
            let stderr = String::from_utf8_lossy(&res.stderr).trim().to_string();
            if !stderr.is_empty() && !stderr.contains("dismissed") && !stderr.contains("Not authorized") {
                return Err(format!("配置 SocketCAN 接口 {iface} 失败: {stderr}"));
            }
        }
    }

    // 3) Fallback error with exact copyable command
    let sudo_hint = if let Some(dbps) = data_bps {
        format!(
            "sudo ip link set {iface} down && sudo ip link set {iface} type can bitrate {arb_bps} dbitrate {dbps} fd on && sudo ip link set {iface} up"
        )
    } else {
        format!(
            "sudo ip link set {iface} down && sudo ip link set {iface} type can bitrate {arb_bps} && sudo ip link set {iface} up"
        )
    };
    let direct_err = direct
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Operation not permitted".into());
    Err(format!(
        "无法设置 SocketCAN 接口 {iface} ({direct_err})。请在终端先执行一次（之后可直接免密连接）:\n{sudo_hint}"
    ))
}

#[cfg(target_os = "linux")]
const SOL_CAN_RAW: libc::c_int = 101;
#[cfg(target_os = "linux")]
const CAN_RAW_FILTER: libc::c_int = 1;
#[cfg(target_os = "linux")]
const CAN_RAW_ERR_FILTER: libc::c_int = 2;
#[cfg(target_os = "linux")]
const CAN_RAW_FD_FRAMES: libc::c_int = 5;

#[cfg(target_os = "linux")]
#[repr(C)]
struct SockAddrCan {
    can_family: libc::sa_family_t,
    can_ifindex: libc::c_int,
    rx_id: u32,
    tx_id: u32,
}

#[cfg(target_os = "linux")]
pub struct SocketCanSocket {
    fd: RawFd,
    pub iface: String,
    pub supports_fd: bool,
}

#[cfg(target_os = "linux")]
impl Drop for SocketCanSocket {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}

#[cfg(target_os = "linux")]
impl SocketCanSocket {
    pub fn open(iface: &str, supports_fd: bool, filters: &[HardwareFilter]) -> Result<Self, String> {
        validate_iface_name(iface)?;
        let c_iface = CString::new(iface).map_err(|_| format!("invalid iface '{iface}'"))?;
        let ifindex = unsafe { libc::if_nametoindex(c_iface.as_ptr()) };
        if ifindex == 0 {
            return Err(format!(
                "SocketCAN 接口 '{iface}' 不存在（请确认分析仪已连接且内核驱动已加载）"
            ));
        }

        let fd = unsafe { libc::socket(libc::PF_CAN, libc::SOCK_RAW, libc::CAN_RAW) };
        if fd < 0 {
            return Err(format!(
                "创建 SocketCAN 套接字失败: {}（请确认内核已启用 can_raw 模块）",
                io::Error::last_os_error()
            ));
        }

        let sock = Self {
            fd,
            iface: iface.to_string(),
            supports_fd,
        };

        // Enable CAN-FD frames when interface supports it (ignore EINVAL on classic-CAN adapters).
        if supports_fd {
            let enable_fd: libc::c_int = 1;
            unsafe {
                libc::setsockopt(
                    sock.fd,
                    SOL_CAN_RAW,
                    CAN_RAW_FD_FRAMES,
                    (&enable_fd as *const libc::c_int).cast(),
                    mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }

        // Subscribe to kernel CAN error frames for real-time BusState / TEC / REC monitoring.
        let err_mask: u32 = CAN_ERR_MASK;
        unsafe {
            libc::setsockopt(
                sock.fd,
                SOL_CAN_RAW,
                CAN_RAW_ERR_FILTER,
                (&err_mask as *const u32).cast(),
                mem::size_of::<u32>() as libc::socklen_t,
            );
        }

        // Apply kernel-level acceptance filters if configured.
        let kfilters = build_kernel_filters(filters);
        if !kfilters.is_empty() {
            let rc = unsafe {
                libc::setsockopt(
                    sock.fd,
                    SOL_CAN_RAW,
                    CAN_RAW_FILTER,
                    kfilters.as_ptr().cast(),
                    (kfilters.len() * mem::size_of::<LinuxCanFilter>()) as libc::socklen_t,
                )
            };
            if rc < 0 {
                return Err(format!(
                    "设置 SocketCAN 滤波器失败: {}",
                    io::Error::last_os_error()
                ));
            }
        }

        let addr = SockAddrCan {
            can_family: libc::AF_CAN as libc::sa_family_t,
            can_ifindex: ifindex as libc::c_int,
            rx_id: 0,
            tx_id: 0,
        };
        let rc = unsafe {
            libc::bind(
                sock.fd,
                (&addr as *const SockAddrCan).cast(),
                mem::size_of::<SockAddrCan>() as libc::socklen_t,
            )
        };
        if rc < 0 {
            return Err(format!(
                "绑定 SocketCAN 接口 '{iface}' 失败: {}",
                io::Error::last_os_error()
            ));
        }

        Ok(sock)
    }

    pub fn send_frame(&self, frame: &CanFrame) -> Result<(), String> {
        if frame.is_fd || frame.len > 8 {
            if !self.supports_fd {
                return Err(format!(
                    "接口 {} ({}) 仅支持经典 CAN (≤8 字节)，无法发送 CAN-FD 帧",
                    self.iface,
                    if self.supports_fd { "FD" } else { "Classic" }
                ));
            }
            let raw = encode_fd_frame(frame);
            let n = unsafe {
                libc::write(
                    self.fd,
                    (&raw as *const LinuxCanFdFrame).cast(),
                    CANFD_MTU,
                )
            };
            if n != CANFD_MTU as isize {
                return Err(format!(
                    "SocketCAN 发送 CAN-FD 帧失败 ({}): {}",
                    self.iface,
                    io::Error::last_os_error()
                ));
            }
        } else {
            let raw = encode_classic_frame(frame)?;
            let n = unsafe {
                libc::write(
                    self.fd,
                    (&raw as *const LinuxCanFrame).cast(),
                    CAN_MTU,
                )
            };
            if n != CAN_MTU as isize {
                return Err(format!(
                    "SocketCAN 发送 CAN 帧失败 ({}): {}",
                    self.iface,
                    io::Error::last_os_error()
                ));
            }
        }
        Ok(())
    }

    /// Waits up to `timeout_ms` for an incoming frame or bus error frame.
    pub fn poll_read(
        &self,
        timeout_ms: i32,
        channel: u8,
        timestamp_us: u64,
    ) -> Result<Option<SocketCanEvent>, String> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(format!("SocketCAN poll 失败: {err}"));
        }
        if ready == 0 {
            return Ok(None);
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
            && (pfd.revents & libc::POLLIN) == 0
        {
            return Err(format!("SocketCAN 接口 {} 已断开或异常关闭", self.iface));
        }

        let mut buf = [0u8; CANFD_MTU];
        let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted || err.kind() == io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(format!("SocketCAN 接收失败 ({}): {err}", self.iface));
        }
        Ok(decode_raw_socketcan_bytes(&buf[..n as usize], channel, timestamp_us))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socketcan_classic_fd_error_and_filter_roundtrip() {
        // 1. Classic CAN standard + extended + RTR encode/decode
        let mut f = CanFrame::new(0, 0x123, &[0x11, 0x22, 0x33, 0x44]).unwrap();
        f.is_extended = false;
        let raw = encode_classic_frame(&f).unwrap();
        let bytes: [u8; CAN_MTU] = unsafe { std::mem::transmute(raw) };
        match decode_raw_socketcan_bytes(&bytes, 0, 12345).unwrap() {
            SocketCanEvent::Frame(dec) => {
                assert_eq!(dec.id, 0x123);
                assert!(!dec.is_extended && !dec.is_fd);
                assert_eq!(dec.payload(), &[0x11, 0x22, 0x33, 0x44]);
                assert_eq!(dec.timestamp_us, 12345);
            }
            other => panic!("expected frame, got {other:?}"),
        }

        // 2. CAN-FD 64B extended + BRS encode/decode
        let mut fd_payload = [0u8; 64];
        for (i, b) in fd_payload.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut f_fd = CanFrame::new(0, 0x18FE_F100, &fd_payload).unwrap();
        f_fd.is_extended = true;
        f_fd.is_fd = true;
        f_fd.is_brs = true;
        assert!(encode_classic_frame(&f_fd).is_err());
        let raw_fd = encode_fd_frame(&f_fd);
        let fd_bytes: [u8; CANFD_MTU] = unsafe { std::mem::transmute(raw_fd) };
        match decode_raw_socketcan_bytes(&fd_bytes, 0, 999).unwrap() {
            SocketCanEvent::Frame(dec) => {
                assert_eq!(dec.id, 0x18FE_F100);
                assert!(dec.is_extended && dec.is_fd && dec.is_brs);
                assert_eq!(dec.payload(), &fd_payload);
            }
            other => panic!("expected fd frame, got {other:?}"),
        }

        // 3. Error frame (Passive + TEC=128, REC=32)
        let mut err_frame = LinuxCanFrame::default();
        err_frame.can_id = CAN_ERR_FLAG | CAN_ERR_CRTL;
        err_frame.can_dlc = 8;
        err_frame.data[1] = CAN_ERR_CRTL_TX_PASSIVE;
        err_frame.data[6] = 128;
        err_frame.data[7] = 32;
        let err_bytes: [u8; CAN_MTU] = unsafe { std::mem::transmute(err_frame) };
        assert_eq!(
            decode_raw_socketcan_bytes(&err_bytes, 0, 0),
            Some(SocketCanEvent::BusError {
                bus_state: BusState::Passive,
                tec: Some(128),
                rec: Some(32),
            })
        );

        // 4. Hardware filter conversion
        let kflt = build_kernel_filters(&[
            HardwareFilter {
                channel: 0,
                group: 0,
                enabled: true,
                is_extended: false,
                acceptance_id: 0x123,
                mask: 0x7FF,
            },
            HardwareFilter {
                channel: 0,
                group: 1,
                enabled: false,
                is_extended: false,
                acceptance_id: 0x456,
                mask: 0x7FF,
            },
            HardwareFilter {
                channel: 0,
                group: 2,
                enabled: true,
                is_extended: true,
                acceptance_id: 0x18FE_F100,
                mask: 0x1FFF_FF00,
            },
        ]);
        assert_eq!(kflt.len(), 2);
        assert_eq!(kflt[0].can_id, 0x123);
        assert_eq!(kflt[1].can_id, 0x18FE_F100 | CAN_EFF_FLAG);
    }
}
