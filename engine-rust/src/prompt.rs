//! `session/prompt` (R3c, RF-ENGINE-ARCH §2.2, §3.6): the user's text goes to the model, the answer comes back
//! to the app as `session/update` text chunks, and the reply carries the ACP `stopReason`.
//! G2-E adds the synthetic permission path: a complete tool call asks the app once and never runs
//! a tool, writes a file, starts a process or opens a network connection.
//! Leaks (ADR-0001 §3): the only provider text that reaches the app is the answer text itself.

use crate::io::{AsyncHandler, Ctx, HandlerError, SessionControl};
#[cfg(feature = "test-provider")]
use crate::permission::{self, PermissionDecision, MAX_SYNTHETIC_ARGS_BYTES};
use crate::provider::{Delta, Stream, StreamError};
use crate::session::Sessions;
#[cfg(feature = "test-provider")]
use crate::session::TurnGuard;
use crate::workspace::WorkspaceState;
#[cfg(feature = "test-provider")]
use crate::workspace::{identity_json, map_path};
#[cfg(feature = "test-provider")]
use rf_path_policy::PathError;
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
    /// A test-provider scenario that does not exist (never accepted from a real provider).
    InvalidParams,
}

/// One configured connection (E13 decides which). `open` sends the prompt and returns the stream.
pub trait Model {
    fn open(&self, text: &str) -> Opening;
}

/// Prompt text, all text blocks together.
pub const MAX_PROMPT_BYTES: usize = 1 << 20;
const READ_BYTES: usize = 16 * 1024;
#[cfg(feature = "test-provider")]
const SIMULATED_TEXT: &str = "Simulated approval accepted; no tool executed.";

/// Where each turn gets its model (ADR 0005 §5.1): the model, or the `_rf/error` code when there is none
/// (`no_connection`, `connection_locked`, ...). Called once per turn, after the prompt is parsed.
pub(crate) type Pick = Rc<dyn Fn() -> Result<Rc<dyn Model>, &'static str>>;

/// The `session/prompt` handler. `sessions` is `Some` in the production/test engine; existing
/// connection unit tests pass `None` and keep their old no-session behaviour.
pub(crate) fn handler_from(
    pick: Pick,
    sessions: Option<Rc<Sessions>>,
    workspace: Option<Rc<WorkspaceState>>,
) -> AsyncHandler {
    Rc::new(move |params, ctx| {
        let pick = pick.clone();
        let sessions = sessions.clone();
        let workspace = workspace.clone();
        Box::pin(async move { run(pick, sessions, workspace, params, ctx).await })
    })
}

