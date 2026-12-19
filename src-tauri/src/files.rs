use std::path::PathBuf;

use encoding_rs::{GB18030, UTF_16BE, UTF_16LE};
use rfd::AsyncFileDialog;

/// Automatically decodes bytes from `.dbc` / `.eds` / `.dcf` / `.json` / `.asc` / `.csv`:
/// - UTF-8 BOM (`EF BB BF`) -> UTF-8
/// - UTF-16LE / UTF-16BE BOM -> UTF-16
/// - Valid UTF-8 -> UTF-8 (fast path)
/// - Otherwise -> GB18030 (exact superset of GBK / GB2312 used by Windows CANdb++ / ZCANPRO)
pub fn decode_text_smart(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        if let Ok(s) = std::str::from_utf8(rest) {
            return (s.to_owned(), "UTF-8-BOM");
        }
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(rest);
        return (cow.into_owned(), "UTF-16LE");
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(rest);
        return (cow.into_owned(), "UTF-16BE");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_owned(), "UTF-8");
    }
    let (cow, _, _) = GB18030.decode(bytes);
    (cow.into_owned(), "GB18030/GBK")
}

pub fn read_text_file_smart(path: &std::path::Path) -> Result<(String, &'static str), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取文件失败 ({}): {e}", path.display()))?;
    Ok(decode_text_smart(&bytes))
}

pub async fn pick_open_file(title: &str, filter_name: &str, exts: &[&str]) -> Option<PathBuf> {
    AsyncFileDialog::new()
        .set_title(title)
        .add_filter(filter_name, exts)
        .add_filter("所有文件", &["*"])
        .pick_file()
        .await
        .map(|h| h.path().to_path_buf())
}

pub async fn pick_save_file(
    title: &str,
    default_name: &str,
    filter_name: &str,
    exts: &[&str],
) -> Option<PathBuf> {
    AsyncFileDialog::new()
        .set_title(title)
        .set_file_name(default_name)
        .add_filter(filter_name, exts)
        .save_file()
        .await
        .map(|h| h.path().to_path_buf())
}

/// Minimal standard Base64 decoder for canvas PNG data URLs (`data:image/png;base64,...`).
pub fn decode_data_url_base64(data_url: &str) -> Result<Vec<u8>, String> {
    let b64 = data_url
        .split_once(",")
        .map(|(_, rhs)| rhs)
        .unwrap_or(data_url);
    let mut out = Vec::with_capacity((b64.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for byte in b64.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return Err("无效的 Base64 PNG 数据".into()),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    if out.is_empty() {
        return Err("PNG 图像数据为空".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_monitor_dbc::DbcManager;

    #[test]
    fn gbk_dbc_comments_and_enums_decode_cleanly() {
        let utf8_dbc = r#"VERSION ""
BU_: VCU MCU
BO_ 256 VCU_Drive: 8 VCU
 SG_ MotorSpeed : 0|16@1+ (1,0) [0|10000] "rpm" MCU
 SG_ WorkMode : 16|4@1+ (1,0) [0|7] "" MCU
CM_ BO_ 256 "整车驱动控制报文";
CM_ SG_ 256 MotorSpeed "电机目标转速";
VAL_ 256 WorkMode 0 "待机" 1 "驱动" 2 "能量回收" ;
"#;
        let (gbk_bytes, _, had_errors) = GB18030.encode(utf8_dbc);
        assert!(!had_errors);
        assert!(std::str::from_utf8(&gbk_bytes).is_err(), "GBK bytes must not be valid UTF-8");

        let (decoded, enc) = decode_text_smart(&gbk_bytes);
        assert_eq!(enc, "GB18030/GBK");
        assert!(decoded.contains("整车驱动控制报文"));
        assert!(decoded.contains("电机目标转速"));

        let mut mgr = DbcManager::new();
        let db = mgr.add_dbc("gbk_test.dbc".into(), None, &decoded).unwrap();
        assert_eq!(db.messages[0].comment.as_deref(), Some("整车驱动控制报文"));
        assert_eq!(
            db.messages[0].signals[1].value_table.get(&2).map(String::as_str),
            Some("能量回收")
        );
    }

    #[test]
    fn base64_png_decoder_roundtrip() {
        let decoded = decode_data_url_base64("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!(decoded, [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    }
}
