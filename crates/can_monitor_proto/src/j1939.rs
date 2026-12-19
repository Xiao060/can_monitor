use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use can_monitor_core::{CanFrame, FrameDirection};

const MAX_REASSEMBLED: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct J1939Id {
    pub priority: u8,
    pub edp: u8,
    pub dp: u8,
    pub pf: u8,
    pub ps: u8,
    pub sa: u8,
    pub da: Option<u8>,
    pub pgn: u32,
}

impl J1939Id {
    pub fn parse(can_id: u32) -> Self {
        let priority = ((can_id >> 26) & 0x07) as u8;
        let edp = ((can_id >> 25) & 0x01) as u8;
        let dp = ((can_id >> 24) & 0x01) as u8;
        let pf = ((can_id >> 16) & 0xFF) as u8;
        let ps = ((can_id >> 8) & 0xFF) as u8;
        let sa = (can_id & 0xFF) as u8;
        let (pgn, da) = if pf < 240 {
            (
                ((edp as u32) << 17) | ((dp as u32) << 16) | ((pf as u32) << 8),
                Some(ps),
            )
        } else {
            (
                ((edp as u32) << 17)
                    | ((dp as u32) << 16)
                    | ((pf as u32) << 8)
                    | (ps as u32),
                None,
            )
        };
        Self {
            priority,
            edp,
            dp,
            pf,
            ps,
            sa,
            da,
            pgn,
        }
    }

