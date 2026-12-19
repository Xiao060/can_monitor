pub mod blf;
pub mod cdd;
pub mod diag;
pub mod offline;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use can_monitor_core::{CanFrame, FrameDirection};

pub use cdd::{CddDb, CddSummaryDto, parse_cdd};
pub use offline::{
    OfflineLogMetaDto, OfflineLogStore, OfflineSearchResultDto, OfflineSort, OfflineSortCol,
};

const ZLOG_MAGIC: &[u8; 8] = b"ZQLG0001";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Blf,
    Asc,
    Csv,
    Zlog,
}

impl LogFormat {
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("blf") => Self::Blf,
            Some("csv") => Self::Csv,
            Some("zlog") => Self::Zlog,
            _ => Self::Asc,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Blf => "blf",
            Self::Asc => "asc",
            Self::Csv => "csv",
            Self::Zlog => "zlog",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStatusDto {
    pub active: bool,
    pub path: Option<String>,
    pub format: Option<LogFormat>,
    pub frames_written: u64,
    pub dropped_frames: u64,
    pub bytes_written: u64,
    pub last_error: Option<String>,
}

fn len_to_dlc_hex(len: u8) -> char {
    match len {
        0..=8 => (b'0' + len) as char,
        12 => '9',
        16 => 'a',
        20 => 'b',
        24 => 'c',
        32 => 'd',
        48 => 'e',
        64 => 'f',
        _ => '8',
    }
}

fn format_hex_spaced(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 3);
    for (i, b) in data.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02X}");
    }
    s
}

fn write_header<W: Write>(w: &mut W, format: LogFormat) -> std::io::Result<u64> {
    match format {
        LogFormat::Asc => {
            let hdr = "date Sat Dec 13 00:00:00 2026\nbase hex  timestamps absolute\ninternal events logged\n// CAN Monitor\n";
            w.write_all(hdr.as_bytes())?;
            Ok(hdr.len() as u64)
        }
        LogFormat::Csv => {
            let hdr = "timestamp_s,channel,direction,id_hex,is_ext,is_fd,is_brs,is_rtr,len,data_hex\n";
            w.write_all(hdr.as_bytes())?;
            Ok(hdr.len() as u64)
        }
        LogFormat::Zlog => {
            w.write_all(ZLOG_MAGIC)?;
            Ok(ZLOG_MAGIC.len() as u64)
        }
        LogFormat::Blf => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "暂不支持直接写出 .blf 格式，请使用 .asc / .csv / .zlog",
        )),
    }
}

pub fn write_frame<W: Write>(
    w: &mut W,
    format: LogFormat,
    frame: &CanFrame,
    base_ts_us: u64,
) -> std::io::Result<u64> {
    let rel_us = frame.timestamp_us.saturating_sub(base_ts_us);
    let ts_s = rel_us as f64 / 1_000_000.0;
    let payload = frame.payload();
    match format {
        LogFormat::Asc => {
            let ch1 = frame.channel + 1;
            let dir = match frame.direction {
                FrameDirection::Rx => "Rx",
                FrameDirection::Tx => "Tx",
            };
            let ext_suffix = if frame.is_extended { "x" } else { "" };
            let hex = format_hex_spaced(payload);
            let line = if frame.is_fd {
                format!(
                    "{ts_s:10.6} CANFD {ch1} {dir} {:X}{ext_suffix} {} 0 {} {} {hex} 0 0 0 0 0 0 0 0\n",
                    frame.id,
                    u8::from(frame.is_brs),
                    len_to_dlc_hex(frame.len),
                    frame.len,
                )
            } else {
                let kind = if frame.is_remote { "r" } else { "d" };
                format!(
                    "{ts_s:10.6} {ch1} {:X}{ext_suffix} {dir} {kind} {} {hex}\n",
                    frame.id, frame.len,
                )
            };
            w.write_all(line.as_bytes())?;
            Ok(line.len() as u64)
        }
        LogFormat::Csv => {
            let dir = match frame.direction {
                FrameDirection::Rx => "RX",
                FrameDirection::Tx => "TX",
            };
            let hex = format_hex_spaced(payload);
            let line = format!(
                "{ts_s:.6},{},{dir},0x{:X},{},{},{},{},{},{hex}\n",
                frame.channel,
                frame.id,
                u8::from(frame.is_extended),
                u8::from(frame.is_fd),
                u8::from(frame.is_brs),
                u8::from(frame.is_remote),
                frame.len,
            );
            w.write_all(line.as_bytes())?;
            Ok(line.len() as u64)
        }
        LogFormat::Zlog => {
            let flags = u8::from(frame.is_extended)
                | (u8::from(frame.is_remote) << 1)
                | (u8::from(frame.is_fd) << 2)
                | (u8::from(frame.is_brs) << 3)
                | (u8::from(frame.direction == FrameDirection::Tx) << 4);
            let mut hdr = [0u8; 15];
            hdr[0..8].copy_from_slice(&rel_us.to_le_bytes());
            hdr[8..12].copy_from_slice(&frame.id.to_le_bytes());
            hdr[12] = frame.channel;
            hdr[13] = flags;
            hdr[14] = frame.len;
            w.write_all(&hdr)?;
            w.write_all(payload)?;
            Ok((15 + payload.len()) as u64)
        }
        LogFormat::Blf => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "暂不支持直接写出 .blf 格式，请使用 .asc / .csv / .zlog",
        )),
    }
}