async fn run(
    pick: Pick,
    sessions: Option<Rc<Sessions>>,
    workspace: Option<Rc<WorkspaceState>>,
    params: Option<Value>,
    mut ctx: Ctx,
) -> Result<Value, HandlerError> {
    let Some((session, text)) = parse(params) else {
        // ARCH §2: an unknown, empty or >128-byte sessionId and a malformed prompt are -32602.
        let _ = ctx.notify("_rf/error", &json!({"code": "invalid_params"})).await;
        return Err(HandlerError::InvalidParams);
    };
    let guard = match &sessions {
        Some(sessions) => Some(sessions.begin_prompt(&session)?),
        None => None,
    };
    if let Some(guard) = &guard {
        // G4A-M1: a session/cancel or shutdown cancel that arrived before this task was first
        // polled is already true on the per-call channel. Adopting the new session channel would
        // overwrite it, so end this turn as cancelled before switching channels.
        if ctx.is_cancelled() {
            return Ok(cancelled());
        }
        // G4-A: this turn watches only its own session's cancel channel.
        ctx.adopt_cancel(guard.cancel_receiver());
    }
    #[cfg(feature = "test-provider")]
    let turn = guard.as_ref().map_or(0, |guard| guard.turn());
    #[cfg(feature = "test-provider")]
    let g4b = text == "[g4b:simulation]";
    // G4B-H2 (contract §2): Send revalidates a bound root before any turn work. A changed root
    // cancels every running turn and pending approval in this engine, then fails closed with the
    // workspace_* code. An unbound engine keeps its previous behaviour.
    if let Some(workspace) = &workspace {
        if let Err(error) = workspace.revalidate_if_bound() {
            if let Some(sessions) = &sessions {
                sessions.cancel_all();
            }
            ctx.cancel_all_permissions();
            return Err(error);
        }
    }
    let session_value = Value::String(session.clone());
    let model = match pick() {
        Ok(m) => m,
        Err(code) => return fail(&ctx, session_value, json!({"code": code})).await,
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
            return fail(&ctx, session_value, json!({"code": "provider_status", "status": status})).await;
        }
        Err(OpenError::Unreachable) => return fail(&ctx, session_value, json!({"code": "provider_unreachable"})).await,
        Err(OpenError::NotWired) => return fail(&ctx, session_value, json!({"code": "unsupported"})).await,
        Err(OpenError::InvalidParams) => return fail(&ctx, session_value, json!({"code": "invalid_params"})).await,
    };
    let (mut stream, mut buf, mut deltas, mut stop) = (Stream::new(), vec![0; READ_BYTES], vec![], "end_turn");
    let mut tools = ToolCalls::default();
    loop {
        let read = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Ok(cancelled()),
            r = body.read(&mut buf) => r,
        };
        let (r, eof) = match read {
            Ok(0) => (stream.finish(), true),
            Ok(n) => (stream.push(&buf[..n], &mut deltas), false),
            Err(_) => return fail(&ctx, session_value, json!({"code": "provider_unreachable"})).await,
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
                Delta::Finish(reason) => {
                    if reason == "tool_calls" {
                        tools.tool_finish = true;
                    }
                    stop = stop_reason(&reason);
                }
                // `code` is already from provider.rs's lists (GUARD #23 MEDIUM-1), never provider text.
                Delta::Error { code } => {
                    return fail(&ctx, session_value, json!({"code": "provider_error", "providerCode": code})).await
                }
                Delta::Done => done = true,
                Delta::ToolCall { index, id, name, args } => {
                    if tools.push(index, id, name, args).is_err() {
                        return tool_failure(&ctx, session_value, "tool_execution_unavailable").await;
                    }
                }
                Delta::Usage { .. } => {}
            }
        }
        if let Err(e) = r {
            return fail(&ctx, session_value, json!({"code": stream_code(&e)})).await;
        }
        if done {
            if tools.seen {
                #[cfg(feature = "test-provider")]
                {
                    let turn_ctx = ToolTurn {
                        session: &session,
                        turn,
                        session_value,
                        stop,
                        guard: guard.as_ref(),
                        sessions: sessions.as_ref(),
                        workspace: workspace.as_deref(),
                        g4b,
                    };
                    return finish_tools(&ctx, tools, &turn_ctx).await;
                }
                #[cfg(not(feature = "test-provider"))]
                {
                    // A real provider's tool call is not an execution path in G2-E: fail closed,
                    // never emit a permission request or the simulation success text.
                    return tool_failure(&ctx, session_value, "tool_execution_unavailable").await;
                }
            }
            return Ok(json!({"stopReason": stop}));
        }
    }
}

/// A complete tool call must end with `tool_calls` and a normal stream end. Only one call is
/// accepted; it is a simulation and never reaches any executor.
#[cfg(feature = "test-provider")]
struct ToolTurn<'a> {
    session: &'a str,
    turn: u64,
    session_value: Value,
    stop: &'a str,
    guard: Option<&'a TurnGuard>,
    sessions: Option<&'a Rc<Sessions>>,
    workspace: Option<&'a WorkspaceState>,
    g4b: bool,
}

/// G4B1-L2: a root-level preview failure in the approval path gets the same fail-closed treatment
/// as the prompt-start revalidation: every running turn and pending approval is cancelled and the
/// wire error is the workspace_* one (-32602 + data.code, or -32603 when the root is unavailable).
#[cfg(feature = "test-provider")]
fn root_error(error: PathError) -> Option<HandlerError> {
    match error {
        PathError::Changed | PathError::Forbidden | PathError::Unavailable => Some(map_path(error)),
        _ => None,
    }
}

