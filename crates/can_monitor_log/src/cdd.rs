use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::blf::UdsType;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamType {
    Sub,
    Did,
    None,
}

#[derive(Clone, Debug)]
pub struct CddService {
    pub name: String,
    pub service: String,
    pub sid: u8,
    pub param_type: ParamType,
}

#[derive(Clone, Default, Debug)]
pub struct CddDb {
    pub file_name: String,
    pub request_can_id: Option<u32>,
    pub response_can_id: Option<u32>,
    pub services: HashMap<String, CddService>,
    pub service_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CddSummaryDto {
    pub loaded: bool,
    pub file_name: String,
    pub active: bool,
    pub request_can_id: Option<u32>,
    pub response_can_id: Option<u32>,
    pub service_count: usize,
    pub reassembled_uds_count: usize,
    pub tp_frame_count: usize,
}

impl CddDb {
    pub fn active(&self) -> bool {
        self.request_can_id.is_some() && self.response_can_id.is_some()
    }

    /// Creates a minimal ISO 14229-1 passive decoder with manual Req/Resp CAN IDs (no `.cdd` needed).
    pub fn manual_pair(req_id: u32, resp_id: u32) -> Self {
        Self {
            file_name: format!("手动 UDS (0x{req_id:X} / 0x{resp_id:X})"),
            request_can_id: Some(req_id),
            response_can_id: Some(resp_id),
            services: HashMap::new(),
            service_count: 0,
        }
    }

    pub fn with_id_override(&self, req_id: Option<u32>, resp_id: Option<u32>) -> Self {
        let mut copy = self.clone();
        if req_id.is_some() {
            copy.request_can_id = req_id;
        }
        if resp_id.is_some() {
            copy.response_can_id = resp_id;
        }
        copy
    }

    pub fn summary(&self, reassembled_uds_count: usize, tp_frame_count: usize) -> CddSummaryDto {
        CddSummaryDto {
            loaded: true,
            file_name: self.file_name.clone(),
            active: self.active(),
            request_can_id: self.request_can_id,
            response_can_id: self.response_can_id,
            service_count: self.service_count,
            reassembled_uds_count,
            tp_frame_count,
        }
    }

