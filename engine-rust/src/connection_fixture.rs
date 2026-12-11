//! G4-C1 synthetic installed-CLI coordinator (debug `test-provider` only).
//!
//! The fake replaces the user's `codex` process: no HOME store, Keychain, browser or network. It
//! exposes only the v2 C1 wire: `_rf/codex/status`, `_rf/login` + `_rf/codex/login/ended`, and
//! `_rf/codex/login/cancel`. `canChat` stays false and `_rf/setConnection` never returns Ready.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::connection::{control_error, exact_object, Connections, Kind};
use crate::io::{Ctx, Engine, HandlerError, SessionControl};
use crate::provider::codex_cli::{AuthMethod, Error as CliError, Status};
use crate::session::Sessions;

const LOGIN_DELAY: Duration = Duration::from_millis(120);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Chatgpt,
    SignedOut,
    ApiKey,
    BrokenStatus,
    BrokenVersion,
    LoginFails,
    Slow,
}

impl Scenario {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "chatgpt" => Self::Chatgpt,
            "signed-out" => Self::SignedOut,
            "api-key" => Self::ApiKey,
            "broken-status" => Self::BrokenStatus,
            "broken-version" => Self::BrokenVersion,
            "login-fails" => Self::LoginFails,
            "slow" => Self::Slow,
            _ => return None,
        })
    }

    fn status(self) -> Result<Status, CliError> {
        match self {
            Self::Chatgpt => Ok(Status::chatgpt()),
            Self::SignedOut | Self::LoginFails | Self::Slow => Ok(Status { signed_in: false, method: None }),
            Self::ApiKey => Ok(Status { signed_in: false, method: Some(AuthMethod::ApiKey) }),
            Self::BrokenStatus => Err(CliError::Unavailable),
            Self::BrokenVersion => Err(CliError::VersionUnsupported),
        }
    }

    fn login(self) -> Result<(), CliError> {
        if self == Self::LoginFails {
            Err(CliError::Unavailable)
        } else {
            Ok(())
        }
    }
}

struct Attempt {
    id: String,
    kind: Kind,
    generation: u64,
    cancel: watch::Sender<bool>,
}

struct State {
    attempt: Option<Attempt>,
    generation: u64,
    signed_in: bool,
    method: Option<AuthMethod>,
}

pub struct Fixture {
    inner: Rc<Connections>,
    sessions: Rc<Sessions>,
    state: RefCell<State>,
    scenario: Cell<Scenario>,
    login_delay: Cell<Duration>,
    login_timeout: Cell<Duration>,
}

impl Fixture {
    pub fn new(inner: Rc<Connections>, sessions: Rc<Sessions>) -> Rc<Self> {
        Self::with_scenario(inner, sessions, Scenario::SignedOut)
    }

    pub fn with_scenario(inner: Rc<Connections>, sessions: Rc<Sessions>, scenario: Scenario) -> Rc<Self> {
        Rc::new(Self {
            inner,
            sessions,
            state: RefCell::new(State { attempt: None, generation: 0, signed_in: false, method: None }),
            scenario: Cell::new(scenario),
            login_delay: Cell::new(if scenario == Scenario::Slow { Duration::from_secs(5) } else { LOGIN_DELAY }),
            login_timeout: Cell::new(if scenario == Scenario::Slow {
                Duration::from_millis(300)
            } else {
                LOGIN_TIMEOUT
            }),
        })
    }

    fn capabilities(&self, p: Option<Value>) -> Result<Value, HandlerError> {
        empty_params(p)?;
        let row = |kind: Kind, can_login: bool, can_chat: bool| {
            json!({
                "kind": kind.name(),
                "canLogin": can_login,
                "canChat": can_chat,
                "executionPolicy": "fixture"
            })
        };
        Ok(json!({"version": 2, "kinds": [
            row(Kind::Byok, false, true),
            row(Kind::Preset, false, true),
            row(Kind::ClaudeCode, true, false),
            row(Kind::CodexAppServer, true, false),
        ]}))
    }

    fn list(&self, p: Option<Value>) -> Result<Value, HandlerError> {
        empty_params(p)?;
        let mut value = self.inner.list();
        let state = self.state.borrow();
        if let Some(rows) = value["kinds"].as_array_mut() {
            for row in rows {
                let kind = row["kind"].as_str().unwrap_or_default().to_owned();
                if kind == Kind::CodexAppServer.name() || kind == Kind::ClaudeCode.name() {
                    row["available"] = Value::Bool(true);
                    row["locked"] = Value::Null;
                }
                if kind == Kind::CodexAppServer.name() {
                    row["signedIn"] = Value::Bool(state.signed_in);
                }
            }
        }
        Ok(value)
    }