/// A complete tool call must end with `tool_calls` and a normal stream end. Only one call is
/// accepted; it is a simulation and never reaches any executor.
#[cfg(feature = "test-provider")]
async fn finish_tools(ctx: &Ctx, mut tools: ToolCalls, turn: &ToolTurn<'_>) -> Result<Value, HandlerError> {
    if !tools.tool_finish || turn.stop != "end_turn" {
        return tool_failure(ctx, turn.session_value.clone(), "tool_execution_unavailable").await;
    }
    let Some(call) = tools.one_complete() else {
        return tool_failure(ctx, turn.session_value.clone(), "tool_execution_unavailable").await;
    };
    let Some(call_id) = call.id.filter(|id| !id.is_empty()) else {
        return tool_failure(ctx, turn.session_value.clone(), "tool_execution_unavailable").await;
    };
    if !call.name.as_deref().is_some_and(|name| !name.is_empty()) {
        return tool_failure(ctx, turn.session_value.clone(), "tool_execution_unavailable").await;
    }
    // Reject duplicate JSON keys after unescaping as well as shape/size problems (ARCH §3.1).
    let Ok(args) = crate::jsonrpc::parse_strict_value(&call.args) else {
        return tool_failure(ctx, turn.session_value.clone(), "tool_execution_unavailable").await;
    };
    if !args.is_object()
        || call.args.len() > MAX_SYNTHETIC_ARGS_BYTES
        || args.to_string().len() > MAX_SYNTHETIC_ARGS_BYTES
    {
        return tool_failure(ctx, turn.session_value.clone(), "tool_execution_unavailable").await;
    }
    let (target, title, hash, binding) = if turn.g4b {
        let Some(workspace) = turn.workspace else {
            return tool_failure(ctx, turn.session_value.clone(), "workspace_not_bound").await;
        };
        if !args.as_object().is_some_and(|object| {
            object.len() == 1 && object.get("path").and_then(Value::as_str) == Some("g4b-simulation.txt")
        }) {
            return tool_failure(ctx, turn.session_value.clone(), "path_invalid").await;
        }
        let preview = match workspace.preview("g4b-simulation.txt") {
            Ok(preview) => preview,
            Err(error) => return tool_failure(ctx, turn.session_value.clone(), error.code()).await,
        };
        let Some(target) = preview.path().to_str().map(str::to_owned) else {
            return tool_failure(ctx, turn.session_value.clone(), "path_invalid").await;
        };
        let leaf = preview.leaf_identity().map(identity_json).unwrap_or(Value::Null);
        let binding = json!({
            "args": &args,
            "root": identity_json(preview.root_identity()),
            "target": "g4b-simulation.txt",
            "leaf": leaf,
        });
        (target, "Simulated write (no file changes)", permission::digest_hex(&binding), Some((preview, workspace)))
    } else {
        ("simulation-only".to_owned(), "Simulated tool (no execution)", permission::digest_hex(&args), None)
    };
    let params = permission::request_params_at(turn.session, &call_id, &target, title, hash);
    if let Some(guard) = turn.guard {
        guard.awaiting_permission();
    }
    let decision = ctx.request_permission(turn.session, turn.turn, &call_id, &params).await;
    if let Some(guard) = turn.guard {
        guard.running();
    }
    match decision {
        PermissionDecision::Allowed => {
            if let Some((first, workspace)) = binding {
                let again = match workspace.preview("g4b-simulation.txt") {
                    Ok(preview) => preview,
                    Err(error) => {
                        if let Some(root) = root_error(error) {
                            if let Some(sessions) = turn.sessions {
                                sessions.cancel_all();
                            }
                            ctx.cancel_all_permissions();
                            return Err(root);
                        }
                        return tool_failure(ctx, turn.session_value.clone(), error.code()).await;
                    }
                };
                if again != first {
                    return tool_failure(ctx, turn.session_value.clone(), "path_race").await;
                }
            }
            let update = json!({"sessionId": turn.session, "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": SIMULATED_TEXT}
            }});
            if ctx.notify("session/update", &update).await.is_err() {
                return Ok(cancelled());
            }
            Ok(json!({"stopReason": "end_turn"}))
        }
        PermissionDecision::Denied => Ok(json!({"stopReason": "refusal"})),
        PermissionDecision::Cancelled => Ok(cancelled()),
        PermissionDecision::Timeout => {
            let _ = ctx.notify("_rf/error", &json!({"sessionId": turn.session, "code": "permission_timeout"})).await;
            Ok(json!({"stopReason": "refusal"}))
        }
        PermissionDecision::Invalid => {
            let _ = ctx
                .notify("_rf/error", &json!({"sessionId": turn.session, "code": "permission_invalid_response"}))
                .await;
            Err(HandlerError::Internal)
        }
        PermissionDecision::Unavailable => {
            let _ =
                ctx.notify("_rf/error", &json!({"sessionId": turn.session, "code": "permission_unavailable"})).await;
            Err(HandlerError::Internal)
        }
    }
}

