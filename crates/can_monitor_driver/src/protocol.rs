use std::fmt;
use can_monitor_core::{
    ArbBaud, BusState, CanChannelConfig, CanFrame, ChannelHeartbeat, CustomTiming, DataBaud,
    DeviceInfo, FrameDirection, HardwareFilter, Heartbeat, MAX_HW_FILTERS_PER_CHANNEL,
    SystemControl, is_valid_can_len, is_valid_wire_dlc_len,
};

pub const CFG_HEADER: [u8; 2] = [0x49, 0x3B];
pub const CFG_TAIL: [u8; 2] = [0x45, 0x2E];
pub const CFG_FRAME_LEN: usize = 22;
pub const STOP_FRAME_LEN: usize = 19;

pub const RW_READ: u8 = 0x52;
pub const RW_WRITE: u8 = 0x57;

/// Undocumented in V1.05 PDF, verified from official zlgcan.dll & live V2.3 firmware:
/// stops active CAN channels and returns device to config mode without writing Flash.
pub const CMD_STOP_CHANNELS: u8 = 0x32;
pub const CMD_DEVICE_INFO: u8 = 0x40;
pub const CMD_SERIAL_NUM: u8 = 0x41;
pub const CMD_CAN_PARAMS: u8 = 0x42;
pub const CMD_CAN_FILTER: u8 = 0x43;
pub const CMD_SYSTEM_CTRL: u8 = 0x44;

