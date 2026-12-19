use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::env;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ai_bridge::{CanSessionHandle, dispatch_tool, handle_mcp_jsonrpc, tool_definitions};

pub const DEFAULT_LOCAL_API_PORT: u16 = 17921;
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT_REQUESTS: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalApiInfo {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub version: String,
    pub discovery_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalApiHealth {
    pub ok: bool,
    pub app: String,
    pub version: String,
    pub pid: u32,
    pub port: u16,
    pub connected: bool,
    pub running: bool,
    pub is_mock: bool,
    pub port_name: Option<String>,
}

/// Returns the per-user runtime discovery file path for the running GUI Local API.
pub fn default_discovery_path() -> PathBuf {
    if let Ok(explicit) = env::var("CAN_MONITOR_API_FILE")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }
    #[cfg(unix)]
    {
        if let Ok(dir) = env::var("XDG_RUNTIME_DIR")
            && !dir.trim().is_empty()
        {
            return PathBuf::from(dir).join("can-monitor-api.json");
        }
        if let Ok(home) = env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".cache")
                .join("can_monitor")
                .join("local-api.json");
        }
    }
    #[cfg(windows)]
    {
        if let Ok(dir) = env::var("LOCALAPPDATA")
            && !dir.trim().is_empty()
        {
            return PathBuf::from(dir)
                .join("can_monitor")
                .join("local-api.json");
        }
    }
    env::temp_dir().join("can-monitor-api.json")
}

fn generate_random_token() -> String {
    let mut buf = [0u8; 16];
    let mut filled = false;
    #[cfg(unix)]
    {
        if let Ok(mut f) = fs::File::open("/dev/urandom")
            && f.read_exact(&mut buf).is_ok()
        {
            filled = true;
        }
    }
    if !filled {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let mut h1 = RandomState::new().build_hasher();
        h1.write_u128(now);
        h1.write_u32(pid);
        let a = h1.finish().to_le_bytes();
        let mut h2 = RandomState::new().build_hasher();
        h2.write_u64(u64::from_le_bytes(a));
        h2.write_u128(now.rotate_left(37));
        let b = h2.finish().to_le_bytes();
        buf[0..8].copy_from_slice(&a);
        buf[8..16].copy_from_slice(&b);
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_discovery_file(path: &Path, info: &LocalApiInfo) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let payload = serde_json::to_string_pretty(info).map_err(|e| e.to_string())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        f.write_all(payload.as_bytes())
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, payload.as_bytes())
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    Ok(())
}

fn remove_discovery_file_if_owned(path: &Path, my_pid: u32) {
    if let Ok(raw) = fs::read_to_string(path)
        && let Ok(parsed) = serde_json::from_str::<LocalApiInfo>(&raw)
        && parsed.pid == my_pid
    {
        let _ = fs::remove_file(path);
    }
}

