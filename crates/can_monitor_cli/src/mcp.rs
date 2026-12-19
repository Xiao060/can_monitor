use std::io::{self, BufRead, Write};

use serde_json::{Value, json};
use can_monitor_driver::ai_bridge::{CanSessionHandle, handle_mcp_jsonrpc};
use can_monitor_driver::local_api::LocalApiClient;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpMode {
    /// Automatically proxy to a running CAN Monitor desktop GUI if detected (and standalone is not connected),
    /// otherwise run standalone headless against local serial/mock hardware.
    Auto,
    /// Always proxy to the running CAN Monitor desktop GUI Local API.
    Gui,
    /// Never connect to GUI; always run standalone headless.
    Standalone,
}

pub struct McpServer {
    handle: CanSessionHandle,
    mode: McpMode,
    explicit_client: Option<LocalApiClient>,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.handle.disconnect();
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self::with_options(McpMode::Auto, None)
    }

    pub fn with_options(mode: McpMode, explicit_client: Option<LocalApiClient>) -> Self {
        Self {
            handle: CanSessionHandle::new_standalone(),
            mode,
            explicit_client,
        }
    }

    pub fn run_stdio(&mut self) -> Result<(), String> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut out = stdout.lock();
        for line_res in stdin.lock().lines() {
            let line = line_res.map_err(|e| format!("stdin read error: {e}"))?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line(trimmed) {
                writeln!(out, "{reply}").map_err(|e| format!("stdout write error: {e}"))?;
                out.flush().map_err(|e| format!("stdout flush error: {e}"))?;
            }
        }
        Ok(())
    }

    fn resolve_gui_client(&self) -> Option<LocalApiClient> {
        if let Some(ref explicit) = self.explicit_client {
            return Some(explicit.clone());
        }
        match self.mode {
            McpMode::Standalone => None,
            McpMode::Gui => LocalApiClient::discover_live().map(|(c, _)| c),
            McpMode::Auto => {
                // Keep using standalone if this MCP session already owns an open local session.
                if self.handle.reader.status().connected {
                    return None;
                }
                LocalApiClient::discover_live().map(|(c, _)| c)
            }
        }
    }

    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                return Some(err.to_string());
            }
        };

        // JSON-RPC notifications (no "id") must not emit a response.
        let req_id = req.get("id")?.clone();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");

        // Handshake/discovery methods answer directly without needing a GUI roundtrip.
        if matches!(method, "initialize" | "ping" | "tools/list") {
            return handle_mcp_jsonrpc(&self.handle, &req, "standalone").map(|v| v.to_string());
        }

        if method == "tools/call" {
            if let Some(client) = self.resolve_gui_client() {
                return match client.call_rpc(&req) {
                    Ok(Some(v)) => Some(v.to_string()),
                    Ok(None) => None,
                    Err(e) => Some(
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "content": [{ "type": "text", "text": format!("GUI 共享 API 调用失败: {e}") }],
                                "isError": true
                            }
                        })
                        .to_string(),
                    ),
                };
            } else if self.mode == McpMode::Gui {
                return Some(
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": "未检测到运行中的 CAN Monitor 桌面窗口（--gui 模式要求 GUI 本机 API 运行中）" }],
                            "isError": true
                        }
                    })
                    .to_string(),
                );
            }
        }

        handle_mcp_jsonrpc(&self.handle, &req, "standalone").map(|v| v.to_string())
    }
}
