use std::io::{self, Read, Write};
use std::thread;
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, SerialPortType, StopBits};
use can_monitor_core::{
    CanChannelConfig, CanFrame, DeviceInfo, DeviceKind, HardwareFilter, SystemControl,
    ZQWL_USB_VID,
};

use crate::protocol::{
    CFG_FRAME_LEN, ConfigResponse, ProtocolError, StreamDecoder, WireEvent, encode_can_frame,
    encode_read_can_params, encode_read_device_info, encode_read_filter, encode_read_serial,
    encode_stop_channels, encode_system_control, encode_write_can_params, encode_write_filter,
};

/// USB CDC-ACM ignores UART baud clock; 115200 avoids EINVAL across Linux/Windows termios/Win32.
const CDC_NOMINAL_BAUD: u32 = 115_200;

#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub port_name: String,
    pub vid: u16,
    pub pid: u16,
    pub kind: DeviceKind,
    pub usb_serial: Option<String>,
    pub product: Option<String>,
}

#[derive(Debug)]
pub enum DriverError {
    Io(io::Error),
    Serial(serialport::Error),
    Protocol(ProtocolError),
    Timeout(&'static str),
    EndpointStalled(&'static str),
    UnexpectedResponse(ConfigResponse),
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Serial(e) => write!(f, "serial error: {e}"),
            Self::Protocol(e) => write!(f, "protocol error: {e}"),
            Self::Timeout(op) => write!(f, "设备响应超时 ({op})"),
            Self::EndpointStalled(op) => write!(
                f,
                "设备 USB 发送端点无响应 ({op})，请重新插拔分析仪 USB 线后重试（也可检查是否已安装 docs/udev/99-can-monitor.rules 防止 ModemManager 占用）"
            ),
            Self::UnexpectedResponse(r) => write!(f, "unexpected config response: {r:?}"),
        }
    }
}

impl std::error::Error for DriverError {}

impl From<io::Error> for DriverError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serialport::Error> for DriverError {
    fn from(e: serialport::Error) -> Self {
        Self::Serial(e)
    }
}

impl From<ProtocolError> for DriverError {
    fn from(e: ProtocolError) -> Self {
        Self::Protocol(e)
    }
}

pub fn scan_zqwl_devices() -> Result<Vec<DiscoveredDevice>, DriverError> {
    let ports = serialport::available_ports()?;
    let mut found = Vec::new();
    for p in ports {
        if let SerialPortType::UsbPort(usb) = p.port_type {
            if usb.vid == ZQWL_USB_VID
                && let Some(kind) = DeviceKind::from_vid_pid(usb.vid, usb.pid)
            {
                found.push(DiscoveredDevice {
                    port_name: p.port_name,
                    vid: usb.vid,
                    pid: usb.pid,
                    kind,
                    usb_serial: usb.serial_number,
                    product: usb.product,
                });
            }
        }
    }
    Ok(found)
}

pub struct ZqwlPort {
    port: Box<dyn SerialPort>,
    decoder: StreamDecoder,
    started_at: Instant,
    rx_scratch: Vec<u8>,
}

impl Drop for ZqwlPort {
    fn drop(&mut self) {
        // Discard any un-drained TX bytes before closing so Linux cdc_acm never blocks 30s in close().
        let _ = self.port.clear(ClearBuffer::Output);
    }
}

impl ZqwlPort {
    pub fn open(port_name: &str) -> Result<Self, DriverError> {
        let builder = serialport::new(port_name, CDC_NOMINAL_BAUD)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(Duration::from_millis(5));

        #[cfg(windows)]
        let mut port: Box<dyn SerialPort> = {
            use std::os::windows::io::AsRawHandle;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetupComm(h_file: *mut std::ffi::c_void, dw_in_queue: u32, dw_out_queue: u32) -> i32;
            }
            let native = builder.open_native()?;
            // Enlarge Windows usbser.sys RX/TX driver queues to 64 KB for 5 Mbps CAN-FD bursts.
            unsafe {
                let _ = SetupComm(native.as_raw_handle(), 65_536, 65_536);
            }
            Box::new(native)
        };

