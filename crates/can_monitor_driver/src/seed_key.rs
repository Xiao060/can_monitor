//! Cross-platform UDS 0x27 Seed-Key provider:
//! 1. Built-in simple bit-mask algorithms (`XorMask`, `AddMask`, `BitNotXor`, `SwapXor`)
//! 2. Standard Vector / TSMaster `GenerateKeyEx` / `GenerateKeyExOpt` native `.dll` / `.so` loader
//! 3. Cross-platform external script/command runner (Python / shell / custom binary)

use std::process::Command;

use can_monitor_proto::flash::SeedKeyProviderConfig;
use can_monitor_proto::uds::compute_security_key;

const MAX_KEY_BUF_LEN: usize = 256;

/// Computes the UDS 0x27 security key for `seed` at odd request-seed `security_level` (e.g. 0x01, 0x11).
pub fn resolve_security_key(
    provider: &SeedKeyProviderConfig,
    seed: &[u8],
    security_level: u8,
) -> Result<Vec<u8>, String> {
    if seed.is_empty() {
        return Err("ECU 返回的 Seed 为空".into());
    }
    match provider {
        SeedKeyProviderConfig::Builtin { algo, mask } => {
            Ok(compute_security_key(seed, *algo, *mask))
        }
        SeedKeyProviderConfig::NativeLib {
            lib_path,
            variant,
            options,
        } => {
            let trimmed = lib_path.trim();
            if trimmed.is_empty() {
                return Err("请先选择 GenerateKeyEx 动态库 (.dll / .so)".into());
            }
            invoke_native_generate_key(trimmed, seed, security_level as u32, variant, options)
        }
        SeedKeyProviderConfig::ExternalCommand { command } => {
            invoke_external_command(command, seed, security_level)
        }
    }
}

fn format_vkey_err(code: i32) -> &'static str {
    match code {
        0 => "KGRE_Ok",
        1 => "KGRE_BufferToSmall (Key 缓冲区过小)",
        2 => "KGRE_SecurityLevelInvalid (不支持该安全级别)",
        3 => "KGRE_VariantInvalid (Variant 参数无效)",
        4 => "KGRE_UnspecifiedError (算法内部错误)",
        _ => "未知返回码",
    }
}

#[cfg(target_os = "linux")]
fn invoke_native_generate_key(
    lib_path: &str,
    seed: &[u8],
    security_level: u32,
    variant: &str,
    options: &str,
) -> Result<Vec<u8>, String> {
    use std::ffi::{CStr, CString, c_char};

    type FnGenerateKeyEx = unsafe extern "C" fn(
        *const u8,
        u32,
        u32,
        *const c_char,
        *mut u8,
        u32,
        *mut u32,
    ) -> i32;
    type FnGenerateKeyExOpt = unsafe extern "C" fn(
        *const u8,
        u32,
        u32,
        *const c_char,
        *const c_char,
        *mut u8,
        u32,
        *mut u32,
    ) -> i32;

    let c_path = CString::new(lib_path).map_err(|_| "动态库路径包含非法空字符".to_string())?;
    let c_var = CString::new(variant.trim()).map_err(|_| "Variant 包含非法空字符".to_string())?;
    let c_opt = CString::new(options.trim()).map_err(|_| "Options 包含非法空字符".to_string())?;

    unsafe {
        let handle = libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if handle.is_null() {
            let err_p = libc::dlerror();
            let msg = if err_p.is_null() {
                "unknown dlopen error".to_string()
            } else {
                CStr::from_ptr(err_p).to_string_lossy().into_owned()
            };
            return Err(format!("加载 Seed-Key 共享库失败 ({lib_path}): {msg}"));
        }

        let sym_opt = libc::dlsym(handle, c"GenerateKeyExOpt".as_ptr());
        let sym_std = libc::dlsym(handle, c"GenerateKeyEx".as_ptr());

        let mut key_buf = [0u8; MAX_KEY_BUF_LEN];
        let mut key_len: u32 = 0;

        let res = if (!options.trim().is_empty() && !sym_opt.is_null())
            || (sym_std.is_null() && !sym_opt.is_null())
        {
            let f: FnGenerateKeyExOpt = std::mem::transmute(sym_opt);
            f(
                seed.as_ptr(),
                seed.len() as u32,
                security_level,
                c_var.as_ptr(),
                c_opt.as_ptr(),
                key_buf.as_mut_ptr(),
                key_buf.len() as u32,
                &mut key_len,
            )
        } else if !sym_std.is_null() {
            let f: FnGenerateKeyEx = std::mem::transmute(sym_std);
            f(
                seed.as_ptr(),
                seed.len() as u32,
                security_level,
                c_var.as_ptr(),
                key_buf.as_mut_ptr(),
                key_buf.len() as u32,
                &mut key_len,
            )
        } else {
            let _ = libc::dlclose(handle);
            return Err(format!(
                "共享库 {lib_path} 未导出标准 GenerateKeyEx 或 GenerateKeyExOpt 符号"
            ));
        };

        let _ = libc::dlclose(handle);

        if res != 0 {
            return Err(format!(
                "GenerateKeyEx 返回错误 {res}: {}",
                format_vkey_err(res)
            ));
        }
        let n = (key_len as usize).min(key_buf.len());
        if n == 0 {
            return Err("GenerateKeyEx 返回 Key 长度为 0".into());
        }
        Ok(key_buf[..n].to_vec())
    }
}

