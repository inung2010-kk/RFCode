//! Model connection, step 1 (RF-ENGINE-ARCH §3.6): decode an OpenAI Chat Completions stream into
//! `Delta`s. Bytes in, deltas out; no network here. The HTTP client (https only, fixed origin, no
//! redirects) comes in the next PR and feeds `Stream::push` with whatever chunks the socket gives.
//!
//! Provider text never reaches the app: an `error` event becomes `Delta::Error` with a short code
//! only, so the app shows our own message (ADR-0001 §3, handler failure).

#[cfg(unix)]
pub mod claude_code;
#[cfg(unix)]
pub mod codex_c2;
#[cfg(unix)]
pub mod codex_cli;

use crate::sse::{Sse, SseError};
use serde::Deserialize;

pub use crate::sse::MAX_EVENT_BYTES;
/// Tool calls per response, by `index`.
pub const MAX_TOOL_CALLS: usize = 64;
/// Accumulated `function.arguments` per tool call.
pub const MAX_TOOL_ARGS_BYTES: usize = 1 << 20;
/// A tool call's `id` and `name`, each (GUARD #23 LOW-2).
pub const MAX_TOOL_ID_BYTES: usize = 256;

/// Error codes passed through as they are (GUARD #23 MEDIUM-1). Anything else becomes `UNKNOWN`.
pub const ERROR_CODES: &[&str] = &[
    "rate_limit_exceeded",
    "insufficient_quota",
    "context_length_exceeded",
    "server_error",
    "service_unavailable",
    "invalid_api_key",
    "model_not_found",
    "invalid_request_error",
    "content_filter",
    "timeout",
];
/// Finish reasons passed through as they are; anything else becomes `UNKNOWN`.
pub const FINISH_REASONS: &[&str] = &["stop", "length", "tool_calls", "content_filter", "function_call"];
/// The fixed value for a code or finish reason we do not know.
pub const UNKNOWN: &str = "unknown";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    Text(String),
    /// A piece of tool call `index`. `id` and `name` usually come once, in the first piece.
    ToolCall {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        args: String,
    },
    /// `finish_reason` of the choice, one of `FINISH_REASONS`, otherwise `UNKNOWN`.
    Finish(String),
    /// Token counts from the server, when it sends them (§3.5 uses them to correct the estimate).
    Usage {
        input: u64,
        output: u64,
    },
    /// The server reported an error inside the stream. `code` is one of `ERROR_CODES`, an HTTP-like
    /// status number (100..=599), or `UNKNOWN`; `None` when the server gave no code. Never provider text.
    Error {
        code: Option<String>,
    },
    /// `data: [DONE]`. Nothing after it is read.
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    /// One event grew past `MAX_EVENT_BYTES`.
    EventTooLong,
    /// A `data:` payload that is neither `[DONE]` nor a chunk object.
    BadChunk,
    /// More than `MAX_TOOL_CALLS` tool calls, or one call's arguments past `MAX_TOOL_ARGS_BYTES`.
    TooManyToolCalls,
    ToolArgsTooLong,
    /// A tool call `id` or `name` past `MAX_TOOL_ID_BYTES`.
    ToolIdTooLong,
    /// The connection ended before `[DONE]` and before any `finish_reason`.
    Truncated,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    usage: Option<Usage>,
    error: Option<ErrorBody>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    index: u64,
    delta: Option<ChoiceDelta>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChoiceDelta {
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolCallPart>,
}

#[derive(Deserialize)]
struct ToolCallPart {
    index: usize,
    id: Option<String>,
    function: Option<FunctionPart>,
}

#[derive(Deserialize)]
struct FunctionPart {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: Option<serde_json::Value>,
}

/// One response stream. Feed it socket chunks with `push`, then call `finish` at EOF.
#[derive(Default)]
pub struct Stream {
    sse: Sse,
    done: bool,
    finished: bool,
    args_len: Vec<usize>,
}

