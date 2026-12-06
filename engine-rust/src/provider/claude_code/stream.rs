//! `--output-format stream-json`, one line at a time, into engine events (ADR-0002 §3.3, §3.4, §7).
//! Allow-list: only the types below are read; anything else is dropped, never passed on. The CLI's
//! own words (result text, error messages) never leave this module.

use super::{work, Code};
use crate::provider::{Delta, MAX_TOOL_ID_BYTES};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// One stdout line (§2). Longer ends the session with `claude_code_failed`.
pub const MAX_LINE_BYTES: usize = 8 << 20;
/// Tool card input summary and tool result text, each.
pub const MAX_CARD_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `system`/`init` passed §3.4.
    Started { model: String },
    /// `Text`, `Usage`, `Finish("stop")` or `Error { code }` with a §7 code.
    Delta(Delta),
    /// An `assistant` `tool_use` block: a card. `input` is its JSON, cut to `MAX_CARD_BYTES`.
    Tool { id: String, name: String, input: String },
    /// A `user` `tool_result` block: the card's result, text cut to `MAX_CARD_BYTES`.
    ToolResult { id: String, is_error: bool, text: String },
    /// ADR 0006: the `_rf/work` item of the `Tool` or `ToolResult` just before it, for the tools of §3.
    Work(Value),
    /// `system`/`api_retry`. `code` is set only for the §7 categories.
    Retry { attempt: u64, code: Option<Code> },
    /// `system`/`permission_denied`.
    Denied,
    /// `result`: the turn is over (after its `Usage` and `Finish`/`Error`).
    TurnEnd,
}

/// Calls the stream may hold open at once; more ends the session (the bridge has the same bound).
pub const MAX_OPEN_CALLS: usize = 4096;

/// What our hook saw (ADR-0002 §4.4). The bridge in use; tests may give their own.
pub trait Ledger: Send + Sync {
    /// Did our hook see this very call? Used up either way.
    fn check_result(&self, tool_use_id: &str, tool: &str, input: &Value) -> Result<(), Code>;
    /// The turn's `result`: forget what is still waiting.
    fn end_turn(&self);
}

/// Per process. `session_id` is the UUID we passed in argv; `init` must echo it. There is no
/// decoder without a ledger, so no stream is shown unchecked.
pub struct Decoder {
    session_id: String,
    started: bool,
    retry: Option<Code>,
    ledger: Arc<dyn Ledger>,
    /// `tool_use` blocks of this turn without a `tool_result` yet: name and full input.
    open: HashMap<String, (String, Value)>,
}

impl Decoder {
    pub fn new(session_id: &str, ledger: Arc<dyn Ledger>) -> Self {
        Self { session_id: session_id.to_owned(), started: false, retry: None, ledger, open: HashMap::new() }
    }