async fn tool_failure(ctx: &Ctx, session: Value, code: &str) -> Result<Value, HandlerError> {
    let _ = ctx.notify("_rf/error", &json!({"sessionId": session, "code": code})).await;
    Err(HandlerError::Internal)
}

#[derive(Default)]
struct ToolCalls {
    calls: Vec<Option<Call>>,
    seen: bool,
    tool_finish: bool,
}

struct Call {
    id: Option<String>,
    name: Option<String>,
    args: String,
}

impl ToolCalls {
    fn push(&mut self, index: usize, id: Option<String>, name: Option<String>, args: String) -> Result<(), ()> {
        if index >= crate::provider::MAX_TOOL_CALLS {
            return Err(());
        }
        self.seen = true;
        if self.calls.len() <= index {
            self.calls.resize_with(index + 1, || None);
        }
        let slot = self.calls[index].get_or_insert_with(|| Call { id: None, name: None, args: String::new() });
        if let Some(id) = id {
            match &slot.id {
                Some(old) if old != &id => return Err(()),
                Some(_) => {}
                None => slot.id = Some(id),
            }
        }
        if let Some(name) = name {
            match &slot.name {
                Some(old) if old != &name => return Err(()),
                Some(_) => {}
                None => slot.name = Some(name),
            }
        }
        if slot.args.len().saturating_add(args.len()) > crate::provider::MAX_TOOL_ARGS_BYTES {
            return Err(());
        }
        slot.args.push_str(&args);
        Ok(())
    }

    #[cfg(feature = "test-provider")]
    fn one_complete(&mut self) -> Option<Call> {
        let calls: Vec<Call> = self.calls.iter_mut().filter_map(Option::take).collect();
        if calls.len() == 1 {
            calls.into_iter().next()
        } else {
            None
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
async fn fail(ctx: &Ctx, session: Value, mut error: Value) -> Result<Value, HandlerError> {
    if !session.is_null() {
        error["sessionId"] = session;
    }
    let _ = ctx.notify("_rf/error", &error).await;
    Err(HandlerError::Internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "test-provider")]
    #[test]
    fn tool_calls_require_one_complete_call() {
        let mut tools = ToolCalls::default();
        tools.push(0, Some("g2_demo_1".into()), Some("write".into()), "{\"a\":1}".into()).unwrap();
        tools.push(0, None, None, "}".into()).unwrap();
        assert_eq!(tools.one_complete().unwrap().args, "{\"a\":1}}".to_owned());
    }

    #[cfg(feature = "test-provider")]
    #[test]
    fn one_complete_requires_exactly_one_call() {
        let mut tools = ToolCalls::default();
        tools.push(0, Some("a".into()), Some("x".into()), "{}".into()).unwrap();
        tools.push(1, Some("b".into()), Some("y".into()), "{}".into()).unwrap();
        assert!(tools.one_complete().is_none());
        let mut single = ToolCalls::default();
        single.push(0, Some("a".into()), Some("x".into()), "{}".into()).unwrap();
        assert!(single.one_complete().is_some());
    }

    #[test]
    fn tool_call_conflicts_are_rejected() {
        let mut tools = ToolCalls::default();
        tools.push(0, Some("a".into()), Some("x".into()), "{}".into()).unwrap();
        assert!(tools.push(0, Some("b".into()), None, String::new()).is_err());
        assert!(tools.push(0, None, Some("y".into()), String::new()).is_err());
    }

    #[cfg(feature = "test-provider")]
    #[test]
    fn simulated_text_is_the_fixed_contract_text() {
        assert_eq!(SIMULATED_TEXT, "Simulated approval accepted; no tool executed.");
    }
}