    fn status_value(&self) -> Result<Value, HandlerError> {
        if self.state.borrow().signed_in {
            return Ok(status_json(Status::chatgpt()));
        }
        let status = match self.scenario.get().status() {
            Ok(s) => s,
            Err(e) => {
                self.state.borrow_mut().signed_in = false;
                self.state.borrow_mut().method = None;
                return Err(HandlerError::Connection(e.code()));
            }
        };
        if status.method.is_some_and(|m| m != AuthMethod::Chatgpt) {
            self.state.borrow_mut().signed_in = false;
            self.state.borrow_mut().method = status.method;
            return Err(HandlerError::Connection("codex_auth_method_unsupported"));
        }
        let mut state = self.state.borrow_mut();
        state.signed_in = status.signed_in;
        state.method = status.method;
        Ok(status_json(status))
    }

    async fn set(self: &Rc<Self>, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let original = p.clone();
        let (kind, params) = parse_set(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        match kind {
            Kind::Byok | Kind::Preset => {
                let (value, changed, refused) = self.inner.set(original);
                if let Some(code) = refused {
                    return Err(control_error(code));
                }
                if changed {
                    self.cancel_turns(ctx);
                    let _ = ctx.notify("_rf/connection", &value).await;
                }
                Ok(value)
            }
            Kind::ClaudeCode => Err(HandlerError::Connection("unsupported")),
            Kind::CodexAppServer => {
                check_codex_params(&params)?;
                let status = self.status_value()?;
                if status["signedIn"] != Value::Bool(true) {
                    return Err(HandlerError::Connection("codex_signin_required"));
                }
                // C1 never returns Ready; C2 is locked in this build.
                Err(HandlerError::Connection("unsupported"))
            }
        }
    }

    async fn disconnect(self: &Rc<Self>, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let object = exact_object(p, &["kind"]).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        if object.len() != 1 {
            return Err(HandlerError::InvalidParamsCode("invalid_params"));
        }
        let kind = Kind::parse(object.get("kind").and_then(Value::as_str).unwrap_or_default())
            .ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        match kind {
            Kind::Byok | Kind::Preset => {
                let (value, changed, refused) = self.inner.disconnect(Some(json!({"kind": kind.name()})));
                if let Some(code) = refused {
                    return Err(control_error(code));
                }
                if changed {
                    self.cancel_turns(ctx);
                    let _ = ctx.notify("_rf/connection", &value).await;
                }
                Ok(value)
            }
            Kind::ClaudeCode | Kind::CodexAppServer => {
                self.cancel_turns(ctx);
                let mut state = self.state.borrow_mut();
                if let Some(attempt) = state.attempt.take() {
                    let _ = attempt.cancel.send(true);
                }
                state.generation = state.generation.saturating_add(1);
                if kind == Kind::CodexAppServer {
                    state.signed_in = false;
                    state.method = None;
                }
                drop(state);
                Ok(self.inner.status())
            }
        }
    }

    fn start_login(self: &Rc<Self>, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let kind = parse_login(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        let id = format!("a_{}", random_hex(16));
        let (generation, cancel_rx) = {
            let mut state = self.state.borrow_mut();
            if state.attempt.is_some() {
                return Err(HandlerError::ConnectionBusy);
            }
            state.generation = state.generation.saturating_add(1);
            let generation = state.generation;
            let (cancel, cancel_rx) = watch::channel(false);
            state.attempt = Some(Attempt { id: id.clone(), kind, generation, cancel });
            (generation, cancel_rx)
        };
        match kind {
            Kind::CodexAppServer => match self.scenario.get().status() {
                Ok(status) if status.signed_in => {
                    // ChatGPT is already signed in: login is not started.
                    let _ = self.state.borrow_mut().attempt.take();
                    {
                        let mut state = self.state.borrow_mut();
                        state.signed_in = true;
                        state.method = status.method;
                    }
                    ctx.reply_then("_rf/codex/login/ended", &json!({"attemptId": id, "ok": true}));
                }
                Ok(status) if status.method.is_some() => {
                    let _ = self.state.borrow_mut().attempt.take();
                    ctx.reply_then(
                        "_rf/codex/login/ended",
                        &json!({"attemptId": id, "ok": false, "code": "codex_auth_method_unsupported"}),
                    );
                }
                Err(e) => {
                    let _ = self.state.borrow_mut().attempt.take();
                    ctx.reply_then("_rf/codex/login/ended", &json!({"attemptId": id, "ok": false, "code": e.code()}));
                }
                Ok(_) => {
                    let fixture = self.clone();
                    let notifier = ctx.notifier();
                    let task_id = id.clone();
                    let delay = self.login_delay.get();
                    let timeout = self.login_timeout.get();
                    tokio::task::spawn_local(async move {
                        let mut cancel_rx = cancel_rx;
                        let timed_out = tokio::select! {
                            biased;
                            _ = tokio::time::sleep(timeout) => true,
                            _ = tokio::time::sleep(delay) => false,
                            _ = cancel_rx.wait_for(|cancelled| *cancelled) => return,
                        };
                        let event = if timed_out {
                            fixture.timeout(Kind::CodexAppServer, &task_id, generation)
                        } else {
                            fixture.complete(&task_id, generation)
                        };
                        if let Some((method, params)) = event {
                            let _ = notifier.notify(method, &params).await;
                        }
                    });
                }
            },
            Kind::ClaudeCode => {
                let fixture = self.clone();
                let notifier = ctx.notifier();
                let task_id = id.clone();
                let delay = self.login_delay.get();
                let timeout = self.login_timeout.get();
                tokio::task::spawn_local(async move {
                    let mut cancel_rx = cancel_rx;
                    let timed_out = tokio::select! {
                        biased;
                        _ = tokio::time::sleep(timeout) => true,
                        _ = tokio::time::sleep(delay) => false,
                        _ = cancel_rx.wait_for(|cancelled| *cancelled) => return,
                    };
                    let event = if timed_out {
                        fixture.timeout(Kind::ClaudeCode, &task_id, generation)
                    } else {
                        fixture.complete_claude(&task_id, generation)
                    };
                    if let Some((method, params)) = event {
                        let _ = notifier.notify(method, &params).await;
                    }
                });
            }
            Kind::Byok | Kind::Preset => return Err(HandlerError::InvalidParamsCode("invalid_params")),
        }
        Ok(json!({"attemptId": id}))
    }

    fn cancel(&self, kind: Kind, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let object = exact_object(p, &["attemptId"]).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        if object.len() != 1 {
            return Err(HandlerError::InvalidParamsCode("invalid_params"));
        }
        let id =
            attempt_id(object.get("attemptId").unwrap()).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        let ended = {
            let mut state = self.state.borrow_mut();
            match state.attempt.take() {
                Some(attempt) if attempt.id == id && attempt.kind == kind => {
                    let _ = attempt.cancel.send(true);
                    state.generation = state.generation.saturating_add(1);
                    Some(ended_notification(kind, &attempt.id, false, code_cancelled(kind)))
                }
                other => {
                    state.attempt = other;
                    None
                }
            }
        };
        if let Some((method, params)) = ended {
            ctx.reply_then(method, &params);
        }
        Ok(json!({}))
    }

    fn complete(&self, id: &str, generation: u64) -> Option<(&'static str, Value)> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        let result = match self.scenario.get().login() {
            Ok(()) => {
                state.signed_in = true;
                state.method = Some(AuthMethod::Chatgpt);
                ended_notification(Kind::CodexAppServer, &attempt.id, true, "")
            }
            Err(e) => ended_notification(Kind::CodexAppServer, &attempt.id, false, e.code()),
        };
        Some(result)
    }

    fn complete_claude(&self, id: &str, generation: u64) -> Option<(&'static str, Value)> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        Some(("_rf/claude/login/ended", json!({"attemptId": attempt.id, "ok": true})))
    }

    fn timeout(&self, kind: Kind, id: &str, generation: u64) -> Option<(&'static str, Value)> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        state.generation = state.generation.saturating_add(1);
        let code = if kind == Kind::CodexAppServer { "codex_login_timeout" } else { "claude_code_login_timeout" };
        Some(ended_notification(kind, &attempt.id, false, code))
    }

    fn cancel_turns(&self, ctx: &Ctx) {
        self.sessions.cancel_all();
        ctx.cancel_all_permissions();
    }
}

fn status_json(status: Status) -> Value {
    let method = match status.method {
        Some(AuthMethod::Chatgpt) => "chatgpt",
        _ => "none",
    };
    json!({"signedIn": status.signed_in, "authMethod": method})
}

fn empty_params(p: Option<Value>) -> Result<(), HandlerError> {
    match p {
        Some(Value::Object(map)) if map.is_empty() => Ok(()),
        _ => Err(HandlerError::InvalidParamsCode("invalid_params")),
    }
}

fn parse_set(p: Option<Value>) -> Option<(Kind, Map<String, Value>)> {
    let object = exact_object(p, &["kind", "params"])?;
    if object.len() != 2 {
        return None;
    }
    let kind = Kind::parse(object.get("kind")?.as_str()?)?;
    if !matches!(kind, Kind::Byok | Kind::Preset | Kind::ClaudeCode | Kind::CodexAppServer) {
        return None;
    }
    Some((kind, object.get("params")?.as_object()?.clone()))
}

fn check_codex_params(params: &Map<String, Value>) -> Result<(), HandlerError> {
    if params.keys().any(|key| key != "model") {
        return Err(HandlerError::InvalidParamsCode("invalid_params"));
    }
    for value in params.values() {
        if !value.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)) {
            return Err(HandlerError::InvalidParamsCode("invalid_params"));
        }
    }
    Ok(())
}

