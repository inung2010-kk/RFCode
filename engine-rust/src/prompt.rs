//! `session/prompt` (R3c, RF-ENGINE-ARCH §2.2, §3.6): the user's text goes to the model, the answer comes back
//! to the app as `session/update` text chunks, and the reply carries the ACP `stopReason`.
//! No HTTP here: a `Model` opens the byte stream (the https client is the next PR; tests use a fake server).
//! Leaks (ADR-0001 §3): the only provider text that reaches the app is the answer text itself. Failures go out
//! as `_rf/error` with a code from this file, plus at most a sanitised provider code or an HTTP status.

use crate::io::{AsyncHandler, Ctx};
use crate::provider::{Delta, Stream, StreamError};
use serde_json::{json, Value};
use std::{future::Future, pin::Pin, rc::Rc};
use tokio::io::{AsyncRead, AsyncReadExt};

/// The response body, as bytes from the socket.
pub type Body = Pin<Box<dyn AsyncRead>>;
pub type Opening = Pin<Box<dyn Future<Output = Result<Body, OpenError>>>>;

/// Why no stream came. Carries no provider text, so none can be passed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OpenError {
    /// The server answered with this HTTP status instead of a stream.
    Status(u16),
    /// No answer: DNS, TCP, TLS, redirect refused, timeout.
    Unreachable,
    /// The kind passed the lock and its checks, but its turn is not wired yet (E-C3b).
    NotWired,
}

/// One configured connection (E13 decides which). `open` sends the prompt and returns the stream.
pub trait Model {
    fn open(&self, text: &str) -> Opening;
}

/// Prompt text, all text blocks together.
pub const MAX_PROMPT_BYTES: usize = 1 << 20;
const READ_BYTES: usize = 16 * 1024;

/// Where each turn gets its model (ADR 0005 §5.1): the model, or the `_rf/error` code when there is none
/// (`no_connection`, `connection_locked`, ...). Called once per turn, after the prompt is parsed.
pub(crate) type Pick = Rc<dyn Fn() -> Result<Rc<dyn Model>, &'static str>>;

/// The `session/prompt` handler that asks `pick` for the model on every turn. Crate-only (GUARD3 #68 L1):
/// the one public way in is `connection::register`, whose pick goes through `open_kind`.
pub(crate) fn handler_from(pick: Pick) -> AsyncHandler {
    Rc::new(move |params, ctx| {
        let pick = pick.clone();
        Box::pin(async move { run(pick, params, ctx).await })
    })
}

async fn run(pick: Pick, params: Option<Value>, ctx: Ctx) -> Result<Value, ()> {
    let Some((session, text)) = parse(params) else {
        return fail(&ctx, Value::Null, json!({"code": "invalid_params"})).await;
    };
    let session = Value::String(session);
    let model = match pick() {
        Ok(m) => m,
        Err(code) => return fail(&ctx, session, json!({"code": code})).await,
    };
    let opened = tokio::select! {
        biased;
        _ = ctx.cancelled() => return Ok(cancelled()),
        r = model.open(&text) => r,
    };
    let mut body = match opened {
        Ok(b) => b,
        Err(OpenError::Status(s)) => {
            let status = if (100..=599).contains(&s) { s } else { 0 };
            return fail(&ctx, session, json!({"code": "provider_status", "status": status})).await;
        }
        Err(OpenError::Unreachable) => return fail(&ctx, session, json!({"code": "provider_unreachable"})).await,
        Err(OpenError::NotWired) => return fail(&ctx, session, json!({"code": "unsupported"})).await,
    };
    let (mut stream, mut buf, mut deltas, mut stop) = (Stream::new(), vec![0; READ_BYTES], vec![], "end_turn");
    loop {
        let read = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Ok(cancelled()),
            r = body.read(&mut buf) => r,
        };
        let (r, eof) = match read {
            Ok(0) => (stream.finish(), true),
            Ok(n) => (stream.push(&buf[..n], &mut deltas), false),
            Err(_) => return fail(&ctx, session, json!({"code": "provider_unreachable"})).await,
        };
        let mut done = eof;
        for d in deltas.drain(..) {
            match d {
                Delta::Text(t) => {
                    let chunk = json!({"type": "text", "text": t});
                    let update = json!({"sessionId": session, "update": {"sessionUpdate": "agent_message_chunk", "content": chunk}});
                    if ctx.notify("session/update", &update).await.is_err() {
                        return Ok(cancelled());
                    }
                }
                Delta::Finish(reason) => stop = stop_reason(&reason),
                // `code` is already from provider.rs's lists (GUARD #23 MEDIUM-1), never provider text.
                Delta::Error { code } => {
                    return fail(&ctx, session, json!({"code": "provider_error", "providerCode": code})).await
                }
                Delta::Done => done = true,
                // Tool calls wait for the agent loop (E3); usage for its update shape. Neither is shown yet.
                Delta::ToolCall { .. } | Delta::Usage { .. } => {}
            }
        }
        if let Err(e) = r {
            return fail(&ctx, session, json!({"code": stream_code(&e)})).await;
        }
        if done {
            return Ok(json!({"stopReason": stop}));
        }
    }
}

/// ACP `{sessionId, prompt: [{type: "text", text}, ...]}`. Anything else (other block kinds, attachments,
/// the ARCH §2.2 `{text}` draft shape) is refused until it is specified.
fn parse(params: Option<Value>) -> Option<(String, String)> {
    let p = params?;
    let session = p.get("sessionId")?.as_str().filter(|s| !s.is_empty() && s.len() <= 128)?;
    let mut text = String::new();
    for block in p.get("prompt")?.as_array().filter(|a| !a.is_empty())? {
        if block.get("type")?.as_str()? != "text" {
            return None;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(block.get("text")?.as_str()?);
        if text.len() > MAX_PROMPT_BYTES {
            return None;
        }
    }
    Some((session.to_owned(), text))
}

/// OpenAI finish_reason (already one of provider::FINISH_REASONS or "unknown") to ACP stopReason.
fn stop_reason(finish: &str) -> &'static str {
    match finish {
        "length" => "max_tokens",
        "content_filter" => "refusal",
        // "tool_calls" ends the turn until the agent loop (E3) runs the tools.
        _ => "end_turn",
    }
}

fn stream_code(e: &StreamError) -> &'static str {
    match e {
        StreamError::Truncated => "stream_truncated",
        StreamError::EventTooLong | StreamError::BadChunk => "stream_malformed",
        StreamError::TooManyToolCalls | StreamError::ToolArgsTooLong | StreamError::ToolIdTooLong => "stream_limit",
    }
}

fn cancelled() -> Value {
    json!({"stopReason": "cancelled"})
}

/// Tells the app why (best effort: the output may be gone), then the request ends as -32603 "Internal error".
async fn fail(ctx: &Ctx, session: Value, mut error: Value) -> Result<Value, ()> {
    if !session.is_null() {
        error["sessionId"] = session;
    }
    let _ = ctx.notify("_rf/error", &error).await;
    Err(())
}