    pub fn annotate(&self, uds_type: UdsType, payload: &[u8]) -> (String, String, String) {
        if payload.is_empty() {
            return (
                format!("UDS(empty)::{}", uds_type.label()),
                "UDS".into(),
                String::new(),
            );
        }
        if uds_type == UdsType::Neg {
            if payload.len() < 3 {
                return (
                    "NegativeResponse(malformed)".into(),
                    "NegativeResponse".into(),
                    hex_join(payload, payload.len()),
                );
            }
            let sid = payload[1];
            let nrc = payload[2];
            let nrc_name = nrc_label(nrc);
            let service = self
                .services
                .values()
                .find(|s| s.sid == sid)
                .map(|s| s.service.clone())
                .unwrap_or_else(|| standard_sid_name(sid));
            return (
                format!("{service}::neg({nrc_name})"),
                service,
                format!("7F {sid:02X} {nrc:02X}"),
            );
        }

        let key3 = hex_join(payload, 3);
        let key2 = hex_join(payload, 2);
        let key1 = hex_join(payload, 1);
        let found = self
            .services
            .get(&key3)
            .or_else(|| self.services.get(&key2))
            .or_else(|| self.services.get(&key1));

        if let Some(s) = found {
            let diag_id = match s.param_type {
                ParamType::Did => key3,
                ParamType::Sub => key2,
                ParamType::None => key1,
            };
            return (s.name.clone(), s.service.clone(), diag_id);
        }

        let sid = payload[0];
        let req_sid = if uds_type == UdsType::Pos && sid >= 0x40 {
            sid - 0x40
        } else {
            sid
        };
        let service = standard_sid_name(req_sid);
        let diag_id = if matches!(req_sid, 0x22 | 0x2E | 0x2F) && payload.len() >= 3 {
            key3
        } else if !key2.is_empty() {
            key2
        } else {
            key1
        };
        (
            format!("{service}::{}", uds_type.label()),
            service,
            diag_id,
        )
    }
}

pub fn standard_sid_name(sid: u8) -> String {
    let name = match sid {
        0x10 => "DiagnosticSessionControl",
        0x11 => "ECUReset",
        0x14 => "ClearDiagnosticInformation",
        0x19 => "ReadDTCInformation",
        0x22 => "ReadDataByIdentifier",
        0x23 => "ReadMemoryByAddress",
        0x24 => "ReadScalingDataByIdentifier",
        0x27 => "SecurityAccess",
        0x28 => "CommunicationControl",
        0x29 => "Authentication",
        0x2A => "ReadDataByPeriodicIdentifier",
        0x2C => "DynamicallyDefineDataIdentifier",
        0x2E => "WriteDataByIdentifier",
        0x2F => "InputOutputControlByIdentifier",
        0x31 => "RoutineControl",
        0x34 => "RequestDownload",
        0x35 => "RequestUpload",
        0x36 => "TransferData",
        0x37 => "RequestTransferExit",
        0x38 => "RequestFileTransfer",
        0x3D => "WriteMemoryByAddress",
        0x3E => "TesterPresent",
        0x83 => "AccessTimingParameter",
        0x84 => "SecuredDataTransmission",
        0x85 => "ControlDTCSetting",
        0x86 => "ResponseOnEvent",
        0x87 => "LinkControl",
        _ => return format!("SID_0x{sid:02X}"),
    };
    name.to_string()
}

pub fn nrc_label(nrc: u8) -> String {
    let name = match nrc {
        0x10 => "generalReject",
        0x11 => "serviceNotSupported",
        0x12 => "subFunctionNotSupported",
        0x13 => "incorrectMessageLengthOrInvalidFormat",
        0x14 => "responseTooLong",
        0x21 => "busyRepeatRequest",
        0x22 => "conditionsNotCorrect",
        0x24 => "requestSequenceError",
        0x25 => "noResponseFromSubnetComponent",
        0x26 => "failurePreventsExecutionOfRequestedAction",
        0x31 => "requestOutOfRange",
        0x33 => "securityAccessDenied",
        0x34 => "authenticationRequired",
        0x35 => "invalidKey",
        0x36 => "exceededNumberOfAttempts",
        0x37 => "requiredTimeDelayNotExpired",
        0x70 => "uploadDownloadNotAccepted",
        0x71 => "transferDataSuspended",
        0x72 => "generalProgrammingFailure",
        0x73 => "wrongBlockSequenceCounter",
        0x78 => "requestCorrectlyReceived-ResponsePending",
        0x7E => "subFunctionNotSupportedInActiveSession",
        0x7F => "serviceNotSupportedInActiveSession",
        _ => return format!("NRC_0x{nrc:02X}"),
    };
    name.to_string()
}

pub fn hex_join(payload: &[u8], n: usize) -> String {
    payload
        .iter()
        .take(n)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parses a Vector CANdela `.cdd` XML file into a `CddDb`.
pub fn parse_cdd(text: &str, file_name: &str) -> Result<CddDb, String> {
    if text.len() > 20 * 1024 * 1024 {
        return Err("CDD 文件超过 20 MiB 上限".into());
    }
    let mut db = CddDb {
        file_name: file_name.to_string(),
        ..Default::default()
    };

    let req_attr = uns_attr_for(text, "Request CAN-ID");
    let res_attr = uns_attr_for(text, "Response CAN-ID");
    if let Some(id) = req_attr {
        db.request_can_id = uns_value(text, &id);
    }
    if let Some(id) = res_attr {
        db.response_can_id = uns_value(text, &id);
    }

    let mut protos: HashMap<String, Proto> = HashMap::new();
    for (open, body) in elements(text, "PROTOCOLSERVICE") {
        let Some(id) = attr(open, "id") else { continue };
        let Some((sid_hex, name)) = proto_name(body) else {
            continue;
        };
        let fallback_sid = u8::from_str_radix(&sid_hex, 16).unwrap_or(0);
        let req_sid = component_sid(body, "REQ").unwrap_or(fallback_sid);
        let pos_sid = component_sid(body, "POS");
        let param_type = if has_attr_value(body, "spec", "id") {
            ParamType::Did
        } else if has_other_staticcomp(body) {
            ParamType::Sub
        } else {
            ParamType::None
        };
        protos.insert(
            id,
            Proto {
                name,
                req_sid,
                pos_sid,
                param_type,
            },
        );
    }

    let mut templates: HashMap<String, String> = HashMap::new();
    for (open, _) in elements(text, "DCLSRVTMPL") {
        if let (Some(id), Some(tmpl)) = (attr(open, "id"), attr(open, "tmplref")) {
            templates.insert(id, tmpl);
        }
    }

    for (_, body) in elements(text, "DIAGINST") {
        let mut static_values = Vec::new();
        for (open, _) in elements(body, "STATICVALUE") {
            if let Some(v) = attr(open, "v").and_then(|v| v.parse::<u64>().ok()) {
                static_values.push(v);
            }
        }

        for (open, sbody) in elements(body, "SERVICE") {
            let Some(tmplref) = attr(open, "tmplref") else {
                continue;
            };
            let Some(proto_id) = templates.get(&tmplref) else {
                continue;
            };
            let Some(proto) = protos.get(proto_id) else {
                continue;
            };

            let short = element_text(sbody, "SHORTCUTNAME")
                .or_else(|| element_text(sbody, "NAME"))
                .unwrap_or_default();
            let service_name = if short.trim().is_empty() {
                proto.name.clone()
            } else {
                short.trim().to_string()
            };

            let param = match proto.param_type {
                ParamType::Sub | ParamType::Did => static_values.first().copied(),
                ParamType::None => None,
            };

            let mut param_bytes: Vec<u8> = Vec::new();
            if let Some(p) = param {
                match proto.param_type {
                    ParamType::Sub => param_bytes.push(p as u8),
                    ParamType::Did => {
                        param_bytes.push((p >> 8) as u8);
                        param_bytes.push(p as u8);
                    }
                    ParamType::None => {}
                }
            }

            let req_key = key_with(proto.req_sid, &param_bytes);
            db.services.insert(
                req_key,
                CddService {
                    name: format!("{service_name}::req"),
                    service: service_name.clone(),
                    sid: proto.req_sid,
                    param_type: proto.param_type,
                },
            );
            if let Some(pos_sid) = proto.pos_sid {
                let pos_key = key_with(pos_sid, &param_bytes);
                db.services.insert(
                    pos_key,
                    CddService {
                        name: format!("{service_name}::pos"),
                        service: service_name.clone(),
                        sid: pos_sid,
                        param_type: proto.param_type,
                    },
                );
            }
        }
    }
    db.service_count = db.services.len();
    if db.service_count == 0 && !db.active() {
        return Err("CDD 文件中未解析到 Request/Response CAN-ID 或诊断服务定义".into());
    }
    Ok(db)
}

struct Proto {
    name: String,
    req_sid: u8,
    pos_sid: Option<u8>,
    param_type: ParamType,
}

fn key_with(sid: u8, param: &[u8]) -> String {
    let mut bytes = vec![sid];
    bytes.extend_from_slice(param);
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn uns_attr_for(text: &str, name: &str) -> Option<String> {
    for (open, body) in elements(text, "UNSDEF") {
        if element_text(body, "NAME").as_deref().map(str::trim) == Some(name) {
            return attr(open, "id");
        }
    }
    None
}

fn uns_value(text: &str, attr_id: &str) -> Option<u32> {
    for (open, _) in elements(text, "UNS") {
        if attr(open, "attrref").as_deref() == Some(attr_id) {
            return attr(open, "v").and_then(|v| v.parse().ok());
        }
    }
    None
}

fn proto_name(body: &str) -> Option<(String, String)> {
    let text = element_text(body, "NAME")?;
    let text = text.trim();
    let open = text.find("($")?;
    let close = text[open..].find(')')? + open;
    let sid = text[open + 2..close].trim().to_string();
    let name = text[close + 1..].trim().to_string();
    Some((sid, name))
}

fn component_sid(body: &str, tag: &str) -> Option<u8> {
    let open = body.find(&format!("<{tag}"))?;
    let seg = &body[open..];
    let end = seg.find(&format!("</{tag}>")).unwrap_or(seg.len());
    let seg = &seg[..end];
    let spec_open = find_attr(seg, "spec", "sid")?;
    let after = &seg[spec_open..];
    let v_open = find_attr(after, "v", "")?;
    let quote = after.as_bytes()[v_open];
    let start = v_open + 1;
    let end = after[start..].find(quote as char)? + start;
    after[start..end].parse().ok()
}

fn has_attr_value(body: &str, name: &str, value: &str) -> bool {
    find_attr(body, name, value).is_some()
}

fn has_other_staticcomp(body: &str) -> bool {
    for (open, _) in elements(body, "STATICCOMP") {
        if let Some(spec) = attr(open, "spec")
            && spec != "sid"
            && spec != "id"
        {
            return true;
        }
    }
    false
}

fn element_text(text: &str, tag: &str) -> Option<String> {
    elements(text, tag).into_iter().find_map(|(_, body)| {
        let inner = elements(body, "TUV")
            .into_iter()
            .next()
            .map(|(_, b)| b)
            .unwrap_or(body);
        let trimmed = inner.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(decode_entities(trimmed))
        }
    })
}

fn elements<'a>(text: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let prefix = format!("<{tag}");
    let close = format!("</{tag}>");
    while let Some(rel) = text[pos..].find(&prefix) {
        let start = pos + rel;
        let after = &text[start + prefix.len()..];
        let boundary_ok = after
            .chars()
            .next()
            .map(|c| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(false);
        if !boundary_ok {
            pos = start + prefix.len();
            continue;
        }
        let Some(open_end_rel) = text[start..].find('>') else {
            break;
        };
        let open_end = start + open_end_rel;
        let open_tag = &text[start..=open_end];
        if open_tag.ends_with("/>") {
            out.push((open_tag, ""));
            pos = open_end + 1;
            continue;
        }
        let Some(body_rel) = text[open_end + 1..].find(&close) else {
            break;
        };
        let body_start = open_end + 1;
        let body_end = body_start + body_rel;
        out.push((open_tag, &text[body_start..body_end]));
        pos = body_end + close.len();
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = tag[from..].find(name) {
        let i = from + rel;
        let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'<';
        let mut j = i + name.len();
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if prev_ok && bytes.get(j) == Some(&b'=') {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if let Some(&q) = bytes.get(j)
                && (q == b'\'' || q == b'"')
            {
                let start = j + 1;
                if let Some(end_rel) = tag[start..].find(q as char) {
                    return Some(tag[start..start + end_rel].to_string());
                }
            }
        }
        from = i + name.len();
        if from >= tag.len() {
            break;
        }
    }
    None
}

fn find_attr(text: &str, name: &str, value: &str) -> Option<usize> {
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(name) {
        let i = from + rel;
        let mut j = i + name.len();
        let bytes = text.as_bytes();
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) == Some(&b'=') {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if let Some(&q) = bytes.get(j)
                && (q == b'\'' || q == b'"')
            {
                let start = j + 1;
                if let Some(end_rel) = text[start..].find(q as char) {
                    let got = &text[start..start + end_rel];
                    if value.is_empty() || got == value {
                        return Some(j);
                    }
                }
            }
        }
        from = i + name.len();
        if from >= text.len() {
            break;
        }
    }
    None
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CDD: &str = r#"<?xml version="1.0"?>
<CDD>
 <UNSDEF id='canreq'><NAME><TUV>Request CAN-ID</TUV></NAME></UNSDEF>
 <UNSDEF id='canres'><NAME><TUV>Response CAN-ID</TUV></NAME></UNSDEF>
 <UNS attrref='canreq' v='2016'/>
 <UNS attrref='canres' v='2024'/>
 <PROTOCOLSERVICE id='p1'>
   <NAME><TUV>($10) DiagnosticSessionControl</TUV></NAME>
   <REQ><CONSTCOMP spec='sid' v='16'/></REQ>
   <POS><CONSTCOMP spec='sid' v='80'/></POS>
   <STATICCOMP spec='sub'/>
 </PROTOCOLSERVICE>
 <PROTOCOLSERVICE id='p2'>
   <NAME><TUV>($22) ReadDataByIdentifier</TUV></NAME>
   <REQ><CONSTCOMP spec='sid' v='34'/></REQ>
   <POS><CONSTCOMP spec='sid' v='98'/></POS>
   <STATICCOMP spec='id'/>
 </PROTOCOLSERVICE>
 <DCLSRVTMPL id='t1' tmplref='p1'/>
 <DCLSRVTMPL id='t2' tmplref='p2'/>
 <DIAGINST id='i1'>
   <STATICVALUE v='1'/>
   <SERVICE id='s1' tmplref='t1'><SHORTCUTNAME><TUV>Session_Default</TUV></SHORTCUTNAME></SERVICE>
 </DIAGINST>
 <DIAGINST id='i2'>
   <STATICVALUE v='61840'/>
   <SERVICE id='s2' tmplref='t2'><SHORTCUTNAME><TUV>Read_VIN</TUV></SHORTCUTNAME></SERVICE>
 </DIAGINST>
</CDD>"#;

    #[test]
    fn parses_cdd_ids_and_annotates_services_and_nrc() {
        let db = parse_cdd(CDD, "test.cdd").unwrap();
        assert_eq!(db.request_can_id, Some(0x7E0));
        assert_eq!(db.response_can_id, Some(0x7E8));
        assert!(db.active());
        assert_eq!(db.service_count, 4);

        let (name, service, did) = db.annotate(UdsType::Req, &[0x22, 0xF1, 0x90]);
        assert_eq!(name, "Read_VIN::req");
        assert_eq!(service, "Read_VIN");
        assert_eq!(did, "22 F1 90");

        let (name, _, did) = db.annotate(UdsType::Pos, &[0x62, 0xF1, 0x90, 0x31]);
        assert_eq!(name, "Read_VIN::pos");
        assert_eq!(did, "62 F1 90");

        let (name, service, diag) = db.annotate(UdsType::Neg, &[0x7F, 0x22, 0x31]);
        assert_eq!(name, "Read_VIN::neg(requestOutOfRange)");
        assert_eq!(service, "Read_VIN");
        assert_eq!(diag, "7F 22 31");
    }
}
