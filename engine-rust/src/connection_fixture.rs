//! G4-C1 synthetic installed-CLI coordinator (debug `test-provider` only).
//!
//! The fake replaces the user's `codex` process: no HOME store, Keychain, browser or network. It
//! exposes only the v2 C1 wire: `_rf/codex/status`, `_rf/login` for Claude Code, and
//! `_rf/claude/login/cancel|ended`. Codex has no login path at all. `canChat` stays false and
//! `_rf/setConnection` never returns Ready.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::connection::{control_error, exact_object, Connections, Kind};
use crate::io::{Ctx, Engine, HandlerError, SessionControl};
use crate::provider::codex_cli::{
    run_status_check, AuthMethod, CliTransport, Error as CliError, RunOutput, Status, Step, STATUS_TOTAL_TIMEOUT,
};
use crate::session::Sessions;
use crate::workspace::WorkspaceState;

const LOGIN_DELAY: Duration = Duration::from_millis(120);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const STATUS_DELAY: Duration = Duration::from_secs(1);
const STATUS_BUDGET: Duration = Duration::from_millis(100);
const FAKE_PACKAGE_VERSION: crate::provider::codex_cli::Version = crate::provider::codex_cli::Version(0, 177, 1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Chatgpt,
    SignedOut,
    ApiKey,
    BrokenStatus,
    BrokenVersion,
    VersionMismatch,
    TrustFails,
    SlowStatus,
    StatusFails,
    ClaudeLoginFails,
    ClaudeSlow,
}

impl Scenario {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "chatgpt" => Self::Chatgpt,
            "signed-out" => Self::SignedOut,
            "api-key" => Self::ApiKey,
            "broken-status" => Self::BrokenStatus,
            "broken-version" => Self::BrokenVersion,
            "version-mismatch" => Self::VersionMismatch,
            "trust-fails" => Self::TrustFails,
            "slow-status" => Self::SlowStatus,
            "status-fails" => Self::StatusFails,
            "login-fails" | "claude-login-fails" => Self::ClaudeLoginFails,
            "slow" | "claude-slow" => Self::ClaudeSlow,
            _ => return None,
        })
    }

    fn trusted(self) -> bool {
        self != Self::TrustFails
    }

    fn version(self) -> &'static [u8] {
        match self {
            Self::BrokenVersion => b"codex-cli 0.177\n",
            Self::VersionMismatch => b"codex-cli 0.177.2\n",
            _ => b"codex-cli 0.177.1\n",
        }
    }

    fn status(self) -> Result<(i32, &'static [u8]), CliError> {
        Ok(match self {
            Self::Chatgpt | Self::SlowStatus => (0, b"Logged in using ChatGPT\n"),
            Self::SignedOut | Self::ClaudeLoginFails | Self::ClaudeSlow => (1, b"Not logged in\n"),
            Self::ApiKey => (0, b"API key configured - sk-***\nAPI key authentication is enabled\n"),
            Self::BrokenStatus => (1, b"Error checking login status: synthetic\n"),
            Self::StatusFails => return Err(CliError::Unavailable),
            Self::BrokenVersion | Self::VersionMismatch | Self::TrustFails => (1, b"Not logged in\n"),
        })
    }

    fn login(self) -> Result<(), CliError> {
        if self == Self::ClaudeLoginFails {
            Err(CliError::Unavailable)
        } else {
            Ok(())
        }
    }
}

struct Attempt {
    id: String,
    generation: u64,
    cancel: watch::Sender<bool>,
}

struct State {
    attempt: Option<Attempt>,
    status_active: bool,
    generation: u64,
    signed_in: bool,
    method: Option<AuthMethod>,
}

#[derive(Debug)]
#[allow(dead_code)] // The debug test binary records argv/status for the C1 tests.
pub(crate) struct RunRecord {
    pub step: Step,
    pub argv: Vec<String>,
    pub exit: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Recorder {
    runs: RefCell<Vec<RunRecord>>,
}

impl Recorder {
    #[allow(dead_code)] // Read by the C1 unit and integration tests.
    #[allow(dead_code)] // Read by the C1 unit and integration tests.
    pub(crate) fn records(&self) -> Vec<RunRecord> {
        self.runs
            .borrow()
            .iter()
            .map(|record| RunRecord {
                step: record.step,
                argv: record.argv.clone(),
                exit: record.exit,
                stdout: record.stdout.clone(),
                stderr: record.stderr.clone(),
            })
            .collect()
    }