fn parse_login(p: Option<Value>) -> Option<Kind> {
    let object = exact_object(p, &["kind"])?;
    let kind = Kind::parse(object.get("kind")?.as_str()?)?;
    matches!(kind, Kind::CodexAppServer | Kind::ClaudeCode).then_some(kind)
}

fn attempt_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let hex = id.strip_prefix("a_")?;
    (hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())).then_some(id)
}

fn ended_notification(kind: Kind, attempt_id: &str, ok: bool, code: &str) -> (&'static str, Value) {
    if kind == Kind::CodexAppServer {
        if ok {
            return ("_rf/codex/login/ended", json!({"attemptId": attempt_id, "ok": true}));
        }
        return ("_rf/codex/login/ended", json!({"attemptId": attempt_id, "ok": false, "code": code}));
    }
    if ok {
        ("_rf/claude/login/ended", json!({"attemptId": attempt_id, "ok": true}))
    } else {
        ("_rf/claude/login/ended", json!({"attemptId": attempt_id, "ok": false, "code": code}))
    }
}

fn code_cancelled(kind: Kind) -> &'static str {
    if kind == Kind::CodexAppServer {
        "codex_login_cancelled"
    } else {
        "claude_code_login_cancelled"
    }
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    let _ = getrandom::fill(&mut b);
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes * 2);
    for byte in b {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Registers the fake C1 methods, replacing the production control handlers on this engine.
pub fn register(engine: &mut Engine, fixture: Rc<Fixture>) {
    let f = fixture.clone();
    engine.register(
        "_rf/connection/capabilities",
        Rc::new(move |p, _ctx| {
            let f = f.clone();
            Box::pin(async move { f.capabilities(p) })
        }),
    );

    let f = fixture.clone();
    engine.register(
        "_rf/listConnections",
        Rc::new(move |p, _ctx| {
            let f = f.clone();
            Box::pin(async move { f.list(p) })
        }),
    );

    let f = fixture.clone();
    engine.register(
        "_rf/setConnection",
        Rc::new(move |p, ctx| {
            let f = f.clone();
            Box::pin(async move { f.set(p, &ctx).await })
        }),
    );

    let f = fixture.clone();
    engine.register(
        "_rf/disconnect",
        Rc::new(move |p, ctx| {
            let f = f.clone();
            Box::pin(async move { f.disconnect(p, &ctx).await })
        }),
    );

    let f = fixture.clone();
    engine.register(
        "_rf/login",
        Rc::new(move |p, ctx| {
            let f = f.clone();
            Box::pin(async move { f.start_login(p, &ctx) })
        }),
    );

    let f = fixture.clone();
    engine.register(
        "_rf/codex/status",
        Rc::new(move |p, _ctx| {
            let f = f.clone();
            Box::pin(async move {
                empty_params(p)?;
                f.status_value()
            })
        }),
    );

    for (method, kind) in
        [("_rf/codex/login/cancel", Kind::CodexAppServer), ("_rf/claude/login/cancel", Kind::ClaudeCode)]
    {
        let f = fixture.clone();
        engine.register(
            method,
            Rc::new(move |p, ctx| {
                let f = f.clone();
                Box::pin(async move { f.cancel(kind, p, &ctx) })
            }),
        );
    }
}

#[cfg(test)]
#[path = "connection_fixture_tests.rs"]
mod tests;