fn token_eq(provided: &str, expected: &str) -> bool {
    let a = provided.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

struct ActiveGuard(Arc<AtomicUsize>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Loopback-only (`127.0.0.1`) HTTP/JSON & MCP RPC server embedded in the GUI process so local AI
/// tools and CLI scripts share the GUI's live `CanSession` and serial port simultaneously.
pub struct LocalApiServer {
    info: LocalApiInfo,
    discovery_path: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalApiServer {
    /// Starts the Local API server using env defaults (`CAN_MONITOR_API_DISABLE`, `CAN_MONITOR_API_PORT`, `CAN_MONITOR_API_FILE`).
    /// Returns `Ok(None)` if explicitly disabled via `CAN_MONITOR_API_DISABLE=1`.
    pub fn start_from_env(session_handle: CanSessionHandle) -> Result<Option<Self>, String> {
        if env::var("CAN_MONITOR_API_DISABLE")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let preferred_port = env::var("CAN_MONITOR_API_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(DEFAULT_LOCAL_API_PORT);
        let discovery_path = default_discovery_path();
        Self::start_with_options(session_handle, preferred_port, discovery_path).map(Some)
    }

    /// Starts the Local API server bound strictly to `127.0.0.1` (falling back to an OS ephemeral
    /// port if `preferred_port` is occupied) and writes the per-user discovery file.
    pub fn start_with_options(
        session_handle: CanSessionHandle,
        preferred_port: u16,
        discovery_path: PathBuf,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", preferred_port))
            .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
            .map_err(|e| format!("failed to bind 127.0.0.1 local API socket: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set nonblocking listener: {e}"))?;

        let actual_port = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .port();
        let token = generate_random_token();
        let pid = std::process::id();
        let info = LocalApiInfo {
            url: format!("http://127.0.0.1:{actual_port}"),
            host: "127.0.0.1".to_string(),
            port: actual_port,
            token: token.clone(),
            pid,
            version: "1.0.0".to_string(),
            discovery_file: discovery_path.to_string_lossy().into_owned(),
        };
        let _ = write_discovery_file(&discovery_path, &info);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let active = Arc::new(AtomicUsize::new(0));
        let info_bg = info.clone();

        let join = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        let prev = active.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_CONCURRENT_REQUESTS {
                            active.fetch_sub(1, Ordering::AcqRel);
                            let mut s = stream;
                            let _ = write_http_json(
                                &mut s,
                                503,
                                "Service Unavailable",
                                &json!({ "error": "too many concurrent local API requests" }),
                            );
                            continue;
                        }
                        let guard = ActiveGuard(Arc::clone(&active));
                        let sess = session_handle.clone();
                        let meta = info_bg.clone();
                        thread::spawn(move || {
                            let _g = guard;
                            handle_connection(stream, &sess, &meta);
                        });
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });

        Ok(Self {
            info,
            discovery_path,
            stop,
            handle: Some(join),
        })
    }

    pub fn info(&self) -> LocalApiInfo {
        self.info.clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        remove_discovery_file_if_owned(&self.discovery_path, self.info.pid);
    }
}

impl Drop for LocalApiServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    && let Ok(val) = u8::from_str_radix(hex, 16)
                {
                    out.push(val);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query_string(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        } else {
            map.insert(percent_decode(pair), String::new());
        }
    }
    map
}

fn read_http_request(stream: &mut TcpStream) -> Result<ParsedHttpRequest, (u16, &'static str, String)> {
    let mut raw = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err((431, "Request Header Fields Too Large", "headers too large".into()));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err((400, "Bad Request", "unexpected EOF before HTTP headers".into())),
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) => return Err((408, "Request Timeout", format!("read failed: {e}"))),
        }
    };

    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| (400, "Bad Request", "invalid UTF-8 in HTTP headers".into()))?;
    let mut lines = header_str.split("\r\n");
    let req_line = lines
        .next()
        .ok_or((400, "Bad Request", "empty request line".into()))?;
    let mut parts = req_line.split_whitespace();
    let method = parts
        .next()
        .ok_or((400, "Bad Request", "missing HTTP method".into()))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or((400, "Bad Request", "missing HTTP path".into()))?;

    let (path, query) = if let Some((p, q)) = target.split_once('?') {
        (p.to_string(), parse_query_string(q))
    } else {
        (target.to_string(), HashMap::new())
    };

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if headers
        .get("expect")
        .map(|v| v.to_ascii_lowercase().contains("100-continue"))
        .unwrap_or(false)
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY_BYTES {
        return Err((413, "Payload Too Large", "request body exceeds 4 MB limit".into()));
    }

    let mut body = raw[header_end + 4..].to_vec();
    if body.len() > content_len {
        body.truncate(content_len);
    }
    while body.len() < content_len {
        let remaining = content_len - body.len();
        let to_read = remaining.min(chunk.len());
        match stream.read(&mut chunk[..to_read]) {
            Ok(0) => return Err((400, "Bad Request", "unexpected EOF in request body".into())),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e) => return Err((408, "Request Timeout", format!("body read failed: {e}"))),
        }
    }

    Ok(ParsedHttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_http_json(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    payload: &Value,
) -> io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn check_auth(req: &ParsedHttpRequest, expected_token: &str) -> bool {
    if let Some(auth) = req.headers.get("authorization")
        && let Some(tok) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
    {
        return token_eq(tok.trim(), expected_token);
    }
    if let Some(tok) = req.headers.get("x-can-monitor-token") {
        return token_eq(tok.trim(), expected_token);
    }
    false
}

fn query_to_summary_args(query: &HashMap<String, String>) -> Value {
    let mut obj = serde_json::Map::new();
    for key in ["waitMs", "channel", "sampleLimit"] {
        if let Some(v) = query.get(key).and_then(|s| s.parse::<u64>().ok()) {
            obj.insert(key.to_string(), json!(v));
        }
    }
    if let Some(v) = query.get("idExclude") {
        obj.insert(
            "idExclude".to_string(),
            json!(matches!(v.as_str(), "1" | "true" | "TRUE")),
        );
    }
    for key in ["direction", "frameKind", "idQuery", "dataPattern"] {
        if let Some(v) = query.get(key)
            && !v.trim().is_empty()
        {
            obj.insert(key.to_string(), json!(v));
        }
    }
    Value::Object(obj)
}

fn handle_connection(mut stream: TcpStream, handle: &CanSessionHandle, info: &LocalApiInfo) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err((code, reason, msg)) => {
            let _ = write_http_json(&mut stream, code, reason, &json!({ "error": msg }));
            return;
        }
    };

    // Block browser cross-origin CSRF attempts unconditionally.
    if req.headers.contains_key("origin") {
        let _ = write_http_json(
            &mut stream,
            403,
            "Forbidden",
            &json!({ "error": "cross-origin browser requests are forbidden on local CAN API" }),
        );
        return;
    }

    // Unauthenticated liveness probe for local CLI / MCP auto-discovery.
    if req.method == "GET" && req.path == "/health" {
        let st = handle.reader.status();
        let health = LocalApiHealth {
            ok: true,
            app: "can_monitor".to_string(),
            version: info.version.clone(),
            pid: info.pid,
            port: info.port,
            connected: st.connected,
            running: st.running,
            is_mock: st.is_mock,
            port_name: st.port_name,
        };
        let _ = write_http_json(&mut stream, 200, "OK", &serde_json::to_value(health).unwrap());
        return;
    }

    if !check_auth(&req, &info.token) {
        let _ = write_http_json(
            &mut stream,
            401,
            "Unauthorized",
            &json!({
                "error": "missing or invalid Bearer / X-CAN-Monitor-Token header",
                "hint": "read token from discovery file or run `can_monitor_cli api-info`"
            }),
        );
        return;
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/tools") => {
            let _ = write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({ "tools": tool_definitions() }),
            );
        }
        ("GET", "/api/status") => match dispatch_tool(handle, "can_status", &json!({}), "gui-shared")
        {
            Ok(v) => {
                let _ = write_http_json(&mut stream, 200, "OK", &v);
            }
            Err(e) => {
                let _ = write_http_json(&mut stream, 400, "Bad Request", &json!({ "error": e }));
            }
        },
        ("GET", "/api/summary") => {
            let args = query_to_summary_args(&req.query);
            match dispatch_tool(handle, "can_get_summary", &args, "gui-shared") {
                Ok(v) => {
                    let _ = write_http_json(&mut stream, 200, "OK", &v);
                }
                Err(e) => {
                    let _ = write_http_json(&mut stream, 400, "Bad Request", &json!({ "error": e }));
                }
            }
        }
        ("POST", path) if path.starts_with("/api/tools/") => {
            let tool_name = &path["/api/tools/".len()..];
            let args: Value = if req.body.is_empty() {
                json!({})
            } else {
                match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = write_http_json(
                            &mut stream,
                            400,
                            "Bad Request",
                            &json!({ "error": format!("invalid JSON body: {e}") }),
                        );
                        return;
                    }
                }
            };
            match dispatch_tool(handle, tool_name, &args, "gui-shared") {
                Ok(v) => {
                    let _ = write_http_json(&mut stream, 200, "OK", &v);
                }
                Err(e) => {
                    let _ = write_http_json(&mut stream, 400, "Bad Request", &json!({ "error": e }));
                }
            }
        }
        ("POST", "/rpc") => {
            let rpc_req: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    let _ = write_http_json(
                        &mut stream,
                        200,
                        "OK",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": { "code": -32700, "message": format!("Parse error: {e}") }
                        }),
                    );
                    return;
                }
            };
            match handle_mcp_jsonrpc(handle, &rpc_req, "gui-shared") {
                Some(resp) => {
                    let _ = write_http_json(&mut stream, 200, "OK", &resp);
                }
                None => {
                    let _ = write_http_json(&mut stream, 204, "No Content", &json!({}));
                }
            }
        }
        _ => {
            let _ = write_http_json(
                &mut stream,
                404,
                "Not Found",
                &json!({ "error": format!("unknown endpoint: {} {}", req.method, req.path) }),
            );
        }
    }
}

