//! Codex app-server, step 1b (ADR-0003 §5.2, §5.3, §6): handshake, `thread/start`, one turn at a
//! time with agent text as `Delta::Text`, and fixed answers to server requests.
//!
//! Built-in tools are off by config. If any item outside `ALLOWED_ITEMS` shows up anyway, or Codex
//! asks to run a command, change a file or widen permissions, we decline and end the session (§6.1, T6). `rfcode` dynamic tools and
//! the approval UI round trip come later; until then every `item/tool/call` fails.

use super::{Error, Proc};
use crate::provider::{Delta, UNKNOWN};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

/// Wait for a reply to `initialize` and `thread/start`.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The only item types a turn may carry (§6.1, GUARD3 M2: allow, not deny, so a new built-in tool in
/// a later Codex is stopped too). `dynamicToolCall` joins once `rfcode` tools are registered.
pub const ALLOWED_ITEMS: &[&str] =
    &["userMessage", "agentMessage", "reasoning", "plan", "contextCompaction", "hookPrompt"];

/// `error.codexErrorInfo` (a string, or an object keyed by the variant) to a §7 code.
fn turn_code(err: &Value) -> &'static str {
    let info = &err["codexErrorInfo"];
    let name = info.as_str().or_else(|| info.as_object().and_then(|o| o.keys().next()).map(String::as_str));
    match name {
        Some("usageLimitExceeded") => "chatgpt_usage_limit",
        Some("unauthorized") => "chatgpt_auth_expired",
        Some("serverOverloaded") => "chatgpt_unavailable",
        _ => UNKNOWN,
    }
}

pub struct AppServer {
    proc: Proc,
    next_id: u64,
    broken: bool,
}

impl AppServer {
    /// `Proc::spawn`, then `initialize` and `initialized` (§5.2).
    pub fn start(
        exe: &Path,
        pinned: &[u8; 32],
        codex_home: &Path,
        token: &dyn super::AccessToken,
        parent_env: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, Error> {
        let proc = Proc::spawn(exe, pinned, codex_home, token, parent_env)?;
        let mut s = Self { proc, next_id: 1, broken: false };
        let info = json!({"name": "RF Code", "title": "RF Code", "version": env!("CARGO_PKG_VERSION")});
        s.request("initialize", json!({"clientInfo": info, "capabilities": {"experimentalApi": true}}))?;
        s.send(&json!({"method": "initialized"}))?;
        Ok(s)
    }

    /// `thread/start` (§5.2). Returns the thread id to record in the RF Code session.
    pub fn thread_start(&mut self, model: &str, cwd: &Path) -> Result<String, Error> {
        let cwd = cwd.to_str().ok_or(Error::Unavailable)?;
        let r = self.request("thread/start", json!({"model": model, "cwd": cwd, "ephemeral": false}))?;
        match r["thread"]["id"].as_str() {
            Some(id) if !id.is_empty() && id.len() <= 256 => Ok(id.to_owned()),
            _ => Err(self.fail(Error::Unavailable)),
        }
    }

    /// One `turn/start` (§5.3): agent text goes to `on` as `Delta::Text`. `Ok` only for status
    /// `completed`. After `ToolsNotIsolated` or `Unavailable` the server is no longer usable.
    pub fn turn(&mut self, thread_id: &str, text: &str, on: &mut dyn FnMut(Delta)) -> Result<(), Error> {
        let id = self.begin()?;
        let input = json!([{"type": "text", "text": text}]);
        self.send(&json!({"id": id, "method": "turn/start", "params": {"threadId": thread_id, "input": input}}))?;
        let mut turn_id = None;
        loop {
            let m = self.recv(None)?;
            let p = &m["params"];
            match m["method"].as_str() {
                None if m["id"] == id => match m.get("result") {
                    Some(r) => turn_id = r["turn"]["id"].as_str().map(str::to_owned),
                    None => return Err(self.fail(Error::Unavailable)),
                },
                Some("item/agentMessage/delta") => {
                    if let Some(d) = p["delta"].as_str() {
                        on(Delta::Text(d.to_owned()));
                    }
                }
                Some("item/started" | "item/completed") if !ALLOWED_ITEMS.iter().any(|t| p["item"]["type"] == *t) => {
                    if let Some(t) = &turn_id {
                        let params = json!({"threadId": thread_id, "turnId": t});
                        let _ = self.send(&json!({"id": id + 1, "method": "turn/interrupt", "params": params}));
                    }
                    return Err(self.fail(Error::ToolsNotIsolated));
                }
                Some("turn/completed") => {
                    return match p["turn"]["status"].as_str() {
                        Some("completed") => Ok(()),
                        Some("interrupted") => Err(Error::Cancelled),
                        Some("failed") => Err(Error::Turn(turn_code(&p["turn"]["error"]))),
                        _ => Err(self.fail(Error::Unavailable)),
                    };
                }
                _ => self.answer(&m)?,
            }
        }
    }

    /// Stops the child (see `Proc::stop`).
    pub fn shutdown(mut self) {
        self.proc.stop();
    }

    /// Answers a server request (§6.2). Notifications not handled by the caller are dropped.
    fn answer(&mut self, m: &Value) -> Result<(), Error> {
        let (Some(id), Some(method)) = (m.get("id"), m["method"].as_str()) else { return Ok(()) };
        let (mut reply, stop) = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                (json!({"result": {"decision": "decline"}}), true)
            }
            "item/permissions/requestApproval" => (json!({"result": {"permissions": {}}}), true),
            // No dynamic tools are registered yet, so no name is ours: always a failure.
            "item/tool/call" => {
                let items = json!([{"type": "inputText", "text": "This tool is not available."}]);
                (json!({"result": {"success": false, "contentItems": items}}), false)
            }
            "item/tool/requestUserInput" | "mcpServer/elicitation/request" => {
                (json!({"result": {"action": "cancel"}}), false)
            }
            // Legacy v1 approvals (`execCommandApproval`, `applyPatchApproval`) and any new one (GUARD3 L6).
            m if m.ends_with("Approval") => (json!({"result": {"decision": "denied"}}), true),
            _ => (json!({"error": {"code": -32601, "message": "Method not found"}}), false),
        };
        reply["id"] = id.clone();
        self.send(&reply)?;
        if stop {
            return Err(self.fail(Error::ToolsNotIsolated));
        }
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        let id = self.begin()?;
        self.send(&json!({"id": id, "method": method, "params": params}))?;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let m = self.recv(Some(deadline.saturating_duration_since(Instant::now())))?;
            if m.get("method").is_none() && m["id"] == id {
                return m.get("result").cloned().ok_or_else(|| self.fail(Error::Unavailable));
            }
            self.answer(&m)?;
        }
    }

    fn begin(&mut self) -> Result<u64, Error> {
        if self.broken {
            return Err(Error::Unavailable);
        }
        // Two ids per call: the second is for a `turn/interrupt` the turn may send.
        self.next_id += 2;
        Ok(self.next_id - 2)
    }

    fn recv(&mut self, timeout: Option<Duration>) -> Result<Value, Error> {
        let r = self.proc.recv(timeout);
        r.map_err(|e| self.fail(e))
    }

    fn send(&mut self, v: &Value) -> Result<(), Error> {
        let r = self.proc.send(v);
        r.map_err(|e| self.fail(e))
    }

    fn fail(&mut self, e: Error) -> Error {
        self.broken = true;
        e
    }
}