        #[cfg(not(windows))]
        let mut port: Box<dyn SerialPort> = builder.open()?;

        // Assert DTR/RTS so CDC-ACM firmware knows the host terminal is open.
        let _ = port.write_data_terminal_ready(true);
        let _ = port.write_request_to_send(true);
        thread::sleep(Duration::from_millis(20));
        let _ = port.clear(ClearBuffer::All);

        Ok(Self {
            port,
            decoder: StreamDecoder::with_capacity(64 * 1024),
            started_at: Instant::now(),
            rx_scratch: vec![0u8; 16 * 1024],
        })
    }

    pub fn now_us(&self) -> u64 {
        self.started_at.elapsed().as_micros() as u64
    }

    pub fn dropped_bytes(&self) -> u64 {
        self.decoder.dropped_bytes
    }

    pub fn bytes_to_write(&self) -> u32 {
        self.port.bytes_to_write().unwrap_or(0)
    }

    pub fn clear_output(&self) {
        let _ = self.port.clear(ClearBuffer::Output);
    }

    /// Clones the underlying OS serial handle so a dedicated thread can read while another writes.
    pub fn try_clone(&self) -> Result<Self, DriverError> {
        let cloned = self.port.try_clone()?;
        Ok(Self {
            port: cloned,
            decoder: StreamDecoder::with_capacity(64 * 1024),
            started_at: self.started_at,
            rx_scratch: vec![0u8; 16 * 1024],
        })
    }

    pub fn write_raw(&mut self, bytes: &[u8]) -> Result<(), DriverError> {
        self.port.write_all(bytes)?;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), DriverError> {
        // On Linux cdc_acm, write_all() submits the USB Bulk OUT URB immediately;
        // calling tcdrain() via flush() can hang indefinitely if EP1 OUT stalls.
        #[cfg(not(target_os = "linux"))]
        {
            self.port.flush()?;
        }
        Ok(())
    }

    pub fn send_frame(&mut self, frame: &CanFrame) -> Result<(), DriverError> {
        let mut wire = [0u8; 72];
        let n = encode_can_frame(frame, &mut wire)?;
        self.port.write_all(&wire[..n])?;
        Ok(())
    }

    /// Performs one read syscall (up to port timeout) and decodes all buffered events.
    pub fn poll_events(&mut self, out: &mut Vec<WireEvent>) -> Result<usize, DriverError> {
        let before = out.len();
        match self.port.read(&mut self.rx_scratch) {
            Ok(n) if n > 0 => {
                let ts = self.now_us();
                self.decoder.push(&self.rx_scratch[..n]);
                while let Some(ev) = self.decoder.next_event(ts) {
                    out.push(ev);
                }
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock => {
            }
            Err(e) => return Err(DriverError::Io(e)),
        }
        Ok(out.len() - before)
    }

    fn send_cfg_and_wait<F>(
        &mut self,
        cmd_bytes: &[u8],
        op: &'static str,
        timeout: Duration,
        mut matches: F,
    ) -> Result<ConfigResponse, DriverError>
    where
        F: FnMut(&ConfigResponse) -> bool,
    {
        self.port.write_all(cmd_bytes)?;
        self.flush()?;
        let deadline = Instant::now() + timeout;
        let mut events = Vec::with_capacity(8);
        while Instant::now() < deadline {
            events.clear();
            self.poll_events(&mut events)?;
            for ev in events.drain(..) {
                if let WireEvent::Config(resp) = ev
                    && matches(&resp)
                {
                    return Ok(resp);
                }
            }
        }
        let stuck = self.bytes_to_write();
        self.clear_output();
        if stuck > 0 {
            Err(DriverError::EndpointStalled(op))
        } else {
            Err(DriverError::Timeout(op))
        }
    }

    pub fn read_device_info(&mut self) -> Result<DeviceInfo, DriverError> {
        let cmd = encode_read_device_info();
        match self.send_cfg_and_wait(&cmd, "read_device_info", Duration::from_millis(400), |r| {
            matches!(r, ConfigResponse::DeviceInfo(_))
        })? {
            ConfigResponse::DeviceInfo(info) => Ok(info),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    pub fn read_serial(&mut self) -> Result<[u8; 8], DriverError> {
        let cmd = encode_read_serial();
        match self.send_cfg_and_wait(&cmd, "read_serial", Duration::from_millis(400), |r| {
            matches!(r, ConfigResponse::SerialNumber(_))
        })? {
            ConfigResponse::SerialNumber(sn) => Ok(sn),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    pub fn read_can_params(
        &mut self,
        channel: u8,
    ) -> Result<(CanChannelConfig, [u8; CFG_FRAME_LEN]), DriverError> {
        let cmd = encode_read_can_params(channel)?;
        match self.send_cfg_and_wait(&cmd, "read_can_params", Duration::from_millis(400), |r| {
            matches!(r, ConfigResponse::CanParams { config, .. } if config.channel == channel)
        })? {
            ConfigResponse::CanParams { config, raw, .. } => Ok((config, raw)),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    pub fn write_can_params(
        &mut self,
        cfg: &CanChannelConfig,
    ) -> Result<(CanChannelConfig, [u8; CFG_FRAME_LEN]), DriverError> {
        let cmd = encode_write_can_params(cfg)?;
        match self.send_cfg_and_wait(&cmd, "write_can_params", Duration::from_millis(400), |r| {
            matches!(r, ConfigResponse::CanParams { is_write_ack: true, .. })
        })? {
            ConfigResponse::CanParams { config, raw, .. } => Ok((config, raw)),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    pub fn read_filter(
        &mut self,
        channel: u8,
        group: u8,
    ) -> Result<(HardwareFilter, [u8; CFG_FRAME_LEN]), DriverError> {
        let cmd = encode_read_filter(channel, group)?;
        match self.send_cfg_and_wait(&cmd, "read_filter", Duration::from_millis(400), |r| {
            matches!(r, ConfigResponse::CanFilter { filter, .. } if filter.channel == channel && filter.group == group)
        })? {
            ConfigResponse::CanFilter { filter, raw, .. } => Ok((filter, raw)),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    pub fn write_filter(
        &mut self,
        filter: &HardwareFilter,
    ) -> Result<(HardwareFilter, [u8; CFG_FRAME_LEN]), DriverError> {
        let cmd = encode_write_filter(filter)?;
        match self.send_cfg_and_wait(&cmd, "write_filter", Duration::from_millis(400), |r| {
            matches!(r, ConfigResponse::CanFilter { is_write_ack: true, .. })
        })? {
            ConfigResponse::CanFilter { filter, raw, .. } => Ok((filter, raw)),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    pub fn set_system_control(&mut self, ctrl: &SystemControl) -> Result<SystemControl, DriverError> {
        let cmd = encode_system_control(ctrl);
        match self.send_cfg_and_wait(
            &cmd,
            "set_system_control",
            Duration::from_millis(400),
            |r| matches!(r, ConfigResponse::SystemControlAck { .. }),
        )? {
            ConfigResponse::SystemControlAck { control, .. } => Ok(control),
            other => Err(DriverError::UnexpectedResponse(other)),
        }
    }

    /// Stops selected channels and returns device to config mode without writing Flash.
    pub fn stop_channels(&mut self, channels: [bool; 4], reset: bool) -> Result<(), DriverError> {
        let cmd = encode_stop_channels(channels, reset);
        self.send_cfg_and_wait(
            &cmd,
            "stop_channels",
            Duration::from_millis(350),
            |r| matches!(r, ConfigResponse::StopChannelsAck { .. }),
        )?;
        Ok(())
    }

    /// Stops CAN0..CAN3 so subsequent 0x40..0x44 config commands are accepted by V2.3 firmware.
    pub fn stop_all_channels(&mut self) -> Result<(), DriverError> {
        self.stop_channels([true, true, true, true], false)
    }
}
