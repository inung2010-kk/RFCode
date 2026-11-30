//! "Claude Agent" provider, step 1 (RF-CODE-AGENT-SDK-WO): decode the Claude Code CLI's
//! `--output-format stream-json --verbose --include-partial-messages` output into `Delta`s.
//! Bytes in, deltas out; no process here (spawn, cancel and kill are the next PR).
//!
//! One JSON object per line. Only these lines are read; every other `type` (system/init, hooks,
//! rate limit notes, full `assistant` messages, tool results) is skipped, so their text, paths and
//! key source never reach the app:
//! - `stream_event` of the main agent (`parent_tool_use_id` null): text deltas, stop reason
//! - `result`: usage, then `Finish` + `Done`, or `Error` with a code from `ERROR_CODES`
//!
//! The `result` text, error messages and API error bodies are never passed on (ADR-0001 §3).
//! Tool use is not decoded: the CLI runs its tools itself, and tying that to RF Code's approval flow
//! and shell-guard is ADR-0002's (ARCH). Until then `tool_use` blocks are skipped.
//! [확인 필요] The exact event shapes are ADR-0002's to fix (ARCH); this follows the public docs.

pub mod cli;

use super::{Delta, StreamError, UNKNOWN};
use serde::Deserialize;
use serde_json::Value;

/// One stream-json line, without its `\n`.
pub const MAX_LINE_BYTES: usize = 1 << 20;

/// Error codes passed through as they are: `result` subtypes and Anthropic API error types.
/// Anything else becomes `UNKNOWN`.
pub const ERROR_CODES: &[&str] = &[
    "error_max_turns",
    "error_during_execution",
    "error_max_budget_usd",
    "authentication_error",
    "permission_error",
    "billing_error",
    "rate_limit_error",
    "overloaded_error",
    "api_error",
    "invalid_request_error",
    "request_too_large",
    "not_found_error",
];

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: String,
    parent_tool_use_id: Option<Value>,
    event: Option<Event>,
    subtype: Option<Value>,
    is_error: Option<bool>,
    usage: Option<Usage>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    delta: Option<EventDelta>,
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct EventDelta {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(rename = "type")]
    kind: Option<Value>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

/// One CLI run. Feed it pipe chunks with `push`, then call `finish` at EOF.
#[derive(Default)]
pub struct Stream {
    line: Vec<u8>,
    done: bool,
    /// The last Anthropic stop_reason of the main agent, as an OpenAI finish_reason.
    finish: Option<&'static str>,
}

impl Stream {
    pub fn new() -> Self {
        Self::default()
    }

    /// Same contract as `provider::Stream::push`: deltas of earlier lines survive an `Err`, the
    /// failing line adds none, and after `Done`, `Delta::Error` or an `Err` input is ignored.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Delta>) -> Result<(), StreamError> {
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            if self.done {
                return Ok(());
            }
            let (body, end) = match piece.strip_suffix(b"\n") {
                Some(b) => (b, true),
                None => (piece, false),
            };
            if self.line.len() + body.len() > MAX_LINE_BYTES {
                self.done = true;
                return Err(StreamError::EventTooLong);
            }
            self.line.extend_from_slice(body);
            if end {
                let line = std::mem::take(&mut self.line);
                let mut one = vec![];
                if let Err(e) = self.line_of(&line, &mut one) {
                    self.done = true;
                    return Err(e);
                }
                out.append(&mut one);
            }
        }
        Ok(())
    }

    /// End of the pipe. A run that never wrote its `result` line was cut (crash, kill, cancel).
    pub fn finish(&mut self) -> Result<(), StreamError> {
        if self.done {
            Ok(())
        } else {
            self.done = true;
            Err(StreamError::Truncated)
        }
    }

    fn line_of(&mut self, raw: &[u8], out: &mut Vec<Delta>) -> Result<(), StreamError> {
        let raw = std::str::from_utf8(raw).map_err(|_| StreamError::BadChunk)?;
        // serde_json allows the `\r` of a CRLF line as trailing whitespace.
        if raw.trim().is_empty() {
            return Ok(());
        }
        let line: Line = serde_json::from_str(raw).map_err(|_| StreamError::BadChunk)?;
        match line.kind.as_str() {
            "stream_event" if line.parent_tool_use_id.as_ref().is_none_or(Value::is_null) => {
                let event = line.event.ok_or(StreamError::BadChunk)?;
                self.event(event, out)
            }
            "result" => {
                self.done = true;
                let failed = line.is_error.unwrap_or(false) || line.error.is_some();
                let subtype = line.subtype.as_ref().and_then(Value::as_str).unwrap_or("");
                if failed || subtype != "success" {
                    let code = line.subtype.as_ref().map(error_code).filter(|c| *c != "success");
                    out.push(Delta::Error { code: Some(code.unwrap_or_else(|| UNKNOWN.to_owned())) });
                    return Ok(());
                }
                if let Some(u) = line.usage {
                    out.push(Delta::Usage { input: u.input_tokens.unwrap_or(0), output: u.output_tokens.unwrap_or(0) });
                }
                out.push(Delta::Finish(self.finish.unwrap_or("stop").to_owned()));
                out.push(Delta::Done);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn event(&mut self, e: Event, out: &mut Vec<Delta>) -> Result<(), StreamError> {
        match e.kind.as_str() {
            "content_block_delta" => {
                let Some(d) = e.delta else {
                    return Err(StreamError::BadChunk);
                };
                // Only text: tool input, thinking, signatures and citations are not shown.
                if let (Some("text_delta"), Some(t)) = (d.kind.as_deref(), d.text) {
                    if !t.is_empty() {
                        out.push(Delta::Text(t));
                    }
                }
            }
            "message_delta" => {
                if let Some(r) = e.delta.and_then(|d| d.stop_reason) {
                    self.finish = Some(finish_reason(&r));
                }
            }
            "error" => {
                self.done = true;
                let code = e.error.and_then(|x| x.kind).map(|k| error_code(&k));
                out.push(Delta::Error { code: Some(code.unwrap_or_else(|| UNKNOWN.to_owned())) });
            }
            _ => {}
        }
        Ok(())
    }
}

/// Anthropic stop_reason to the OpenAI finish_reason `prompt.rs` maps to ACP.
fn finish_reason(r: &str) -> &'static str {
    match r {
        "end_turn" | "stop_sequence" | "pause_turn" => "stop",
        "max_tokens" | "model_context_window_exceeded" => "length",
        "tool_use" => "tool_calls",
        "refusal" => "content_filter",
        _ => UNKNOWN,
    }
}

/// A code from the list, or `UNKNOWN`. Never the provider's own text.
fn error_code(v: &Value) -> String {
    match v.as_str() {
        Some(s) if s == "success" || ERROR_CODES.contains(&s) => s.to_owned(),
        _ => UNKNOWN.to_owned(),
    }
}