    fn push(&self, record: RunRecord) {
        self.runs.borrow_mut().push(record);
    }
}

pub trait StatusWorkspace {
    fn status_guard(&self) -> Result<(), HandlerError>;
}

struct AlwaysBound;

impl StatusWorkspace for AlwaysBound {
    fn status_guard(&self) -> Result<(), HandlerError> {
        Ok(())
    }
}

impl StatusWorkspace for WorkspaceState {
    fn status_guard(&self) -> Result<(), HandlerError> {
        WorkspaceState::status_guard(self)
    }
}

pub struct Fixture {
    inner: Rc<Connections>,
    sessions: Rc<Sessions>,
    workspace: Option<Rc<dyn StatusWorkspace>>,
    state: RefCell<State>,
    scenario: Cell<Scenario>,
    login_delay: Cell<Duration>,
    login_timeout: Cell<Duration>,
    status_delay: Cell<Duration>,
    status_budget: Cell<Duration>,
    recorder: Rc<Recorder>,
}

struct StatusGuard {
    fixture: Rc<Fixture>,
}

impl Drop for StatusGuard {
    fn drop(&mut self) {
        self.fixture.state.borrow_mut().status_active = false;
    }
}

impl Fixture {
    pub fn new(inner: Rc<Connections>, sessions: Rc<Sessions>) -> Rc<Self> {
        Self::with_scenario(inner, sessions, Scenario::SignedOut)
    }

    pub fn with_scenario(inner: Rc<Connections>, sessions: Rc<Sessions>, scenario: Scenario) -> Rc<Self> {
        Self::with_workspace(inner, sessions, scenario, Some(Rc::new(AlwaysBound)))
    }

    pub fn with_workspace(
        inner: Rc<Connections>,
        sessions: Rc<Sessions>,
        scenario: Scenario,
        workspace: Option<Rc<dyn StatusWorkspace>>,
    ) -> Rc<Self> {
        Rc::new(Self {
            inner,
            sessions,
            workspace,
            state: RefCell::new(State {
                attempt: None,
                status_active: false,
                generation: 0,
                signed_in: false,
                method: None,
            }),
            scenario: Cell::new(scenario),
            login_delay: Cell::new(if scenario == Scenario::ClaudeSlow { Duration::from_secs(5) } else { LOGIN_DELAY }),
            login_timeout: Cell::new(if scenario == Scenario::ClaudeSlow {
                Duration::from_millis(300)
            } else {
                LOGIN_TIMEOUT
            }),
            status_delay: Cell::new(if scenario == Scenario::SlowStatus { STATUS_DELAY } else { Duration::ZERO }),
            status_budget: Cell::new(if scenario == Scenario::SlowStatus {
                STATUS_BUDGET
            } else {
                STATUS_TOTAL_TIMEOUT
            }),
            recorder: Rc::new(Recorder::default()),
        })
    }

    #[allow(dead_code)] // Timer override for the slow-status tests.
    pub(crate) fn set_status_timing(&self, delay: Duration, budget: Duration) {
        self.status_delay.set(delay);
        self.status_budget.set(budget);
    }