    /// An error means: stop the process; show nothing more from it.
    pub fn line(&mut self, line: &[u8]) -> Result<Vec<Event>, Code> {
        if line.len() > MAX_LINE_BYTES {
            return Err(Code::Failed);
        }
        let v: Value = serde_json::from_slice(line).map_err(|_| Code::Failed)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str);
        let kind = (s("type").ok_or(Code::Failed)?, s("subtype"));
        if let ("system", Some("init")) = kind {
            return self.init(&v).map(|m| vec![Event::Started { model: m }]);
        }
        let known = matches!(kind.0, "stream_event" | "assistant" | "user" | "result")
            || matches!(kind, ("system", Some("api_retry" | "permission_denied")));
        if !known {
            return Ok(vec![]);
        }
        // Nothing is shown before §3.4 has passed.
        if !self.started {
            return Err(Code::Failed);
        }
        // A subagent's own stream is not shown in this step.
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return Ok(vec![]);
        }
        let blocks = || v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten();
        let out = match kind {
            ("stream_event", _) => match v.pointer("/event/delta").filter(|d| d["type"] == "text_delta") {
                Some(d) => vec![Event::Delta(Delta::Text(d["text"].as_str().ok_or(Code::Failed)?.to_owned()))],
                None => vec![],
            },
            ("assistant", _) => blocks()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| {
                    let (i, name) = (id(&b["id"])?, id(&b["name"])?);
                    if self.open.contains_key(&i) || self.open.len() >= MAX_OPEN_CALLS {
                        return Err(Code::GuardBypassed);
                    }
                    let work = work::started(&i, &name, &b["input"]).map(Event::Work);
                    self.open.insert(i.clone(), (name.clone(), b["input"].clone()));
                    Ok([Some(Event::Tool { id: i, name, input: cut(b["input"].to_string()) }), work])
                })
                .collect::<Result<Vec<_>, Code>>()?
                .into_iter()
                .flatten()
                .flatten()
                .collect(),
            ("user", _) => blocks()
                .filter(|b| b["type"] == "tool_result")
                .map(|b| {
                    let text = match &b["content"] {
                        Value::String(t) => t.clone(),
                        Value::Array(a) => a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        _ => String::new(),
                    };
                    let is_error = b["is_error"].as_bool().unwrap_or(false);
                    // §4.4: a result is shown only for a call of this stream that our hook saw.
                    let i = id(&b["tool_use_id"])?;
                    let (name, input) = self.open.remove(&i).ok_or(Code::GuardBypassed)?;
                    self.ledger.check_result(&i, &name, &input)?;
                    let work = work::finished(&i, &name, &input, is_error, &text).map(Event::Work);
                    Ok([Some(Event::ToolResult { id: i, is_error, text: cut(text) }), work])
                })
                .collect::<Result<Vec<_>, Code>>()?
                .into_iter()
                .flatten()
                .flatten()
                .collect(),
            ("system", Some("api_retry")) => {
                let code = match s("error") {
                    Some("rate_limit" | "overloaded") => Some(Code::RateLimit),
                    Some("authentication_failed" | "oauth_org_not_allowed") => Some(Code::SigninRequired),
                    Some("billing_error" | "account_on_hold") => Some(Code::AccountIssue),
                    _ => None,
                };
                self.retry = code;
                vec![Event::Retry { attempt: v["attempt"].as_u64().unwrap_or(0), code }]
            }
            ("system", _) => vec![Event::Denied],
            _ => {
                let mut out = Vec::new();
                let n = |k: &str| v.pointer(&format!("/usage/{k}")).and_then(Value::as_u64);
                if let (Some(input), Some(output)) = (n("input_tokens"), n("output_tokens")) {
                    out.push(Event::Delta(Delta::Usage { input, output }));
                }
                let retry = self.retry.take();
                out.push(Event::Delta(match v["is_error"].as_bool() {
                    Some(false) => Delta::Finish("stop".into()),
                    _ => Delta::Error { code: Some(retry.unwrap_or(Code::Failed).code().into()) },
                }));
                self.open.clear();
                self.ledger.end_turn();
                out.push(Event::TurnEnd);
                out
            }
        };
        Ok(out)
    }

    /// §3.4: our session, `default` mode, our bridge connected. Checked on every `init`.
    fn init(&mut self, v: &Value) -> Result<String, Code> {
        if v["session_id"].as_str() != Some(&self.session_id) {
            return Err(Code::Failed);
        }
        if v["permissionMode"].as_str() != Some("default") {
            return Err(Code::UnsafeMode);
        }
        let servers = v["mcp_servers"].as_array().into_iter().flatten();
        if !servers.into_iter().any(|m| m["name"] == "rfcode" && m["status"] == "connected") {
            return Err(Code::BridgeUnavailable);
        }
        let model = id(&v["model"])?;
        self.started = true;
        Ok(model)
    }
}

/// An id or name: a non-empty string up to `MAX_TOOL_ID_BYTES`, no control characters.
fn id(v: &Value) -> Result<String, Code> {
    match v.as_str() {
        Some(s) if !s.is_empty() && s.len() <= MAX_TOOL_ID_BYTES && !s.chars().any(char::is_control) => {
            Ok(s.to_owned())
        }
        _ => Err(Code::Failed),
    }
}

/// `s` cut to `MAX_CARD_BYTES` on a character boundary.
fn cut(mut s: String) -> String {
    if s.len() > MAX_CARD_BYTES {
        let mut end = MAX_CARD_BYTES;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}