/// Non-blocking streaming log recorder backed by a dedicated writer thread.
pub struct StreamRecorder {
    tx: Option<SyncSender<CanFrame>>,
    handle: Option<JoinHandle<()>>,
    path: PathBuf,
    format: LogFormat,
    active: Arc<AtomicBool>,
    frames_written: Arc<AtomicU64>,
    dropped_frames: Arc<AtomicU64>,
    bytes_written: Arc<AtomicU64>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl StreamRecorder {
    pub fn start(path: PathBuf, format: LogFormat) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        let file = File::create(&path).map_err(|e| format!("创建录制文件失败: {e}"))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let hdr_bytes = write_header(&mut writer, format).map_err(|e| format!("写入文件头失败: {e}"))?;

        let (tx, rx) = mpsc::sync_channel::<CanFrame>(100_000);
        let active = Arc::new(AtomicBool::new(true));
        let frames_written = Arc::new(AtomicU64::new(0));
        let dropped_frames = Arc::new(AtomicU64::new(0));
        let bytes_written = Arc::new(AtomicU64::new(hdr_bytes));
        let last_error = Arc::new(Mutex::new(None));

        let active_w = Arc::clone(&active);
        let frames_w = Arc::clone(&frames_written);
        let bytes_w = Arc::clone(&bytes_written);
        let err_w = Arc::clone(&last_error);

        let handle = thread::spawn(move || {
            let mut base_ts: Option<u64> = None;
            let mut since_flush = 0u32;
            while let Ok(frame) = rx.recv() {
                let base = *base_ts.get_or_insert(frame.timestamp_us);
                match write_frame(&mut writer, format, &frame, base) {
                    Ok(n) => {
                        frames_w.fetch_add(1, Ordering::Relaxed);
                        bytes_w.fetch_add(n, Ordering::Relaxed);
                        since_flush += 1;
                        if since_flush >= 256 {
                            let _ = writer.flush();
                            since_flush = 0;
                        }
                    }
                    Err(e) => {
                        *err_w.lock().unwrap() = Some(format!("写入磁盘失败: {e}"));
                        break;
                    }
                }
            }
            let _ = writer.flush();
            active_w.store(false, Ordering::Release);
        });

        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
            path,
            format,
            active,
            frames_written,
            dropped_frames,
            bytes_written,
            last_error,
        })
    }

    pub fn try_record(&self, frame: CanFrame) {
        if let Some(tx) = &self.tx {
            if let Err(TrySendError::Full(_)) = tx.try_send(frame) {
                self.dropped_frames.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn stop(&mut self) -> RecorderStatusDto {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.active.store(false, Ordering::Release);
        self.status()
    }

    pub fn status(&self) -> RecorderStatusDto {
        RecorderStatusDto {
            active: self.active.load(Ordering::Acquire),
            path: Some(self.path.to_string_lossy().to_string()),
            format: Some(self.format),
            frames_written: self.frames_written.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            bytes_written: self.bytes_written.load(Ordering::Relaxed),
            last_error: self.last_error.lock().unwrap().clone(),
        }
    }
}

impl Drop for StreamRecorder {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportTraceResult {
    pub path: String,
    pub format: LogFormat,
    pub frames_written: u64,
    pub bytes_written: u64,
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Exports a snapshot of CAN/CAN-FD frames to `.asc`, `.csv`, or `.zlog`.
/// When `format == LogFormat::Csv` and `csv_dbc_notes` is `Some`, appends an extra `dbc_decoded`
/// column while remaining fully compatible with `load_log_file`.
pub fn export_frames_to_file(
    path: &Path,
    format: LogFormat,
    frames: &[CanFrame],
    csv_dbc_notes: Option<&[String]>,
) -> Result<ExportTraceResult, String> {
    if format == LogFormat::Blf {
        return Err("暂不支持直接导出为 .blf 格式，请选择 .asc / .csv / .zlog".into());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败: {e}"))?;
    }
    let file = File::create(path).map_err(|e| format!("创建导出文件失败: {e}"))?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let base_ts_us = frames.first().map(|f| f.timestamp_us).unwrap_or(0);

    let mut bytes_written = 0u64;
    if format == LogFormat::Csv
        && let Some(notes) = csv_dbc_notes
    {
        let hdr = "timestamp_s,channel,direction,id_hex,is_ext,is_fd,is_brs,is_rtr,len,data_hex,dbc_decoded\n";
        writer
            .write_all(hdr.as_bytes())
            .map_err(|e| format!("写入 CSV 表头失败: {e}"))?;
        bytes_written += hdr.len() as u64;
        for (i, frame) in frames.iter().enumerate() {
            let rel_us = frame.timestamp_us.saturating_sub(base_ts_us);
            let ts_s = rel_us as f64 / 1_000_000.0;
            let dir = match frame.direction {
                FrameDirection::Rx => "RX",
                FrameDirection::Tx => "TX",
            };
            let hex = format_hex_spaced(frame.payload());
            let note = notes.get(i).map(String::as_str).unwrap_or("");
            let line = format!(
                "{ts_s:.6},{},{dir},0x{:X},{},{},{},{},{},{hex},{}\n",
                frame.channel,
                frame.id,
                u8::from(frame.is_extended),
                u8::from(frame.is_fd),
                u8::from(frame.is_brs),
                u8::from(frame.is_remote),
                frame.len,
                csv_escape(note),
            );
            writer
                .write_all(line.as_bytes())
                .map_err(|e| format!("写入 CSV 行失败: {e}"))?;
            bytes_written += line.len() as u64;
        }
    } else {
        bytes_written +=
            write_header(&mut writer, format).map_err(|e| format!("写入日志头失败: {e}"))?;
        for frame in frames {
            bytes_written += write_frame(&mut writer, format, frame, base_ts_us)
                .map_err(|e| format!("写入报文失败: {e}"))?;
        }
    }
    writer
        .flush()
        .map_err(|e| format!("刷新导出文件失败: {e}"))?;

    Ok(ExportTraceResult {
        path: path.to_string_lossy().into_owned(),
        format,
        frames_written: frames.len() as u64,
        bytes_written,
    })
}

/// Loads frames from `.blf`, `.asc`, `.csv`, or `.zlog` file for offline inspection / CLI analysis.
pub fn load_log_file(path: &Path) -> Result<(LogFormat, Vec<CanFrame>), String> {
    let format = LogFormat::from_path(path);
    match format {
        LogFormat::Blf => {
            let cancel = AtomicBool::new(false);
            let store = OfflineLogStore::load_file(path, &mut |_| {}, &cancel)?;
            Ok((format, store.collect_frames(None)))
        }
        LogFormat::Zlog => {
            let mut file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
            parse_zlog(&mut file).map(|frames| (format, frames))
        }
        LogFormat::Csv => {
            let file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
            parse_csv(BufReader::new(file)).map(|frames| (format, frames))
        }
        LogFormat::Asc => {
            let file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
            parse_asc(BufReader::new(file)).map(|frames| (format, frames))
        }
    }
}

pub fn load_log_from_text(filename: &str, content: &str) -> Result<(LogFormat, Vec<CanFrame>), String> {
    let format = LogFormat::from_path(Path::new(filename));
    match format {
        LogFormat::Csv => parse_csv(content.as_bytes()).map(|f| (format, f)),
        LogFormat::Asc => parse_asc(content.as_bytes()).map(|f| (format, f)),
        LogFormat::Zlog | LogFormat::Blf => Err("二进制 .blf / .zlog 文件请通过路径加载".into()),
    }
}

fn parse_zlog<R: Read>(r: &mut R) -> Result<Vec<CanFrame>, String> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic).map_err(|e| format!("读取 .zlog 头失败: {e}"))?;
    if &magic != ZLOG_MAGIC {
        return Err("无效的 .zlog 文件魔数".into());
    }
    let mut frames = Vec::new();
    let mut hdr = [0u8; 15];
    loop {
        match r.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("读取 .zlog 失败: {e}")),
        }
        let ts_us = u64::from_le_bytes(hdr[0..8].try_into().unwrap());
        let id = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        let channel = hdr[12].min(7);
        let flags = hdr[13];
        let len = hdr[14].min(64);
        let mut data = [0u8; 64];
        r.read_exact(&mut data[..len as usize])
            .map_err(|e| format!("读取 .zlog 数据失败: {e}"))?;
        frames.push(CanFrame {
            timestamp_us: ts_us,
            id,
            channel,
            len,
            is_extended: (flags & 1) != 0,
            is_remote: (flags & 2) != 0,
            is_fd: (flags & 4) != 0,
            is_brs: (flags & 8) != 0,
            single_shot: false,
            direction: if (flags & 16) != 0 {
                FrameDirection::Tx
            } else {
                FrameDirection::Rx
            },
            data,
        });
    }
    Ok(frames)
}