/// Zero-dependency HTTP/1.1 client for talking to a running CAN Monitor GUI Local API server.
#[derive(Debug, Clone)]
pub struct LocalApiClient {
    pub info: LocalApiInfo,
}

impl LocalApiClient {
    pub fn from_info(info: LocalApiInfo) -> Self {
        Self { info }
    }

    pub fn from_url_and_token(url: &str, token: &str) -> Result<Self, String> {
        let stripped = url
            .trim()
            .trim_end_matches('/')
            .strip_prefix("http://")
            .unwrap_or(url.trim().trim_end_matches('/'));
        let (host, port_str) = stripped
            .rsplit_once(':')
            .ok_or_else(|| format!("invalid local API URL '{url}', expected http://127.0.0.1:<port>"))?;
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid port in URL '{url}'"))?;
        Ok(Self {
            info: LocalApiInfo {
                url: format!("http://{host}:{port}"),
                host: host.to_string(),
                port,
                token: token.to_string(),
                pid: 0,
                version: "1.0.0".to_string(),
                discovery_file: String::new(),
            },
        })
    }

    /// Auto-discovers a live running GUI Local API using the default discovery file path.
    pub fn discover_live() -> Option<(Self, LocalApiHealth)> {
        Self::discover_live_at(&default_discovery_path())
    }