impl Stream {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends the deltas these bytes complete to `out`, in order. On `Err`, the deltas of earlier
    /// events in the same bytes are still in `out` (GUARD #23 LOW-1); the failing event adds none.
    /// After `Done`, a `Delta::Error` or an `Err`, input is ignored.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Delta>) -> Result<(), StreamError> {
        if self.done {
            return Ok(());
        }
        let mut events = vec![];
        let r = self.sse.push(bytes, &mut events).map_err(|e| match e {
            SseError::EventTooLong => StreamError::EventTooLong,
            SseError::NotUtf8 => StreamError::BadChunk,
        });
        for e in events {
            let mut one = vec![];
            if let Err(err) = self.event(&e, &mut one) {
                self.done = true;
                return Err(err);
            }
            out.append(&mut one);
            if self.done {
                return Ok(());
            }
        }
        if r.is_err() {
            self.done = true;
        }
        r
    }

    /// End of the connection. A stream that never said `[DONE]` or gave a `finish_reason` was cut.
    /// After `Done`, a `Delta::Error` or an `Err` from `push` this is `Ok`: the end was already
    /// reported, by that delta or that error.
    pub fn finish(&mut self) -> Result<(), StreamError> {
        if self.done || self.finished {
            Ok(())
        } else {
            Err(StreamError::Truncated)
        }
    }

    fn event(&mut self, data: &str, out: &mut Vec<Delta>) -> Result<(), StreamError> {
        if data.trim() == "[DONE]" {
            self.done = true;
            out.push(Delta::Done);
            return Ok(());
        }
        let chunk: Chunk = serde_json::from_str(data).map_err(|_| StreamError::BadChunk)?;
        if let Some(e) = chunk.error {
            let code = e.code.map(|c| error_code(&c)); // serde reads `"code":null` as None
            self.done = true;
            out.push(Delta::Error { code });
            return Ok(());
        }
        // We ask for one choice (n = 1); anything else is not ours to show. After its finish_reason
        // the answer is over: later content or tool calls are dropped, only usage and [DONE] count
        // (GUARD #23 LOW-3).
        let open = !self.finished;
        for choice in chunk.choices.into_iter().filter(|c| c.index == 0 && open) {
            if let Some(d) = choice.delta {
                if let Some(text) = d.content.filter(|t| !t.is_empty()) {
                    out.push(Delta::Text(text));
                }
                for part in d.tool_calls {
                    out.push(self.tool_call(part)?);
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.finished = true;
                out.push(Delta::Finish(known(FINISH_REASONS, &reason)));
            }
        }
        if let Some(u) = chunk.usage {
            out.push(Delta::Usage { input: u.prompt_tokens, output: u.completion_tokens });
        }
        Ok(())
    }

    fn tool_call(&mut self, part: ToolCallPart) -> Result<Delta, StreamError> {
        if part.index >= MAX_TOOL_CALLS {
            return Err(StreamError::TooManyToolCalls);
        }
        if self.args_len.len() <= part.index {
            self.args_len.resize(part.index + 1, 0);
        }
        let (name, args) = match part.function {
            Some(f) => (f.name, f.arguments.unwrap_or_default()),
            None => (None, String::new()),
        };
        let long = |v: &Option<String>| v.as_ref().is_some_and(|v| v.len() > MAX_TOOL_ID_BYTES);
        if long(&part.id) || long(&name) {
            return Err(StreamError::ToolIdTooLong);
        }
        self.args_len[part.index] += args.len();
        if self.args_len[part.index] > MAX_TOOL_ARGS_BYTES {
            return Err(StreamError::ToolArgsTooLong);
        }
        Ok(Delta::ToolCall { index: part.index, id: part.id, name, args })
    }
}

/// Only values from our own lists leave this module; provider strings never do (ADR-0001 §3).
fn known(list: &[&str], s: &str) -> String {
    list.iter().find(|k| **k == s).unwrap_or(&UNKNOWN).to_string()
}

fn error_code(c: &serde_json::Value) -> String {
    match c {
        serde_json::Value::String(s) => known(ERROR_CODES, s),
        serde_json::Value::Number(n) => match n.as_u64() {
            Some(v @ 100..=599) => v.to_string(),
            _ => UNKNOWN.to_string(),
        },
        _ => UNKNOWN.to_string(),
    }
}