#[cfg(windows)]
fn invoke_native_generate_key(
    lib_path: &str,
    seed: &[u8],
    security_level: u32,
    variant: &str,
    options: &str,
) -> Result<Vec<u8>, String> {
    use std::ffi::{CString, c_char, c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
        fn FreeLibrary(h_module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    type FnGenerateKeyEx = unsafe extern "C" fn(
        *const u8,
        u32,
        u32,
        *const c_char,
        *mut u8,
        u32,
        *mut u32,
    ) -> i32;
    type FnGenerateKeyExOpt = unsafe extern "C" fn(
        *const u8,
        u32,
        u32,
        *const c_char,
        *const c_char,
        *mut u8,
        u32,
        *mut u32,
    ) -> i32;

    let mut wide: Vec<u16> = lib_path.encode_utf16().collect();
    wide.push(0);
    let c_var = CString::new(variant.trim()).map_err(|_| "Variant 包含非法空字符".to_string())?;
    let c_opt = CString::new(options.trim()).map_err(|_| "Options 包含非法空字符".to_string())?;

    unsafe {
        let handle = LoadLibraryW(wide.as_ptr());
        if handle.is_null() {
            let err = GetLastError();
            return Err(format!(
                "加载 Seed-Key DLL 失败 ({lib_path}, Win32 错误码 {err}；请确认 DLL 与当前程序同为 64 位)"
            ));
        }

        let sym_opt = GetProcAddress(handle, b"GenerateKeyExOpt\0".as_ptr());
        let sym_std = GetProcAddress(handle, b"GenerateKeyEx\0".as_ptr());

        let mut key_buf = [0u8; MAX_KEY_BUF_LEN];
        let mut key_len: u32 = 0;

        let res = if (!options.trim().is_empty() && !sym_opt.is_null())
            || (sym_std.is_null() && !sym_opt.is_null())
        {
            let f: FnGenerateKeyExOpt = std::mem::transmute(sym_opt);
            f(
                seed.as_ptr(),
                seed.len() as u32,
                security_level,
                c_var.as_ptr(),
                c_opt.as_ptr(),
                key_buf.as_mut_ptr(),
                key_buf.len() as u32,
                &mut key_len,
            )
        } else if !sym_std.is_null() {
            let f: FnGenerateKeyEx = std::mem::transmute(sym_std);
            f(
                seed.as_ptr(),
                seed.len() as u32,
                security_level,
                c_var.as_ptr(),
                key_buf.as_mut_ptr(),
                key_buf.len() as u32,
                &mut key_len,
            )
        } else {
            let _ = FreeLibrary(handle);
            return Err(format!(
                "DLL {lib_path} 未导出标准 GenerateKeyEx 或 GenerateKeyExOpt 符号"
            ));
        };

        let _ = FreeLibrary(handle);

        if res != 0 {
            return Err(format!(
                "GenerateKeyEx 返回错误 {res}: {}",
                format_vkey_err(res)
            ));
        }
        let n = (key_len as usize).min(key_buf.len());
        if n == 0 {
            return Err("GenerateKeyEx 返回 Key 长度为 0".into());
        }
        Ok(key_buf[..n].to_vec())
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn invoke_native_generate_key(
    _lib_path: &str,
    _seed: &[u8],
    _security_level: u32,
    _variant: &str,
    _options: &str,
) -> Result<Vec<u8>, String> {
    Err("当前操作系统暂不支持原生动态库加载，请使用内置算法或外部脚本模式".into())
}

fn split_command_line(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in input.trim().chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                parts.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

pub fn parse_hex_key_output(text: &str) -> Result<Vec<u8>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("外部脚本输出为空，未返回十六进制 Key".into());
    }
    // Use the last non-empty line so scripts may print debug info before the final key line.
    let line = trimmed
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(trimmed);

    let tokens: Vec<&str> = line
        .split(|c: char| c.is_whitespace() || c == ',' || c == '-' || c == ':')
        .filter(|s| !s.is_empty())
        .collect();

    if tokens.len() == 1 {
        let hex = tokens[0]
            .strip_prefix("0x")
            .or_else(|| tokens[0].strip_prefix("0X"))
            .unwrap_or(tokens[0]);
        if hex.len() >= 2 && hex.len() % 2 == 0 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let mut out = Vec::with_capacity(hex.len() / 2);
            for i in (0..hex.len()).step_by(2) {
                let b = u8::from_str_radix(&hex[i..i + 2], 16)
                    .map_err(|_| format!("无效的十六进制输出: {line}"))?;
                out.push(b);
            }
            return Ok(out);
        }
    }

    let mut out = Vec::with_capacity(tokens.len());
    for tok in tokens {
        let clean = tok
            .strip_prefix("0x")
            .or_else(|| tok.strip_prefix("0X"))
            .unwrap_or(tok);
        let b = u8::from_str_radix(clean, 16)
            .map_err(|_| format!("无法解析外部脚本输出的十六进制字节 '{tok}'"))?;
        out.push(b);
    }
    if out.is_empty() {
        return Err("外部脚本未返回有效 Key 字节".into());
    }
    Ok(out)
}

fn invoke_external_command(
    command: &str,
    seed: &[u8],
    security_level: u8,
) -> Result<Vec<u8>, String> {
    let argv = split_command_line(command);
    if argv.is_empty() {
        return Err("请配置外部 Seed-Key 脚本命令（例如 python3 keygen.py）".into());
    }
    let seed_hex: String = seed.iter().map(|b| format!("{b:02X}")).collect();
    let level_hex = format!("{security_level:02X}");

    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .arg(&level_hex)
        .arg(&seed_hex)
        .env("SEED_HEX", &seed_hex)
        .env("SECURITY_LEVEL", security_level.to_string())
        .env("SECURITY_LEVEL_HEX", &level_hex)
        .output()
        .map_err(|e| format!("执行 Seed-Key 脚本 '{}' 失败: {e}", argv[0]))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "Seed-Key 脚本返回非零退出码 ({}): {}",
            output.status,
            if stderr.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            } else {
                stderr
            }
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_hex_key_output(&stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_monitor_proto::uds::SecurityAlgo;

    #[test]
    fn resolves_builtin_seed_key_and_parses_hex_outputs() {
        let key = resolve_security_key(
            &SeedKeyProviderConfig::Builtin {
                algo: SecurityAlgo::XorMask,
                mask: 0xA55A_C33C,
            },
            &[0x11, 0x22, 0x33, 0x44],
            0x01,
        )
        .unwrap();
        assert_eq!(key, vec![0xB4, 0x78, 0xF0, 0x78]);

        assert_eq!(
            parse_hex_key_output("B4 78 F0 78\n").unwrap(),
            vec![0xB4, 0x78, 0xF0, 0x78]
        );
        assert_eq!(
            parse_hex_key_output("debug line\n0xB478F078\n").unwrap(),
            vec![0xB4, 0x78, 0xF0, 0x78]
        );
        assert_eq!(
            parse_hex_key_output("0xB4, 0x78, 0xF0, 0x78").unwrap(),
            vec![0xB4, 0x78, 0xF0, 0x78]
        );
    }

    #[test]
    fn splits_quoted_command_lines() {
        assert_eq!(
            split_command_line(r#"python3 "/path/with spaces/seed_key.py" --mode=oem"#),
            vec!["python3", "/path/with spaces/seed_key.py", "--mode=oem"]
        );
    }
}