fn parse_csv<R: BufRead>(reader: R) -> Result<Vec<CanFrame>, String> {
    let mut frames = Vec::new();
    for line_res in reader.lines() {
        let line = line_res.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("timestamp") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').collect();
        if cols.len() < 10 {
            continue;
        }
        let ts_s: f64 = match cols[0].trim().parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        let channel: u8 = cols[1].trim().parse().unwrap_or(0).min(7);
        let direction = if cols[2].trim().eq_ignore_ascii_case("tx") {
            FrameDirection::Tx
        } else {
            FrameDirection::Rx
        };
        let id_str = cols[3].trim().trim_start_matches("0x").trim_start_matches("0X");
        let Ok(id) = u32::from_str_radix(id_str, 16) else {
            continue;
        };
        let is_extended = cols[4].trim() == "1" || cols[4].trim().eq_ignore_ascii_case("true");
        let is_fd = cols[5].trim() == "1" || cols[5].trim().eq_ignore_ascii_case("true");
        let is_brs = cols[6].trim() == "1" || cols[6].trim().eq_ignore_ascii_case("true");
        let is_remote = cols[7].trim() == "1" || cols[7].trim().eq_ignore_ascii_case("true");
        let len: u8 = cols[8].trim().parse().unwrap_or(0).min(64);
        let mut data = [0u8; 64];
        for (idx, tok) in cols[9].split_whitespace().take(len as usize).enumerate() {
            if let Ok(b) = u8::from_str_radix(tok, 16) {
                data[idx] = b;
            }
        }
        frames.push(CanFrame {
            timestamp_us: (ts_s.max(0.0) * 1_000_000.0).round() as u64,
            id,
            channel,
            len,
            is_extended,
            is_remote,
            is_fd,
            is_brs,
            single_shot: false,
            direction,
            data,
        });
    }
    Ok(frames)
}