    pub fn build(priority: u8, pgn: u32, da: u8, sa: u8) -> u32 {
        let pf = ((pgn >> 8) & 0xFF) as u8;
        let dp = ((pgn >> 16) & 0x01) as u8;
        let edp = ((pgn >> 17) & 0x01) as u8;
        let ps = if pf < 240 { da } else { (pgn & 0xFF) as u8 };
        (((priority & 0x07) as u32) << 26)
            | ((edp as u32) << 25)
            | ((dp as u32) << 24)
            | ((pf as u32) << 16)
            | ((ps as u32) << 8)
            | (sa as u32)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct J1939PgnRowDto {
    pub channel: u8,
    pub pgn: u32,
    pub pgn_name: String,
    pub priority: u8,
    pub sa: u8,
    pub da: Option<u8>,
    pub is_multipacket: bool,
    pub len: usize,
    pub count: u64,
    pub period_ms: f64,
    pub last_ts_us: u64,
    pub summary: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct J1939LampStatusDto {
    pub mil: u8,
    pub red_stop: u8,
    pub amber_warning: u8,
    pub protect: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct J1939DtcDto {
    pub channel: u8,
    pub sa: u8,
    pub kind: String, // "DM1" or "DM2"
    pub spn: u32,
    pub fmi: u8,
    pub fmi_desc: String,
    pub oc: u8,
    pub lamps: J1939LampStatusDto,
    pub last_ts_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct J1939ReassembledDto {
    pub timestamp_us: u64,
    pub channel: u8,
    pub transport: String, // "BAM" or "RTS/CTS"
    pub sa: u8,
    pub da: u8,
    pub target_pgn: u32,
    pub pgn_name: String,
    pub total_len: usize,
    pub packets: u8,
    pub data: Vec<u8>,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct J1939SnapshotDto {
    pub pgns: Vec<J1939PgnRowDto>,
    pub dtcs: Vec<J1939DtcDto>,
    pub multipackets: Vec<J1939ReassembledDto>,
}

pub fn pgn_name(pgn: u32) -> &'static str {
    match pgn {
        59392 => "ACKM (Acknowledgment)",
        59904 => "REQ (Request PGN)",
        60160 => "TP.DT (Transport Data Transfer)",
        60416 => "TP.CM (Transport Connection Mgmt)",
        60928 => "AC (Address Claimed)",
        61443 => "EEC2 (Electronic Engine Controller 2)",
        61444 => "EEC1 (Electronic Engine Controller 1)",
        61445 => "ETC2 (Electronic Transmission 2)",
        65226 => "DM1 (Active Diagnostic Trouble Codes)",
        65227 => "DM2 (Previously Active DTCs)",
        65228 => "DM3 (Clear Previously Active DTCs)",
        65247 => "EEC3 (Electronic Engine Controller 3)",
        65252 => "SHUTDN (Shutdown)",
        65253 => "HOURS (Engine Hours/Revolutions)",
        65260 => "VI (Vehicle Identification)",
        65262 => "ET1 (Engine Temperature 1)",
        65263 => "EFL/P1 (Engine Fluid Level/Pressure)",
        65265 => "CCVS (Cruise Control/Vehicle Speed)",
        65266 => "LFE (Fuel Economy)",
        65269 => "AMB (Ambient Conditions)",
        65271 => "VEP1 (Vehicle Electrical Power 1)",
        65276 => "DD (Dash Display)",
        _ => "Custom / Vendor PGN",
    }
}

pub fn fmi_desc(fmi: u8) -> &'static str {
    match fmi {
        0 => "数据有效但高于正常范围 (最严重)",
        1 => "数据有效但低于正常范围 (最严重)",
        2 => "数据漂移/间歇或错误",
        3 => "电压高于正常或对高电平短路",
        4 => "电压低于正常或对低电平短路",
        5 => "电流低于正常或开路",
        6 => "电流高于正常或对地短路",
        7 => "机械系统未响应或失调",
        8 => "频率/脉宽/周期异常",
        9 => "更新率异常 (超时)",
        10 => "变化率异常",
        11 => "根因未知",
        12 => "智能器件或部件故障",
        13 => "超出校准范围",
        14 => "特殊指令",
        15 => "高于正常范围 (轻微)",
        16 => "高于正常范围 (中等)",
        17 => "低于正常范围 (轻微)",
        18 => "低于正常范围 (中等)",
        19 => "接收到网络错误数据",
        20 => "数据高漂移",
        21 => "数据低漂移",
        31 => "条件存在 / 不可用",
        _ => "保留 / 厂商自定义 FMI",
    }
}

pub fn decode_dm_payload(
    channel: u8,
    sa: u8,
    kind: &str,
    data: &[u8],
    ts_us: u64,
) -> (J1939LampStatusDto, Vec<J1939DtcDto>) {
    let b0 = data.first().copied().unwrap_or(0);
    let lamps = J1939LampStatusDto {
        protect: b0 & 0x03,
        amber_warning: (b0 >> 2) & 0x03,
        red_stop: (b0 >> 4) & 0x03,
        mil: (b0 >> 6) & 0x03,
    };
    let mut dtcs = Vec::new();
    let mut i = 2usize;
    while i + 4 <= data.len() {
        let d0 = data[i];
        let d1 = data[i + 1];
        let d2 = data[i + 2];
        let d3 = data[i + 3];
        let spn = (d0 as u32) | ((d1 as u32) << 8) | ((((d2 >> 5) & 0x07) as u32) << 16);
        let fmi = d2 & 0x1F;
        let oc = d3 & 0x7F;
        // Skip empty / "no active fault" sentinel
        if !(spn == 0 && fmi == 0) && !(spn == 0x7FFFF && fmi == 31) {
            dtcs.push(J1939DtcDto {
                channel,
                sa,
                kind: kind.to_string(),
                spn,
                fmi,
                fmi_desc: fmi_desc(fmi).to_string(),
                oc,
                lamps: lamps.clone(),
                last_ts_us: ts_us,
            });
        }
        i += 4;
    }
    (lamps, dtcs)
}

fn quick_pgn_summary(pgn: u32, data: &[u8]) -> String {
    match pgn {
        61444 if data.len() >= 5 => {
            let raw_rpm = u16::from_le_bytes([data[3], data[4]]);
            if raw_rpm != 0xFFFF {
                format!("EngineSpeed = {:.1} rpm", raw_rpm as f64 * 0.125)
            } else {
                "EngineSpeed = N/A".into()
            }
        }
        65262 if !data.is_empty() => {
            let coolant = data[0] as i32 - 40;
            format!("CoolantTemp = {coolant} °C")
        }
        65265 if data.len() >= 3 => {
            let raw_spd = u16::from_le_bytes([data[1], data[2]]);
            if raw_spd != 0xFFFF {
                format!("VehicleSpeed = {:.1} km/h", raw_spd as f64 / 256.0)
            } else {
                "VehicleSpeed = N/A".into()
            }
        }
        65271 if data.len() >= 6 => {
            let raw_v = u16::from_le_bytes([data[4], data[5]]);
            if raw_v != 0xFFFF {
                format!("BatteryV = {:.2} V", raw_v as f64 * 0.05)
            } else {
                "BatteryV = N/A".into()
            }
        }
        59904 if data.len() >= 3 => {
            let req_pgn = (data[0] as u32) | ((data[1] as u32) << 8) | ((data[2] as u32) << 16);
            format!("Request PGN {req_pgn} (0x{req_pgn:04X} · {})", pgn_name(req_pgn))
        }
        65226 | 65227 => {
            let kind = if pgn == 65226 { "DM1" } else { "DM2" };
            let (lamps, dtcs) = decode_dm_payload(0, 0, kind, data, 0);
            format!(
                "{kind}: {} 条故障码 (MIL={} Red={} Amber={})",
                dtcs.len(),
                lamps.mil,
                lamps.red_stop,
                lamps.amber_warning
            )
        }
        60416 if data.len() >= 8 => {
            let ctrl = data[0];
            let target = (data[5] as u32) | ((data[6] as u32) << 8) | ((data[7] as u32) << 16);
            let total = u16::from_le_bytes([data[1], data[2]]);
            match ctrl {
                32 => format!("TP.CM_BAM -> PGN {target} ({total}B, {} pkts)", data[3]),
                16 => format!("TP.CM_RTS -> PGN {target} ({total}B, {} pkts)", data[3]),
                17 => format!("TP.CM_CTS -> PGN {target} (next #{}, max {})", data[2], data[1]),
                19 => format!("TP.CM_EndOfMsgACK -> PGN {target} ({total}B)"),
                255 => format!("TP.Conn_Abort -> PGN {target} (reason={})", data[1]),
                _ => format!("TP.CM ctrl={ctrl}"),
            }
        }
        60160 if !data.is_empty() => format!("TP.DT Seq #{}", data[0]),
        _ => format!("{} ({}B)", pgn_name(pgn), data.len()),
    }
}

pub fn build_request_pgn_frame(
    channel: u8,
    target_pgn: u32,
    sa: u8,
    da: u8,
) -> Result<CanFrame, String> {
    let can_id = J1939Id::build(6, 59904, da, sa);
    let data = [
        (target_pgn & 0xFF) as u8,
        ((target_pgn >> 8) & 0xFF) as u8,
        ((target_pgn >> 16) & 0xFF) as u8,
    ];
    let mut f = CanFrame::new(channel, can_id, &data).map_err(|e| e.to_string())?;
    f.is_extended = true;
    f.direction = FrameDirection::Tx;
    Ok(f)
}

/// Encodes an arbitrary >8 byte J1939 payload into TP.CM_BAM + TP.DT frames.
pub fn build_bam_frames(
    channel: u8,
    target_pgn: u32,
    sa: u8,
    payload: &[u8],
) -> Result<Vec<CanFrame>, String> {
    if payload.len() < 9 || payload.len() > 1785 {
        return Err("BAM 多包长度需在 9..=1785 字节之间".into());
    }
    let pkts = payload.len().div_ceil(7) as u8;
    let len_le = (payload.len() as u16).to_le_bytes();
    let cm_data = [
        32, // BAM
        len_le[0],
        len_le[1],
        pkts,
        0xFF,
        (target_pgn & 0xFF) as u8,
        ((target_pgn >> 8) & 0xFF) as u8,
        ((target_pgn >> 16) & 0xFF) as u8,
    ];
    let mut out = Vec::with_capacity(1 + pkts as usize);
    let mut cm = CanFrame::new(channel, J1939Id::build(7, 60416, 0xFF, sa), &cm_data)
        .map_err(|e| e.to_string())?;
    cm.is_extended = true;
    cm.direction = FrameDirection::Tx;
    out.push(cm);

    for seq in 1..=pkts {
        let start = (seq as usize - 1) * 7;
        let end = (start + 7).min(payload.len());
        let mut dt_data = [0xFFu8; 8];
        dt_data[0] = seq;
        dt_data[1..1 + (end - start)].copy_from_slice(&payload[start..end]);
        let mut dt = CanFrame::new(channel, J1939Id::build(7, 60160, 0xFF, sa), &dt_data)
            .map_err(|e| e.to_string())?;
        dt.is_extended = true;
        dt.direction = FrameDirection::Tx;
        out.push(dt);
    }
    Ok(out)
}

/// Builds a realistic set of demo J1939 frames (EEC1, ET1, CCVS + multi-packet BAM DM1 with 2 DTCs).
pub fn build_demo_j1939_frames(channel: u8) -> Vec<CanFrame> {
    let mut out = Vec::new();
    // EEC1 (PGN 61444) SA=0x00 -> EngineSpeed 1850.0 rpm (14800 = 0x39D0)
    if let Ok(mut f) = CanFrame::new(
        channel,
        J1939Id::build(3, 61444, 0xFF, 0x00),
        &[0xF0, 0x7D, 0x82, 0xD0, 0x39, 0x00, 0xF0, 0xFF],
    ) {
        f.is_extended = true;
        out.push(f);
    }
    // ET1 (PGN 65262) SA=0x00 -> Coolant 88 degC (88 + 40 = 128 = 0x80)
    if let Ok(mut f) = CanFrame::new(
        channel,
        J1939Id::build(6, 65262, 0xFF, 0x00),
        &[0x80, 0x6E, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
    ) {
        f.is_extended = true;
        out.push(f);
    }
    // CCVS (PGN 65265) SA=0x00 -> 64.5 km/h (64.5 * 256 = 16512 = 0x4080)
    if let Ok(mut f) = CanFrame::new(
        channel,
        J1939Id::build(6, 65265, 0xFF, 0x00),
        &[0xFF, 0x80, 0x40, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
    ) {
        f.is_extended = true;
        out.push(f);
    }
    // Multi-packet BAM DM1 (PGN 65226, 10 bytes: 2B lamps + 2×4B DTCs: SPN 110 FMI 0 OC 3; SPN 520192 FMI 4 OC 1)
    let dm1_payload = [
        0x54, 0xFF, // MIL=1, RedStop=1, AmberWarning=1
        110, 0, 0, 3, // SPN=110 (Coolant Temp), FMI=0, OC=3
        0x00, 0xF0, (0x07 << 5) | 4, 1, // SPN=520192 (0x7F000), FMI=4, OC=1
    ];
    if let Ok(bam) = build_bam_frames(channel, 65226, 0x00, &dm1_payload) {
        out.extend(bam);
    }
    out
}

struct ActiveTpSession {
    transport: &'static str,
    target_pgn: u32,
    total_len: usize,
    total_pkts: u8,
    received_pkts: u8,
    buf: Vec<u8>,
}

#[derive(Default)]
pub struct J1939Monitor {
    pgns: BTreeMap<(u8, u32, u8), J1939PgnRowDto>,
    /// Keyed by (channel, sa, kind_is_dm2) -> active DTC list from latest DM1/DM2
    dtcs: BTreeMap<(u8, u8, bool), Vec<J1939DtcDto>>,
    multipackets: VecDeque<J1939ReassembledDto>,
    /// Active TP sessions keyed by (channel, sa, da)
    tp_sessions: HashMap<(u8, u8, u8), ActiveTpSession>,
}

impl J1939Monitor {
    pub fn clear(&mut self) {
        self.pgns.clear();
        self.dtcs.clear();
        self.multipackets.clear();
        self.tp_sessions.clear();
    }

    pub fn observe(&mut self, frame: &CanFrame) {
        if !frame.is_extended {
            return;
        }
        let jid = J1939Id::parse(frame.id);
        let p = frame.payload();

        self.upsert_pgn(
            frame.channel,
            jid.pgn,
            jid.priority,
            jid.sa,
            jid.da,
            false,
            p,
            frame.timestamp_us,
        );

        // Single-frame DM1/DM2
        if jid.pgn == 65226 || jid.pgn == 65227 {
            self.record_dm(frame.channel, jid.sa, jid.pgn == 65227, p, frame.timestamp_us);
        }

        // Transport Protocol Connection Management (TP.CM = 60416)
        if jid.pgn == 60416 && p.len() >= 8 {
            let ctrl = p[0];
            let da = jid.da.unwrap_or(0xFF);
            match ctrl {
                32 | 16 => {
                    // BAM (32) or RTS (16)
                    let total_len = u16::from_le_bytes([p[1], p[2]]) as usize;
                    let total_pkts = p[3];
                    let target_pgn = (p[5] as u32) | ((p[6] as u32) << 8) | ((p[7] as u32) << 16);
                    if total_len > 0 && total_len <= 1785 && total_pkts > 0 {
                        self.tp_sessions.insert(
                            (frame.channel, jid.sa, da),
                            ActiveTpSession {
                                transport: if ctrl == 32 { "BAM" } else { "RTS/CTS" },
                                target_pgn,
                                total_len,
                                total_pkts,
                                received_pkts: 0,
                                buf: vec![0u8; total_len],
                            },
                        );
                    }
                }
                255 => {
                    // Abort
                    self.tp_sessions.remove(&(frame.channel, jid.sa, da));
                }
                _ => {}
            }
        }

        // Transport Protocol Data Transfer (TP.DT = 60160)
        if jid.pgn == 60160 && p.len() >= 2 {
            let seq = p[0];
            let da = jid.da.unwrap_or(0xFF);
            if seq >= 1 {
                let completed = if let Some(sess) = self.tp_sessions.get_mut(&(frame.channel, jid.sa, da)) {
                    let offset = (seq as usize - 1) * 7;
                    if offset < sess.total_len {
                        let avail = p.len() - 1;
                        let copy_len = avail.min(sess.total_len - offset);
                        sess.buf[offset..offset + copy_len].copy_from_slice(&p[1..1 + copy_len]);
                        sess.received_pkts = sess.received_pkts.saturating_add(1);
                    }
                    sess.received_pkts >= sess.total_pkts
                } else {
                    false
                };

                if completed {
                    if let Some(sess) = self.tp_sessions.remove(&(frame.channel, jid.sa, da)) {
                        let summary = quick_pgn_summary(sess.target_pgn, &sess.buf);
                        self.upsert_pgn(
                            frame.channel,
                            sess.target_pgn,
                            jid.priority,
                            jid.sa,
                            if da == 0xFF { None } else { Some(da) },
                            true,
                            &sess.buf,
                            frame.timestamp_us,
                        );
                        if sess.target_pgn == 65226 || sess.target_pgn == 65227 {
                            self.record_dm(
                                frame.channel,
                                jid.sa,
                                sess.target_pgn == 65227,
                                &sess.buf,
                                frame.timestamp_us,
                            );
                        }
                        if self.multipackets.len() >= MAX_REASSEMBLED {
                            self.multipackets.pop_front();
                        }
                        self.multipackets.push_back(J1939ReassembledDto {
                            timestamp_us: frame.timestamp_us,
                            channel: frame.channel,
                            transport: sess.transport.to_string(),
                            sa: jid.sa,
                            da,
                            target_pgn: sess.target_pgn,
                            pgn_name: pgn_name(sess.target_pgn).to_string(),
                            total_len: sess.total_len,
                            packets: sess.total_pkts,
                            data: sess.buf,
                            summary,
                        });
                    }
                }
            }
        }
    }

    fn record_dm(&mut self, channel: u8, sa: u8, is_dm2: bool, data: &[u8], ts_us: u64) {
        let kind = if is_dm2 { "DM2" } else { "DM1" };
        let (_lamps, list) = decode_dm_payload(channel, sa, kind, data, ts_us);
        self.dtcs.insert((channel, sa, is_dm2), list);
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_pgn(
        &mut self,
        channel: u8,
        pgn: u32,
        priority: u8,
        sa: u8,
        da: Option<u8>,
        is_multipacket: bool,
        data: &[u8],
        ts_us: u64,
    ) {
        let summary = quick_pgn_summary(pgn, data);
        let entry = self
            .pgns
            .entry((channel, pgn, sa))
            .or_insert_with(|| J1939PgnRowDto {
                channel,
                pgn,
                pgn_name: pgn_name(pgn).to_string(),
                priority,
                sa,
                da,
                is_multipacket,
                len: data.len(),
                count: 0,
                period_ms: 0.0,
                last_ts_us: ts_us,
                summary: String::new(),
                data: Vec::new(),
            });
        if entry.count > 0 && ts_us >= entry.last_ts_us {
            entry.period_ms = (ts_us - entry.last_ts_us) as f64 / 1000.0;
        }
        entry.priority = priority;
        entry.da = da;
        entry.is_multipacket = is_multipacket;
        entry.len = data.len();
        entry.count += 1;
        entry.last_ts_us = ts_us;
        entry.summary = summary;
        entry.data = data.to_vec();
    }

    pub fn snapshot(&self) -> J1939SnapshotDto {
        let mut all_dtcs = Vec::new();
        for list in self.dtcs.values() {
            all_dtcs.extend(list.iter().cloned());
        }
        J1939SnapshotDto {
            pgns: self.pgns.values().cloned().collect(),
            dtcs: all_dtcs,
            multipackets: self.multipackets.iter().rev().cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn j1939_pgn_dissect_bam_reassembly_and_dm1_decode() {
        // PDU2: 0x0CF00400 -> Priority=3, PGN=61444 (0xF004 EEC1), SA=0x00, DA=None
        let eec1 = J1939Id::parse(0x0CF0_0400);
        assert_eq!(eec1.priority, 3);
        assert_eq!(eec1.pgn, 61444);
        assert_eq!(eec1.sa, 0x00);
        assert_eq!(eec1.da, None);

        // PDU1: 0x18EA00F9 -> Priority=6, PGN=59904 (0xEA00 Request), DA=0x00, SA=0xF9
        let req = J1939Id::parse(0x18EA_00F9);
        assert_eq!(req.priority, 6);
        assert_eq!(req.pgn, 59904);
        assert_eq!(req.da, Some(0x00));
        assert_eq!(req.sa, 0xF9);

        // Multi-packet BAM DM1 reassembly + 19-bit SPN / 5-bit FMI decode
        let mut mon = J1939Monitor::default();
        for f in build_demo_j1939_frames(0) {
            mon.observe(&f);
        }
        let snap = mon.snapshot();
        assert_eq!(snap.multipackets.len(), 1);
        assert_eq!(snap.multipackets[0].target_pgn, 65226);
        assert_eq!(snap.multipackets[0].total_len, 10);
        assert_eq!(snap.dtcs.len(), 2);
        assert_eq!(snap.dtcs[0].spn, 110);
        assert_eq!(snap.dtcs[0].fmi, 0);
        assert_eq!(snap.dtcs[0].oc, 3);
        assert_eq!(snap.dtcs[0].lamps.mil, 1);
        assert_eq!(snap.dtcs[1].spn, 520192);
        assert_eq!(snap.dtcs[1].fmi, 4);
    }
}