pub const DATA_HEADER: u8 = 0x5A;
pub const DATA_TAIL: u8 = 0xA5;
pub const HB_2CH_CODE: u8 = 0xFF;
pub const HB_4CH_CODE: u8 = 0xFE;
pub const HB_2CH_LEN: usize = 17;
pub const HB_4CH_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidChannel(u8),
    InvalidFilterGroup(u8),
    InvalidLength(u8),
    InvalidTiming,
    MalformedConfig(&'static str),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidChannel(c) => write!(f, "invalid CAN channel: {c}"),
            Self::InvalidFilterGroup(g) => write!(f, "invalid filter group: {g} (expected 0..=13)"),
            Self::InvalidLength(l) => write!(f, "invalid CAN/CAN-FD payload length: {l}"),
            Self::InvalidTiming => write!(f, "invalid custom CAN timing parameters"),
            Self::MalformedConfig(msg) => write!(f, "malformed config frame: {msg}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigResponse {
    DeviceInfo(DeviceInfo),
    SerialNumber([u8; 8]),
    CanParams {
        is_write_ack: bool,
        config: CanChannelConfig,
        raw: [u8; CFG_FRAME_LEN],
    },
    CanFilter {
        is_write_ack: bool,
        filter: HardwareFilter,
        raw: [u8; CFG_FRAME_LEN],
    },
    SystemControlAck {
        control: SystemControl,
        raw: [u8; CFG_FRAME_LEN],
    },
    StopChannelsAck {
        raw: [u8; STOP_FRAME_LEN],
    },
    Unknown {
        cmd: u8,
        rw: u8,
        raw: [u8; CFG_FRAME_LEN],
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireEvent {
    Config(ConfigResponse),
    Heartbeat {
        heartbeat: Heartbeat,
        raw: Vec<u8>,
    },
    CanFrame(CanFrame),
}

fn make_cfg_frame(cmd: u8, rw: u8, payload: [u8; 16]) -> [u8; CFG_FRAME_LEN] {
    let mut buf = [0u8; CFG_FRAME_LEN];
    buf[0] = CFG_HEADER[0];
    buf[1] = CFG_HEADER[1];
    buf[2] = cmd;
    buf[3] = rw;
    buf[4..20].copy_from_slice(&payload);
    buf[20] = CFG_TAIL[0];
    buf[21] = CFG_TAIL[1];
    buf
}

pub fn encode_read_device_info() -> [u8; CFG_FRAME_LEN] {
    make_cfg_frame(CMD_DEVICE_INFO, RW_READ, [0u8; 16])
}

pub fn encode_read_serial() -> [u8; CFG_FRAME_LEN] {
    make_cfg_frame(CMD_SERIAL_NUM, RW_READ, [0u8; 16])
}

pub fn encode_read_can_params(channel: u8) -> Result<[u8; CFG_FRAME_LEN], ProtocolError> {
    if channel > 3 {
        return Err(ProtocolError::InvalidChannel(channel));
    }
    let mut payload = [0u8; 16];
    payload[0] = channel;
    Ok(make_cfg_frame(CMD_CAN_PARAMS, RW_READ, payload))
}

pub fn encode_write_can_params(cfg: &CanChannelConfig) -> Result<[u8; CFG_FRAME_LEN], ProtocolError> {
    if cfg.channel > 3 {
        return Err(ProtocolError::InvalidChannel(cfg.channel));
    }
    if cfg.use_custom_baud && (!cfg.arb_timing.is_valid() || !cfg.data_timing.is_valid()) {
        return Err(ProtocolError::InvalidTiming);
    }
    let mut p = [0u8; 16];
    p[0] = cfg.channel;
    p[1] = u8::from(cfg.use_custom_baud);
    p[2] = ((cfg.arb_baud as u8) << 4) | (cfg.data_baud as u8);
    p[3] = cfg.arb_timing.sjw;
    p[4] = cfg.arb_timing.tseg1;
    p[5] = cfg.arb_timing.tseg2;
    p[6..8].copy_from_slice(&cfg.arb_timing.brp.to_be_bytes());
    p[8] = cfg.data_timing.sjw;
    p[9] = cfg.data_timing.tseg1;
    p[10] = cfg.data_timing.tseg2;
    p[11..13].copy_from_slice(&cfg.data_timing.brp.to_be_bytes());
    p[13] = u8::from(cfg.filter_master_enable);
    p[14] = cfg.reserved[0];
    p[15] = cfg.reserved[1];
    Ok(make_cfg_frame(CMD_CAN_PARAMS, RW_WRITE, p))
}

pub fn encode_read_filter(channel: u8, group: u8) -> Result<[u8; CFG_FRAME_LEN], ProtocolError> {
    if channel > 3 {
        return Err(ProtocolError::InvalidChannel(channel));
    }
    if group >= MAX_HW_FILTERS_PER_CHANNEL {
        return Err(ProtocolError::InvalidFilterGroup(group));
    }
    let mut p = [0u8; 16];
    p[0] = channel;
    p[1] = group;
    Ok(make_cfg_frame(CMD_CAN_FILTER, RW_READ, p))
}

pub fn encode_write_filter(filter: &HardwareFilter) -> Result<[u8; CFG_FRAME_LEN], ProtocolError> {
    if filter.channel > 3 {
        return Err(ProtocolError::InvalidChannel(filter.channel));
    }
    if filter.group >= MAX_HW_FILTERS_PER_CHANNEL {
        return Err(ProtocolError::InvalidFilterGroup(filter.group));
    }
    let mut p = [0u8; 16];
    p[0] = filter.channel;
    p[1] = filter.group;
    p[2] = u8::from(filter.enabled);
    p[3] = u8::from(filter.is_extended);
    p[4..8].copy_from_slice(&filter.acceptance_id.to_be_bytes());
    p[8..12].copy_from_slice(&filter.mask.to_be_bytes());
    Ok(make_cfg_frame(CMD_CAN_FILTER, RW_WRITE, p))
}

pub fn encode_system_control(ctrl: &SystemControl) -> [u8; CFG_FRAME_LEN] {
    let mut p = [0u8; 16];
    p[0] = u8::from(ctrl.save_to_flash);
    p[1] = u8::from(ctrl.reset);
    p[2] = u8::from(ctrl.channel_enable[0]);
    p[3] = u8::from(ctrl.channel_enable[1]);
    p[4] = u8::from(ctrl.channel_enable[2]);
    p[5] = u8::from(ctrl.channel_enable[3]);
    make_cfg_frame(CMD_SYSTEM_CTRL, RW_WRITE, p)
}

/// 19-byte stop/config-mode command (`0x32`), matching zlgcan.dll `ZCAN_CloseDevice`/`ZCAN_ResetCAN`.
pub fn encode_stop_channels(channels: [bool; 4], reset: bool) -> [u8; STOP_FRAME_LEN] {
    let mut buf = [0u8; STOP_FRAME_LEN];
    buf[0] = CFG_HEADER[0];
    buf[1] = CFG_HEADER[1];
    buf[2] = CMD_STOP_CHANNELS;
    buf[3] = u8::from(reset);
    buf[4] = u8::from(channels[0]);
    buf[5] = u8::from(channels[1]);
    buf[6] = u8::from(channels[2]);
    buf[7] = u8::from(channels[3]);
    buf[17] = CFG_TAIL[0];
    buf[18] = CFG_TAIL[1];
    buf
}

pub fn encode_can_frame(frame: &CanFrame, out: &mut [u8; 72]) -> Result<usize, ProtocolError> {
    if frame.channel > 7 {
        return Err(ProtocolError::InvalidChannel(frame.channel));
    }
    if !is_valid_can_len(frame.len, frame.is_fd) {
        return Err(ProtocolError::InvalidLength(frame.len));
    }
    let len = frame.len as usize;
    let info1 = ((frame.channel & 0x01) << 7) | (frame.len & 0x7F);
    let tx_type = if frame.single_shot { 0x01u8 } else { 0x00u8 };
    let info2 = (tx_type << 6)
        | (((frame.channel >> 1) & 0x03) << 3)
        | (u8::from(frame.is_extended) << 2)
        | (u8::from(frame.is_remote) << 1)
        | u8::from(frame.is_fd && frame.is_brs);

    let masked_id = if frame.is_extended {
        frame.id & 0x1FFF_FFFF
    } else {
        frame.id & 0x7FF
    };
    let mut id_bytes = masked_id.to_be_bytes();
    if frame.is_fd {
        id_bytes[0] |= 0x80;
    }

    out[0] = DATA_HEADER;
    out[1] = info1;
    out[2] = info2;
    out[3..7].copy_from_slice(&id_bytes);
    out[7..7 + len].copy_from_slice(&frame.data[..len]);
    out[7 + len] = DATA_TAIL;
    Ok(8 + len)
}

fn decode_ascii_trimmed(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

pub fn decode_config_frame(raw: [u8; CFG_FRAME_LEN]) -> ConfigResponse {
    let cmd = raw[2];
    let rw = raw[3];
    let p = &raw[4..20];
    match cmd {
        CMD_DEVICE_INFO => ConfigResponse::DeviceInfo(DeviceInfo {
            model: decode_ascii_trimmed(&p[0..12]),
            firmware: decode_ascii_trimmed(&p[12..16]),
        }),
        CMD_SERIAL_NUM => {
            let mut sn = [0u8; 8];
            sn.copy_from_slice(&p[0..8]);
            ConfigResponse::SerialNumber(sn)
        }
        CMD_CAN_PARAMS => {
            let arb_baud = ArbBaud::from_code(p[2] >> 4).unwrap_or(ArbBaud::Kbps500);
            let data_baud = DataBaud::from_code(p[2] & 0x0F).unwrap_or(DataBaud::Kbps2000);
            let config = CanChannelConfig {
                channel: p[0],
                use_custom_baud: p[1] != 0,
                arb_baud,
                data_baud,
                arb_timing: CustomTiming {
                    sjw: p[3],
                    tseg1: p[4],
                    tseg2: p[5],
                    brp: u16::from_be_bytes([p[6], p[7]]),
                },
                data_timing: CustomTiming {
                    sjw: p[8],
                    tseg1: p[9],
                    tseg2: p[10],
                    brp: u16::from_be_bytes([p[11], p[12]]),
                },
                filter_master_enable: p[13] != 0,
                term_120_ohm: false,
                reserved: [p[14], p[15]],
            };
            ConfigResponse::CanParams {
                is_write_ack: rw == RW_WRITE,
                config,
                raw,
            }
        }
        CMD_CAN_FILTER => {
            let filter = HardwareFilter {
                channel: p[0],
                group: p[1],
                enabled: p[2] != 0,
                is_extended: p[3] != 0,
                acceptance_id: u32::from_be_bytes([p[4], p[5], p[6], p[7]]),
                mask: u32::from_be_bytes([p[8], p[9], p[10], p[11]]),
            };
            ConfigResponse::CanFilter {
                is_write_ack: rw == RW_WRITE,
                filter,
                raw,
            }
        }
        CMD_SYSTEM_CTRL => ConfigResponse::SystemControlAck {
            control: SystemControl {
                save_to_flash: p[0] != 0,
                reset: p[1] != 0,
                channel_enable: [p[2] != 0, p[3] != 0, p[4] != 0, p[5] != 0],
            },
            raw,
        },
        _ => ConfigResponse::Unknown { cmd, rw, raw },
    }
}

fn decode_heartbeat_2ch(buf: &[u8], timestamp_us: u64) -> Heartbeat {
    // Verified on live UCANFD-200U V2.3 hardware: tx_fps/rx_fps are big-endian u16.
    let status = buf[10];
    let mut channels = [ChannelHeartbeat::default(); 4];
    channels[0] = ChannelHeartbeat {
        enabled: (status & (1 << 5)) != 0,
        bus_state: Some(BusState::from_bits(status >> 2)),
        tx_fps: u16::from_be_bytes([buf[2], buf[3]]),
        rx_fps: u16::from_be_bytes([buf[4], buf[5]]),
        tec: buf[12],
        rec: buf[13],
    };
    channels[1] = ChannelHeartbeat {
        enabled: (status & (1 << 4)) != 0,
        bus_state: Some(BusState::from_bits(status)),
        tx_fps: u16::from_be_bytes([buf[6], buf[7]]),
        rx_fps: u16::from_be_bytes([buf[8], buf[9]]),
        tec: buf[14],
        rec: buf[15],
    };
    Heartbeat {
        timestamp_us,
        channel_count: 2,
        channels,
    }
}

fn decode_heartbeat_4ch(buf: &[u8], timestamp_us: u64) -> Heartbeat {
    let status01 = buf[18];
    let status23 = buf[19];
    let mut channels = [ChannelHeartbeat::default(); 4];
    for ch in 0..4usize {
        let st = if ch < 2 { status01 } else { status23 };
        let enabled_bit = if ch % 2 == 0 { 5 } else { 4 };
        let state_shift = if ch % 2 == 0 { 2 } else { 0 };
        channels[ch] = ChannelHeartbeat {
            enabled: (st & (1 << enabled_bit)) != 0,
            bus_state: Some(BusState::from_bits(st >> state_shift)),
            tx_fps: u16::from_be_bytes([buf[2 + ch * 4], buf[3 + ch * 4]]),
            rx_fps: u16::from_be_bytes([buf[4 + ch * 4], buf[5 + ch * 4]]),
            tec: buf[22 + ch * 2],
            rec: buf[23 + ch * 2],
        };
    }
    Heartbeat {
        timestamp_us,
        channel_count: 4,
        channels,
    }
}

fn decode_can_frame(buf: &[u8], timestamp_us: u64) -> CanFrame {
    let info1 = buf[1];
    let info2 = buf[2];
    let len = info1 & 0x7F;
    let channel = (((info2 >> 3) & 0x03) << 1) | ((info1 >> 7) & 0x01);
    let single_shot = ((info2 >> 6) & 0x03) == 1;
    let is_extended = (info2 & 0x04) != 0;
    let is_remote = (info2 & 0x02) != 0;
    let is_brs = (info2 & 0x01) != 0;
    let is_fd = (buf[3] & 0x80) != 0;
    let raw_id = u32::from_be_bytes([buf[3] & 0x1F, buf[4], buf[5], buf[6]]);
    let id = if is_extended { raw_id } else { raw_id & 0x7FF };

    let mut data = [0u8; 64];
    let n = (len as usize).min(64);
    data[..n].copy_from_slice(&buf[7..7 + n]);

    CanFrame {
        timestamp_us,
        id,
        channel,
        len,
        is_extended,
        is_remote,
        is_fd,
        is_brs: is_fd && is_brs,
        single_shot,
        direction: FrameDirection::Rx,
        data,
    }
}

/// Resynchronizing byte-stream decoder for interleaved ZQWL config, heartbeat, and CAN(FD) packets.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    buf: Vec<u8>,
    pub dropped_bytes: u64,
}

impl StreamDecoder {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            dropped_bytes: 0,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub fn next_event(&mut self, timestamp_us: u64) -> Option<WireEvent> {
        loop {
            if self.buf.is_empty() {
                return None;
            }
            match self.buf[0] {
                0x49 => {
                    if self.buf.len() < 3 {
                        return None;
                    }
                    if self.buf[1] != CFG_HEADER[1] {
                        self.drop_one();
                        continue;
                    }
                    if self.buf[2] == CMD_STOP_CHANNELS {
                        if self.buf.len() < STOP_FRAME_LEN {
                            return None;
                        }
                        if self.buf[17] == CFG_TAIL[0] && self.buf[18] == CFG_TAIL[1] {
                            let mut raw = [0u8; STOP_FRAME_LEN];
                            raw.copy_from_slice(&self.buf[..STOP_FRAME_LEN]);
                            self.buf.drain(..STOP_FRAME_LEN);
                            return Some(WireEvent::Config(ConfigResponse::StopChannelsAck { raw }));
                        }
                        self.drop_one();
                        continue;
                    }
                    if self.buf.len() < CFG_FRAME_LEN {
                        return None;
                    }
                    if self.buf[20] == CFG_TAIL[0] && self.buf[21] == CFG_TAIL[1] {
                        let mut raw = [0u8; CFG_FRAME_LEN];
                        raw.copy_from_slice(&self.buf[..CFG_FRAME_LEN]);
                        self.buf.drain(..CFG_FRAME_LEN);
                        return Some(WireEvent::Config(decode_config_frame(raw)));
                    }
                    self.drop_one();
                }
                DATA_HEADER => {
                    if self.buf.len() < 2 {
                        return None;
                    }
                    match self.buf[1] {
                        HB_2CH_CODE => {
                            if self.buf.len() < HB_2CH_LEN {
                                return None;
                            }
                            if self.buf[HB_2CH_LEN - 1] == DATA_TAIL {
                                let raw = self.buf[..HB_2CH_LEN].to_vec();
                                let hb = decode_heartbeat_2ch(&raw, timestamp_us);
                                self.buf.drain(..HB_2CH_LEN);
                                return Some(WireEvent::Heartbeat { heartbeat: hb, raw });
                            }
                            self.drop_one();
                        }
                        HB_4CH_CODE => {
                            if self.buf.len() < HB_4CH_LEN {
                                return None;
                            }
                            if self.buf[HB_4CH_LEN - 1] == DATA_TAIL {
                                let raw = self.buf[..HB_4CH_LEN].to_vec();
                                let hb = decode_heartbeat_4ch(&raw, timestamp_us);
                                self.buf.drain(..HB_4CH_LEN);
                                return Some(WireEvent::Heartbeat { heartbeat: hb, raw });
                            }
                            self.drop_one();
                        }
                        info1 => {
                            let len = info1 & 0x7F;
                            if !is_valid_wire_dlc_len(len) {
                                self.drop_one();
                                continue;
                            }
                            let frame_len = 8 + len as usize;
                            if self.buf.len() < frame_len {
                                return None;
                            }
                            if self.buf[frame_len - 1] == DATA_TAIL {
                                let frame = decode_can_frame(&self.buf[..frame_len], timestamp_us);
                                self.buf.drain(..frame_len);
                                return Some(WireEvent::CanFrame(frame));
                            }
                            self.drop_one();
                        }
                    }
                }
                _ => {
                    // Fast-skip garbage until next potential frame header.
                    if let Some(pos) = self.buf[1..]
                        .iter()
                        .position(|&b| b == CFG_HEADER[0] || b == DATA_HEADER)
                    {
                        self.buf.drain(..=pos);
                        self.dropped_bytes += (pos + 1) as u64;
                    } else {
                        self.dropped_bytes += self.buf.len() as u64;
                        self.buf.clear();
                        return None;
                    }
                }
            }
        }
    }

    fn drop_one(&mut self) {
        self.buf.remove(0);
        self.dropped_bytes += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_pdf_examples_match_exact_bytes() {
        // PDF Example 1: Read device info
        assert_eq!(
            encode_read_device_info(),
            [
                0x49, 0x3B, 0x40, 0x52, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x45, 0x2E
            ]
        );

        // PDF Example 2: Read serial number
        assert_eq!(
            encode_read_serial(),
            [
                0x49, 0x3B, 0x41, 0x52, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x45, 0x2E
            ]
        );

        // PDF Example 3: CAN0 arb=250kbps (0x4), data=500kbps (0x5) => 0x45
        let cfg = CanChannelConfig::preset(0, ArbBaud::Kbps250, DataBaud::Kbps500);
        assert_eq!(
            encode_write_can_params(&cfg).unwrap(),
            [
                0x49, 0x3B, 0x42, 0x57, 0x00, 0x00, 0x45, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0x45, 0x2E
            ]
        );

        // PDF Example 4: Save to flash + enable CAN0
        let ctrl = SystemControl {
            save_to_flash: true,
            reset: false,
            channel_enable: [true, false, false, false],
        };
        assert_eq!(
            encode_system_control(&ctrl),
            [
                0x49, 0x3B, 0x44, 0x57, 0x01, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0x45, 0x2E
            ]
        );
    }

    #[test]
    fn decode_official_screenshot_responses_and_heartbeat() {
        let mut dec = StreamDecoder::with_capacity(256);

        // From img-002.png: UCANFD-200U\0 V1.3
        let info_resp = [
            0x49, 0x3B, 0x40, 0x52, 0x55, 0x43, 0x41, 0x4E, 0x46, 0x44, 0x2D, 0x32, 0x30, 0x30,
            0x55, 0x00, 0x56, 0x31, 0x2E, 0x33, 0x45, 0x2E,
        ];
        // From img-005.png: 2ch heartbeat with CAN0 open (0x20)
        let hb_resp = [
            0x5A, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xA5,
        ];

        // Feed byte-by-byte with garbage prefix to exercise resync + split reads
        dec.push(&[0xDE, 0xAD, 0x5A, 0x99]);
        for &b in info_resp.iter().chain(hb_resp.iter()) {
            dec.push(&[b]);
        }

        let e1 = dec.next_event(100).unwrap();
        assert_eq!(
            e1,
            WireEvent::Config(ConfigResponse::DeviceInfo(DeviceInfo {
                model: "UCANFD-200U".into(),
                firmware: "V1.3".into(),
            }))
        );

        let e2 = dec.next_event(200).unwrap();
        match e2 {
            WireEvent::Heartbeat { heartbeat, .. } => {
                assert_eq!(heartbeat.channel_count, 2);
                assert!(heartbeat.channels[0].enabled);
                assert_eq!(heartbeat.channels[0].bus_state, Some(BusState::Normal));
                assert!(!heartbeat.channels[1].enabled);
            }
            other => panic!("expected heartbeat, got {other:?}"),
        }
        assert_eq!(dec.dropped_bytes, 4);
    }

    #[test]
    fn decode_stop_channels_19b_live_reply() {
        assert_eq!(
            encode_stop_channels([true, true, true, true], false),
            [
                0x49, 0x3B, 0x32, 0x00, 0x01, 0x01, 0x01, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x45,
                0x2E
            ]
        );
        let live_ack = [
            0x49, 0x3B, 0x32, 0x00, 0x01, 0x01, 0x01, 0x01, 0x00, 0x45, 0x2E, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x45, 0x2E,
        ];
        let mut dec = StreamDecoder::with_capacity(64);
        dec.push(&live_ack);
        assert_eq!(
            dec.next_event(10),
            Some(WireEvent::Config(ConfigResponse::StopChannelsAck {
                raw: live_ack
            }))
        );
    }

    #[test]
    fn canfd_64b_roundtrip_with_magic_bytes_in_payload() {
        let mut payload = [0u8; 64];
        for (i, b) in payload.iter_mut().enumerate() {
            *b = match i % 4 {
                0 => 0x5A,
                1 => 0xA5,
                2 => 0x49,
                _ => 0x3B,
            };
        }
        let mut tx = CanFrame::new(1, 0x18FE_F100, &payload).unwrap();
        tx.single_shot = true;
        let mut wire = [0u8; 72];
        let n = encode_can_frame(&tx, &mut wire).unwrap();
        assert_eq!(n, 72);

        let mut dec = StreamDecoder::with_capacity(128);
        dec.push(&wire[..n]);
        match dec.next_event(999).unwrap() {
            WireEvent::CanFrame(rx) => {
                assert_eq!(rx.channel, 1);
                assert_eq!(rx.id, 0x18FE_F100);
                assert!(rx.is_extended);
                assert!(rx.is_fd);
                assert!(rx.is_brs);
                assert!(rx.single_shot);
                assert_eq!(rx.payload(), &payload);
            }
            other => panic!("expected CAN frame, got {other:?}"),
        }
    }
}