    #[allow(dead_code)] // Read by the C1 unit and integration tests.
    pub(crate) fn records(&self) -> Vec<RunRecord> {
        self.recorder.records()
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
            row(Kind::CodexAppServer, false, false),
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

    async fn status(self: &Rc<Self>, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        empty_params(p)?;
        match &self.workspace {
            Some(workspace) => workspace.status_guard()?,
            None => return Err(HandlerError::Connection("codex_project_required")),
        }
        let (generation, delay) = {
            let mut state = self.state.borrow_mut();
            if state.attempt.is_some() || state.status_active {
                return Err(HandlerError::ConnectionBusy);
            }
            state.status_active = true;
            (state.generation, self.status_delay.get())
        };
        let guard = StatusGuard { fixture: self.clone() };
        let started = Instant::now();
        if !delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = ctx.cancelled() => return Err(HandlerError::Connection("codex_unavailable")),
            }
        }
        let budget = self.status_budget.get().saturating_sub(started.elapsed());
        let transport = FakeTransport { scenario: self.scenario.get(), recorder: self.recorder.clone() };
        let result = run_status_check(&transport, FAKE_PACKAGE_VERSION, budget);
        drop(guard);
        if self.state.borrow().generation != generation {
            return Err(HandlerError::Connection("codex_unavailable"));
        }
        match result {
            Ok(status) if status.signed_in && status.method == Some(AuthMethod::Chatgpt) => {
                let mut state = self.state.borrow_mut();
                state.signed_in = true;
                state.method = Some(AuthMethod::Chatgpt);
                Ok(status_json(status))
            }
            Ok(status) if status.method.is_some() => {
                let mut state = self.state.borrow_mut();
                state.signed_in = false;
                state.method = status.method;
                Err(HandlerError::Connection("codex_auth_method_unsupported"))
            }
            Ok(status) if !status.signed_in && status.method.is_none() => {
                let mut state = self.state.borrow_mut();
                state.signed_in = false;
                state.method = None;
                Ok(status_json(status))
            }
            Ok(_) => {
                self.state.borrow_mut().signed_in = false;
                self.state.borrow_mut().method = None;
                Err(HandlerError::Connection("codex_unavailable"))
            }
            Err(error) => {
                self.state.borrow_mut().signed_in = false;
                self.state.borrow_mut().method = None;
                Err(HandlerError::Connection(error.code()))
            }
        }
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
                if !self.state.borrow().signed_in {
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
        parse_login(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        let id = format!("a_{}", random_hex(16));
        let (generation, cancel_rx) = {
            let mut state = self.state.borrow_mut();
            if state.attempt.is_some() || state.status_active {
                return Err(HandlerError::ConnectionBusy);
            }
            state.generation = state.generation.saturating_add(1);
            let generation = state.generation;
            let (cancel, cancel_rx) = watch::channel(false);
            state.attempt = Some(Attempt { id: id.clone(), generation, cancel });
            (generation, cancel_rx)
        };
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
                fixture.timeout(&task_id, generation)
            } else {
                fixture.complete_claude(&task_id, generation)
            };
            if let Some((method, params)) = event {
                let _ = notifier.notify(method, &params).await;
            }
        });
        Ok(json!({"attemptId": id}))
    }

    fn cancel(&self, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let object = exact_object(p, &["attemptId"]).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        if object.len() != 1 {
            return Err(HandlerError::InvalidParamsCode("invalid_params"));
        }
        let id =
            attempt_id(object.get("attemptId").unwrap()).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        let ended = {
            let mut state = self.state.borrow_mut();
            match state.attempt.take() {
                Some(attempt) if attempt.id == id => {
                    let _ = attempt.cancel.send(true);
                    state.generation = state.generation.saturating_add(1);
                    Some(ended_notification(&attempt.id, false, "claude_code_login_cancelled"))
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

    fn complete_claude(&self, id: &str, generation: u64) -> Option<(&'static str, Value)> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        let result = match self.scenario.get().login() {
            Ok(()) => ended_notification(&attempt.id, true, ""),
            Err(e) => ended_notification(&attempt.id, false, e.code()),
        };
        Some(result)
    }

    fn timeout(&self, id: &str, generation: u64) -> Option<(&'static str, Value)> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        state.generation = state.generation.saturating_add(1);
        Some(ended_notification(&attempt.id, false, "claude_code_login_timeout"))
    }

    fn cancel_turns(&self, ctx: &Ctx) {
        self.sessions.cancel_all();
        ctx.cancel_all_permissions();
    }
}

struct FakeTransport {
    scenario: Scenario,
    recorder: Rc<Recorder>,
}

impl CliTransport for FakeTransport {
    fn run(&self, step: Step, deadline: Instant) -> Result<RunOutput, CliError> {
        if Instant::now() >= deadline {
            return Err(CliError::Unavailable);
        }
        let argv: Vec<String> = step.argv().iter().map(|arg| (*arg).to_owned()).collect();
        if step == Step::Version && !self.scenario.trusted() {
            return Err(CliError::Unsafe);
        }
        match step {
            Step::Version => {
                self.recorder.push(RunRecord {
                    step,
                    argv: argv.clone(),
                    exit: Some(0),
                    stdout: self.scenario.version().to_vec(),
                    stderr: Vec::new(),
                });
                Ok(RunOutput { argv, exit: Some(0), stdout: self.scenario.version().to_vec(), stderr: Vec::new() })
            }
            Step::Status => match self.scenario.status() {
                Ok((exit, stderr)) => {
                    self.recorder.push(RunRecord {
                        step,
                        argv: argv.clone(),
                        exit: Some(exit),
                        stdout: Vec::new(),
                        stderr: stderr.to_vec(),
                    });
                    Ok(RunOutput { argv, exit: Some(exit), stdout: Vec::new(), stderr: stderr.to_vec() })
                }
                Err(error) => {
                    self.recorder.push(RunRecord {
                        step,
                        argv: argv.clone(),
                        exit: None,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    });
                    Err(error)
                }
            },
        }
    }
}

fn status_json(status: Status) -> Value {
    let method = if status.signed_in && status.method == Some(AuthMethod::Chatgpt) { "chatgpt" } else { "none" };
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
    (kind == Kind::ClaudeCode).then_some(kind)
}

fn attempt_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let hex = id.strip_prefix("a_")?;
    (hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())).then_some(id)
}

fn ended_notification(attempt_id: &str, ok: bool, code: &str) -> (&'static str, Value) {
    if ok {
        ("_rf/claude/login/ended", json!({"attemptId": attempt_id, "ok": true}))
    } else {
        ("_rf/claude/login/ended", json!({"attemptId": attempt_id, "ok": false, "code": code}))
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
        Rc::new(move |p, ctx| {
            let f = f.clone();
            Box::pin(async move { f.status(p, &ctx).await })
        }),
    );

    let f = fixture.clone();
    engine.register(
        "_rf/claude/login/cancel",
        Rc::new(move |p, ctx| {
            let f = f.clone();
            Box::pin(async move { f.cancel(p, &ctx) })
        }),
    );
}

#[cfg(test)]
#[path = "connection_fixture_tests.rs"]
mod tests;