fn parse_asc<R: BufRead>(reader: R) -> Result<Vec<CanFrame>, String> {
    let mut frames = Vec::new();
    for line_res in reader.lines() {
        let line = line_res.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with("date")
            || trimmed.starts_with("base")
            || trimmed.starts_with("internal")
            || trimmed.starts_with("Begin")
            || trimmed.starts_with("End")
        {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 6 {
            continue;
        }
        let Ok(ts_s) = tokens[0].parse::<f64>() else {
            continue;
        };
        let ts_us = (ts_s.max(0.0) * 1_000_000.0).round() as u64;

        if tokens[1].eq_ignore_ascii_case("CANFD") && tokens.len() >= 9 {
            // <ts> CANFD <ch> <Rx|Tx> <id[x]> [sym] <brs> <esi> <dlc_hex> <data_len> <bytes...>
            let ch = tokens[2].parse::<u8>().unwrap_or(1).saturating_sub(1).min(7);
            let dir = if tokens[3].eq_ignore_ascii_case("tx") {
                FrameDirection::Tx
            } else {
                FrameDirection::Rx
            };
            let id_tok = tokens[4];
            let is_extended = id_tok.ends_with('x') || id_tok.ends_with('X');
            let Ok(id) = u32::from_str_radix(id_tok.trim_end_matches(['x', 'X']), 16) else {
                continue;
            };
            // Some Vector ASC files insert an optional symbolic name before BRS (0/1).
            let mut idx = 5;
            if idx + 4 < tokens.len() && tokens[idx] != "0" && tokens[idx] != "1" {
                idx += 1;
            }
            if idx + 4 > tokens.len() {
                continue;
            }
            let is_brs = tokens[idx] == "1";
            // tokens[idx+1] = esi, tokens[idx+2] = dlc_code, tokens[idx+3] = data_len
            let data_len: u8 = tokens[idx + 3].parse().unwrap_or(0).min(64);
            let mut data = [0u8; 64];
            let data_start = idx + 4;
            for i in 0..data_len as usize {
                if let Some(tok) = tokens.get(data_start + i)
                    && let Ok(b) = u8::from_str_radix(tok, 16)
                {
                    data[i] = b;
                }
            }
            frames.push(CanFrame {
                timestamp_us: ts_us,
                id,
                channel: ch,
                len: data_len,
                is_extended,
                is_remote: false,
                is_fd: true,
                is_brs,
                single_shot: false,
                direction: dir,
                data,
            });
        } else {
            // Classic CAN: <ts> <ch> <id[x]> <Rx|Tx> <d|r> <len> <bytes...>
            let Ok(ch_num) = tokens[1].parse::<u8>() else {
                continue;
            };
            let ch = ch_num.saturating_sub(1).min(7);
            let id_tok = tokens[2];
            let is_extended = id_tok.ends_with('x') || id_tok.ends_with('X');
            let Ok(id) = u32::from_str_radix(id_tok.trim_end_matches(['x', 'X']), 16) else {
                continue;
            };
            let dir = if tokens[3].eq_ignore_ascii_case("tx") {
                FrameDirection::Tx
            } else {
                FrameDirection::Rx
            };
            let is_remote = tokens[4].eq_ignore_ascii_case("r");
            let len: u8 = tokens[5].parse().unwrap_or(0).min(8);
            let mut data = [0u8; 64];
            if !is_remote {
                for i in 0..len as usize {
                    if let Some(tok) = tokens.get(6 + i)
                        && let Ok(b) = u8::from_str_radix(tok, 16)
                    {
                        data[i] = b;
                    }
                }
            }
            frames.push(CanFrame {
                timestamp_us: ts_us,
                id,
                channel: ch,
                len,
                is_extended,
                is_remote,
                is_fd: false,
                is_brs: false,
                single_shot: false,
                direction: dir,
                data,
            });
        }
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_csv_zlog_roundtrip_can_and_canfd() {
        let mut f1 = CanFrame::new(0, 0x123, &[0x11, 0x22, 0x33, 0x44]).unwrap();
        f1.timestamp_us = 100_000;
        f1.direction = FrameDirection::Rx;

        let mut f2 = CanFrame::new(1, 0x18FE_F100, &[0xAB; 64]).unwrap();
        f2.timestamp_us = 250_500;
        f2.is_extended = true;
        f2.is_fd = true;
        f2.is_brs = true;
        f2.direction = FrameDirection::Tx;

        for fmt in [LogFormat::Asc, LogFormat::Csv, LogFormat::Zlog] {
            let mut buf = Vec::new();
            write_header(&mut buf, fmt).unwrap();
            write_frame(&mut buf, fmt, &f1, 100_000).unwrap();
            write_frame(&mut buf, fmt, &f2, 100_000).unwrap();

            let parsed = match fmt {
                LogFormat::Asc => parse_asc(&buf[..]).unwrap(),
                LogFormat::Csv => parse_csv(&buf[..]).unwrap(),
                LogFormat::Zlog => parse_zlog(&mut &buf[..]).unwrap(),
                LogFormat::Blf => unreachable!(),
            };
            assert_eq!(parsed.len(), 2, "failed len for {fmt:?}");
            assert_eq!(parsed[0].id, 0x123);
            assert_eq!(parsed[0].channel, 0);
            assert_eq!(parsed[0].payload(), &[0x11, 0x22, 0x33, 0x44]);
            assert_eq!(parsed[1].id, 0x18FE_F100);
            assert_eq!(parsed[1].channel, 1);
            assert!(parsed[1].is_extended);
            assert!(parsed[1].is_fd);
            assert!(parsed[1].is_brs);
            assert_eq!(parsed[1].direction, FrameDirection::Tx);
            assert_eq!(parsed[1].payload(), &[0xAB; 64]);
            assert_eq!(parsed[1].timestamp_us, 150_500);
        }
    }

    #[test]
    fn export_frames_to_file_supports_asc_csv_dbc_and_zlog() {
        let mut f1 = CanFrame::new(0, 0x100, &[0x01, 0x02, 0x03, 0x04]).unwrap();
        f1.timestamp_us = 500_000;
        let mut f2 = CanFrame::new(1, 0x200, &[0xAA; 16]).unwrap();
        f2.timestamp_us = 625_000;
        f2.is_fd = true;
        f2.is_brs = true;
        f2.direction = FrameDirection::Tx;
        let frames = vec![f1, f2];

        let dir = std::env::temp_dir().join(format!("can_monitor_export_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        // CSV with DBC decoded column must still roundtrip via load_log_file
        let csv_path = dir.join("trace.csv");
        let notes = vec![
            "MotorState: Speed=1500 rpm, Temp=42 C".to_string(),
            String::new(),
        ];
        let res = export_frames_to_file(&csv_path, LogFormat::Csv, &frames, Some(&notes)).unwrap();
        assert_eq!(res.frames_written, 2);
        let csv_text = fs::read_to_string(&csv_path).unwrap();
        assert!(csv_text.contains("\"MotorState: Speed=1500 rpm, Temp=42 C\""));
        let (fmt, loaded) = load_log_file(&csv_path).unwrap();
        assert_eq!(fmt, LogFormat::Csv);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].payload(), &[0xAA; 16]);

        // ASC & ZLOG
        for (name, fmt) in [("trace.asc", LogFormat::Asc), ("trace.zlog", LogFormat::Zlog)] {
            let p = dir.join(name);
            let r = export_frames_to_file(&p, fmt, &frames, None).unwrap();
            assert_eq!(r.frames_written, 2);
            let (_, loaded) = load_log_file(&p).unwrap();
            assert_eq!(loaded.len(), 2);
            assert_eq!(loaded[0].id, 0x100);
            assert_eq!(loaded[1].id, 0x200);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