    pub fn discover_live_at(path: &Path) -> Option<(Self, LocalApiHealth)> {
        let raw = fs::read_to_string(path).ok()?;
        let info: LocalApiInfo = serde_json::from_str(&raw).ok()?;
        let client = Self { info: info.clone() };
        let health = client.health_with_timeout(Duration::from_millis(400)).ok()?;
        if health.ok && (info.pid == 0 || health.pid == info.pid) {
            Some((client, health))
        } else {
            None
        }
    }

    pub fn health(&self) -> Result<LocalApiHealth, String> {
        self.health_with_timeout(Duration::from_secs(2))
    }

    fn health_with_timeout(&self, timeout: Duration) -> Result<LocalApiHealth, String> {
        let (status, body) = self.http_request("GET", "/health", None, false, timeout)?;
        if status != 200 {
            return Err(format!("GUI local API /health returned HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| format!("invalid /health JSON: {e}"))
    }

    pub fn call_tool(&self, tool_name: &str, args: &Value) -> Result<Value, String> {
        let body = serde_json::to_vec(args).map_err(|e| e.to_string())?;
        let path = format!("/api/tools/{tool_name}");
        let (status, resp_body) =
            self.http_request("POST", &path, Some(&body), true, Duration::from_secs(40))?;
        let parsed: Value = serde_json::from_slice(&resp_body)
            .map_err(|e| format!("invalid JSON from GUI API ({status}): {e}"))?;
        if (200..300).contains(&status) {
            Ok(parsed)
        } else {
            let msg = parsed
                .get("error")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("GUI API error HTTP {status}: {parsed}"));
            Err(msg)
        }
    }

    pub fn call_rpc(&self, req: &Value) -> Result<Option<Value>, String> {
        let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let (status, resp_body) =
            self.http_request("POST", "/rpc", Some(&body), true, Duration::from_secs(40))?;
        if status == 204 {
            return Ok(None);
        }
        let parsed: Value = serde_json::from_slice(&resp_body)
            .map_err(|e| format!("invalid RPC JSON from GUI API ({status}): {e}"))?;
        if (200..300).contains(&status) {
            Ok(Some(parsed))
        } else {
            let msg = parsed
                .get("error")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("GUI RPC error HTTP {status}: {parsed}"));
            Err(msg)
        }
    }

    pub fn get_json(&self, path_and_query: &str) -> Result<(u16, Value), String> {
        let (status, body) =
            self.http_request("GET", path_and_query, None, true, Duration::from_secs(40))?;
        let val: Value = serde_json::from_slice(&body)
            .map_err(|e| format!("invalid JSON ({status}): {e}"))?;
        Ok((status, val))
    }

    fn http_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        with_auth: bool,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), String> {
        let addr: SocketAddr = format!("{}:{}", self.info.host, self.info.port)
            .parse()
            .map_err(|e| format!("invalid address: {e}"))?;
        let mut stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("failed to connect to GUI local API at {}: {e}", self.info.url))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let payload = body.unwrap_or(&[]);
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n",
            self.info.host, self.info.port
        );
        if with_auth {
            req.push_str(&format!("Authorization: Bearer {}\r\n", self.info.token));
        }
        if body.is_some() {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        req.push_str("\r\n");

        stream
            .write_all(req.as_bytes())
            .and_then(|_| stream.write_all(payload))
            .and_then(|_| stream.flush())
            .map_err(|e| format!("failed to send HTTP request: {e}"))?;

        let mut resp = Vec::new();
        stream
            .read_to_end(&mut resp)
            .map_err(|e| format!("failed to read HTTP response: {e}"))?;

        let hdr_end = resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "malformed HTTP response from GUI local API".to_string())?;
        let hdr_str = std::str::from_utf8(&resp[..hdr_end]).map_err(|e| e.to_string())?;
        let status_line = hdr_str.lines().next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;

        Ok((status, resp[hdr_end + 4..].to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_monitor_core::{ArbBaud, CanChannelConfig, DataBaud};
    use crate::StartChannelsRequest;

    fn raw_http(port: u16, req: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).unwrap();
        let code: u16 = buf
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (code, buf)
    }

    #[test]
    fn local_api_auth_csrf_rest_rpc_and_shared_session() {
        let gui_handle = CanSessionHandle::new_standalone();
        let disc_path = env::temp_dir().join(format!(
            "can_monitor_local_api_test_{}_{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let server = LocalApiServer::start_with_options(gui_handle.clone(), 0, disc_path.clone())
            .expect("local API starts on ephemeral port");
        let info = server.info();
        assert!(disc_path.exists(), "discovery file must be created");

        // 1. Unauthorized request must get 401
        let (code_401, _) = raw_http(
            info.port,
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(code_401, 401);

        // 2. Cross-origin browser request must be rejected with 403 even with valid token
        let (code_403, _) = raw_http(
            info.port,
            &format!(
                "POST /api/tools/can_status HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
                info.token
            ),
        );
        assert_eq!(code_403, 403);

        // 3. GUI connects to mock hardware & starts streaming
        {
            let mut sess = gui_handle.session.lock().unwrap();
            sess.connect("mock://virtual-200u").unwrap();
            sess.configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(
                        0,
                        ArbBaud::from_kbps(500).unwrap(),
                        DataBaud::from_kbps(2000).unwrap(),
                    ),
                    CanChannelConfig::preset(
                        1,
                        ArbBaud::from_kbps(500).unwrap(),
                        DataBaud::from_kbps(2000).unwrap(),
                    ),
                ],
                enabled: vec![true, true],
                save_to_flash: false,
            })
            .unwrap();
            sess.set_mock_traffic_fps(200);
        }

        // 4. Auto-discovery finds the running GUI and reflects live connected status
        let (client, health) =
            LocalApiClient::discover_live_at(&disc_path).expect("client discovers live GUI");
        assert!(health.ok && health.connected && health.running);
        assert_eq!(health.port_name.as_deref(), Some("mock://virtual-200u"));

        // 5. Remote client loads DBC & sends frame -> GUI's own DbcManager & FrameStore reflect it!
        let dbc_res = client
            .call_tool("can_load_dbc", &json!({ "demo": true }))
            .unwrap();
        assert!(dbc_res["messageCount"].as_u64().unwrap() >= 3);
        assert_eq!(
            gui_handle.dbc.read().unwrap().list().len(),
            1,
            "GUI DbcManager must share loaded DBC"
        );

        let tx_res = client
            .call_tool(
                "can_send_frame",
                &json!({
                    "channel": 0,
                    "dbcMessage": "VCU_DriveCmd",
                    "signals": { "MotorSpeedRpm": 4500.0, "MotorTorqueNm": 120.0, "DriveMode": 1.0 }
                }),
            )
            .unwrap();
        assert_eq!(tx_res["sent"], json!(true));
        assert!(gui_handle.store.read().unwrap().total_tx >= 1);

        // 6. REST GET /api/summary with query params works
        let (sum_status, sum_json) = client
            .get_json("/api/summary?waitMs=60&sampleLimit=5")
            .unwrap();
        assert_eq!(sum_status, 200);
        assert!(sum_json["totalStored"].as_u64().unwrap() > 0);
        assert!(sum_json["recentFrames"].as_array().unwrap().len() <= 5);

        // 7. MCP HTTP POST /rpc works (tools/list + can_status backend="gui-shared" + UDS virtual ECU)
        let status_res = client.call_tool("can_status", &json!({})).unwrap();
        assert_eq!(status_res["backend"], json!("gui-shared"));

        let rpc_uds = client
            .call_rpc(&json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "tools/call",
                "params": {
                    "name": "can_uds_exchange",
                    "arguments": { "virtualEcu": true, "requests": ["10 03", "22 F1 90"] }
                }
            }))
            .unwrap()
            .unwrap();
        assert_eq!(rpc_uds["result"]["isError"], json!(false));

        // 8. Clean shutdown removes discovery file
        gui_handle.disconnect();
        drop(server);
        assert!(!disc_path.exists(), "discovery file must be cleaned up on drop");
    }
}
