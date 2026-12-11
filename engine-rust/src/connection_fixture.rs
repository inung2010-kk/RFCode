//! G4-C1 synthetic connection coordinator (debug `test-provider` only).
//!
//! This is the "fake factory" fixed at the non-default test entry point: a synthetic browser
//! (`_rf/chatgpt/openUrl`), a synthetic Claude CLI (`_rf/claude/login/ended`) and an in-memory
//! `SecretStore`. It never reads the user's HOME, accounts.json, Keychain or network, and it never
//! starts a real provider. The production `Connections` lock table is untouched; production scans
//! still see both provider kinds locked.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::connection::{control_error, exact_object, plain_field, Connections, Kind};
use crate::io::{Ctx, Engine, HandlerError, SessionControl};
use crate::session::Sessions;

/// A synthetic secret that must never reach stdout, stderr, DTOs, argv or a file. The integration
/// test scans the whole engine output for the `rfct_` prefix.
const SECRET_CANARY: &str = "rfct_C1_SYNTHETIC_CANARY_000000000000";
/// The fake browser/CLI finishes quickly; the production 5-minute deadline is unchanged.
const LOGIN_DELAY: Duration = Duration::from_millis(120);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// In-memory SecretStore behind a trait, like the future Keychain adapter. Debug/Display never
/// exist for the stored value; failures are injectable for tests.
trait SecretStore {
    fn put(&self, local_id: &str, secret: Zeroizing<String>) -> Result<(), ()>;
    fn delete(&self, local_id: &str) -> Result<(), ()>;
}

struct MemoryStore {
    values: RefCell<HashMap<String, Zeroizing<String>>>,
    fail_put: Cell<bool>,
    fail_delete: Cell<bool>,
}

impl MemoryStore {
    fn new() -> Self {
        Self { values: RefCell::new(HashMap::new()), fail_put: Cell::new(false), fail_delete: Cell::new(false) }
    }
}

impl SecretStore for MemoryStore {
    fn put(&self, local_id: &str, secret: Zeroizing<String>) -> Result<(), ()> {
        if self.fail_put.replace(false) {
            return Err(());
        }
        self.values.borrow_mut().insert(local_id.to_owned(), secret);
        Ok(())
    }

    fn delete(&self, local_id: &str) -> Result<(), ()> {
        if self.fail_delete.replace(false) {
            return Err(());
        }
        self.values.borrow_mut().remove(local_id);
        Ok(())
    }
}

struct Account {
    local_id: String,
    label: String,
    email: String,
    plan_enabled: bool,
    signed_in: bool,
}

struct Attempt {
    id: String,
    kind: Kind,
    local_id: Option<String>,
    generation: u64,
    cancel: watch::Sender<bool>,
}

struct State {
    accounts: Vec<Account>,
    active_local: Option<String>,
    tombstones: HashSet<String>,
    attempt: Option<Attempt>,
    generation: u64,
    claude_signed_in: bool,
}

pub struct Fixture {
    inner: Rc<Connections>,
    sessions: Rc<Sessions>,
    state: RefCell<State>,
    store: MemoryStore,
    login_delay: Cell<Duration>,
    login_timeout: Cell<Duration>,
}

impl Fixture {
    pub fn new(inner: Rc<Connections>, sessions: Rc<Sessions>) -> Rc<Self> {
        Rc::new(Self {
            inner,
            sessions,
            state: RefCell::new(State {
                accounts: Vec::new(),
                active_local: None,
                tombstones: HashSet::new(),
                attempt: None,
                generation: 0,
                claude_signed_in: false,
            }),
            store: MemoryStore::new(),
            login_delay: Cell::new(LOGIN_DELAY),
            login_timeout: Cell::new(LOGIN_TIMEOUT),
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
        Ok(json!({"version": 1, "kinds": [
            row(Kind::Byok, false, true),
            row(Kind::Preset, false, true),
            row(Kind::ClaudeCode, true, false),
            row(Kind::CodexAppServer, true, false),
        ]}))
    }

    fn list(&self, p: Option<Value>) -> Result<Value, HandlerError> {
        empty_params(p)?;
        let mut value = self.inner.list();
        let signed_in = self.state.borrow().accounts.iter().any(|account| account.signed_in);
        if let Some(rows) = value["kinds"].as_array_mut() {
            for row in rows {
                let kind = row["kind"].as_str().unwrap_or_default().to_owned();
                if kind == Kind::CodexAppServer.name() || kind == Kind::ClaudeCode.name() {
                    row["available"] = Value::Bool(true);
                    row["locked"] = Value::Null;
                }
                if kind == Kind::CodexAppServer.name() {
                    row["signedIn"] = Value::Bool(signed_in);
                }
            }
        }
        Ok(value)
    }

    async fn set(self: &Rc<Self>, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let original = p.clone();
        let (kind, params) = parse_set(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        match kind {
            Kind::Byok | Kind::Preset => {
                let (value, changed) = self.inner.set(original);
                if !changed {
                    if let Some(code) = value.get("code").and_then(Value::as_str) {
                        return Err(control_error(code));
                    }
                }
                if changed {
                    self.cancel_turns(ctx);
                    let _ = ctx.notify("_rf/connection", &value).await;
                }
                Ok(value)
            }
            Kind::ClaudeCode => {
                check_set_params(kind, &params)?;
                Err(HandlerError::Connection("unsupported"))
            }
            Kind::CodexAppServer => {
                let local_id = check_set_params(kind, &params)?;
                let known = self
                    .state
                    .borrow()
                    .accounts
                    .iter()
                    .any(|account| account.signed_in && Some(&account.local_id) == local_id.as_ref());
                if !known {
                    return Err(HandlerError::Connection("chatgpt_signin_required"));
                }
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
                let (value, changed) = self.inner.disconnect(Some(json!({"kind": kind.name()})));
                if !changed {
                    if let Some(code) = value.get("code").and_then(Value::as_str) {
                        return Err(control_error(code));
                    }
                }
                if changed {
                    self.cancel_turns(ctx);
                    let _ = ctx.notify("_rf/connection", &value).await;
                }
                Ok(value)
            }
            Kind::ClaudeCode | Kind::CodexAppServer => {
                self.cancel_turns(ctx);
                Ok(self.inner.status())
            }
        }
    }

    fn start_login(self: &Rc<Self>, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let (kind, local_id) = parse_login(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
        let id = format!("a_{}", random_hex(16));
        let returning = local_id.is_some();
        {
            let mut state = self.state.borrow_mut();
            if state.attempt.is_some() {
                return Err(HandlerError::ConnectionBusy);
            }
            if let Some(local_id) = &local_id {
                let known = state.accounts.iter().any(|account| &account.local_id == local_id);
                if !known {
                    return Err(HandlerError::Connection("chatgpt_signin_required"));
                }
            }
            if let Some(local_id) = &local_id {
                state.tombstones.remove(local_id);
            }
            state.generation = state.generation.saturating_add(1);
            let generation = state.generation;
            let (cancel, cancel_rx) = watch::channel(false);
            state.attempt = Some(Attempt { id: id.clone(), kind, local_id, generation, cancel });

            if kind == Kind::CodexAppServer {
                // The ack enters the output queue first; the dispatcher sends this only after it.
                ctx.reply_then("_rf/chatgpt/openUrl", &json!({"attemptId": id, "url": fake_authorize_url(returning)}));
            }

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
                let events = if timed_out {
                    fixture.timeout(&task_id, generation)
                } else {
                    fixture.complete(&task_id, generation)
                };
                if let Some(events) = events {
                    for (method, params) in events {
                        let _ = notifier.notify(method, &params).await;
                    }
                }
            });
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
                    Some(ended_notification(kind, &attempt.id, false, cancelled_code(kind)))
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

    async fn accounts(self: &Rc<Self>, method: &str, p: Option<Value>, ctx: &Ctx) -> Result<Value, HandlerError> {
        let object = parse_accounts(method, p)?;
        match method {
            "_rf/chatgpt/accounts/list" => {
                let state = self.state.borrow();
                let accounts: Vec<Value> = state
                    .accounts
                    .iter()
                    .map(|account| {
                        json!({
                            "localId": account.local_id,
                            "label": account.label,
                            "email": account.email,
                            "planEnabled": account.plan_enabled,
                            "active": state.active_local.as_deref() == Some(account.local_id.as_str())
                        })
                    })
                    .collect();
                Ok(json!({"accounts": accounts}))
            }
            "_rf/chatgpt/accounts/setActive" => {
                let local_id = plain_field(object.get("localId").unwrap())
                    .ok_or(HandlerError::InvalidParamsCode("invalid_params"))?
                    .to_owned();
                {
                    let mut state = self.state.borrow_mut();
                    let known = state.accounts.iter().any(|account| account.local_id == local_id && account.signed_in);
                    if !known {
                        return Err(HandlerError::Connection("chatgpt_signin_required"));
                    }
                    state.active_local = Some(local_id);
                }
                self.cancel_turns(ctx);
                Ok(self.inner.status())
            }
            "_rf/chatgpt/accounts/rename" => {
                let local_id = plain_field(object.get("localId").unwrap())
                    .ok_or(HandlerError::InvalidParamsCode("invalid_params"))?
                    .to_owned();
                let label = plain_field(object.get("label").unwrap())
                    .ok_or(HandlerError::InvalidParamsCode("invalid_params"))?
                    .to_owned();
                let mut state = self.state.borrow_mut();
                let account = state
                    .accounts
                    .iter_mut()
                    .find(|account| account.local_id == local_id)
                    .ok_or(HandlerError::Connection("chatgpt_signin_required"))?;
                account.label = label;
                Ok(json!({}))
            }
            "_rf/chatgpt/accounts/signOut" => {
                let local_id = plain_field(object.get("localId").unwrap())
                    .ok_or(HandlerError::InvalidParamsCode("invalid_params"))?
                    .to_owned();
                let mut state = self.state.borrow_mut();
                if !state.accounts.iter().any(|account| account.local_id == local_id) {
                    return Err(HandlerError::Connection("chatgpt_signin_required"));
                }
                if state.attempt.as_ref().is_some_and(|attempt| attempt.local_id.as_deref() == Some(local_id.as_str()))
                {
                    if let Some(attempt) = state.attempt.take() {
                        let _ = attempt.cancel.send(true);
                    }
                    state.generation = state.generation.saturating_add(1);
                }
                state.tombstones.insert(local_id.clone());
                if state.active_local.as_deref() == Some(local_id.as_str()) {
                    state.active_local = None;
                }
                if let Some(account) = state.accounts.iter_mut().find(|account| account.local_id == local_id) {
                    account.signed_in = false;
                }
                drop(state);
                self.cancel_turns(ctx);
                let local_deleted = self.store.delete(&local_id).is_ok();
                Ok(json!({"remoteRevoked": true, "localDeleted": local_deleted}))
            }
            _ => Err(HandlerError::InvalidParamsCode("invalid_params")),
        }
    }

    fn complete(&self, id: &str, generation: u64) -> Option<Vec<(&'static str, Value)>> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        match attempt.kind {
            Kind::CodexAppServer => {
                let local_id = match attempt.local_id {
                    Some(local_id) => {
                        if !state.accounts.iter().any(|account| account.local_id == local_id) {
                            return Some(vec![ended_notification(
                                Kind::CodexAppServer,
                                &attempt.id,
                                false,
                                "chatgpt_signin_required",
                            )]);
                        }
                        state.tombstones.remove(&local_id);
                        local_id
                    }
                    None => new_local_id(),
                };
                if self.store.put(&local_id, Zeroizing::new(SECRET_CANARY.to_owned())).is_err() {
                    // A failed store must not leave a signed-in account behind.
                    return Some(vec![ended_notification(
                        Kind::CodexAppServer,
                        &attempt.id,
                        false,
                        "chatgpt_storage_failed",
                    )]);
                }
                match state.accounts.iter_mut().find(|account| account.local_id == local_id) {
                    Some(account) => account.signed_in = true,
                    None => state.accounts.push(Account {
                        local_id: local_id.clone(),
                        label: "Test account".to_owned(),
                        email: "test@example.invalid".to_owned(),
                        plan_enabled: true,
                        signed_in: true,
                    }),
                }
                if state.active_local.is_none() {
                    state.active_local = Some(local_id.clone());
                }
                Some(vec![ended_notification(Kind::CodexAppServer, &attempt.id, true, &local_id)])
            }
            Kind::ClaudeCode => {
                state.claude_signed_in = true;
                Some(vec![("_rf/claude/login/ended", json!({"attemptId": attempt.id, "ok": true}))])
            }
            Kind::Byok | Kind::Preset => None,
        }
    }

    fn timeout(&self, id: &str, generation: u64) -> Option<Vec<(&'static str, Value)>> {
        let mut state = self.state.borrow_mut();
        let attempt = state.attempt.take()?;
        if attempt.id != id || attempt.generation != generation {
            state.attempt = Some(attempt);
            return None;
        }
        state.generation = state.generation.saturating_add(1);
        Some(vec![ended_notification(attempt.kind, &attempt.id, false, timeout_code(attempt.kind))])
    }

    fn cancel_turns(&self, ctx: &Ctx) {
        self.sessions.cancel_all();
        ctx.cancel_all_permissions();
    }

    #[cfg(test)]
    fn fail_next_put(&self) {
        self.store.fail_put.set(true);
    }

    #[cfg(test)]
    fn fail_next_delete(&self) {
        self.store.fail_delete.set(true);
    }

    #[cfg(test)]
    fn store_has(&self, local_id: &str) -> bool {
        self.store.values.borrow().contains_key(local_id)
    }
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

/// `claude_code {model?}`, `codex_app_server {localId,model?}`. Unknown fields and wrong types are
/// `invalid_params`; returns the codex localId when present.
fn check_set_params(kind: Kind, params: &Map<String, Value>) -> Result<Option<String>, HandlerError> {
    let allowed: &[&str] = match kind {
        Kind::ClaudeCode => &["model"],
        Kind::CodexAppServer => &["localId", "model"],
        _ => return Err(HandlerError::InvalidParamsCode("invalid_params")),
    };
    if params.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(HandlerError::InvalidParamsCode("invalid_params"));
    }
    for value in params.values() {
        plain_field(value).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
    }
    match kind {
        Kind::CodexAppServer => params
            .get("localId")
            .and_then(plain_field)
            .map(str::to_owned)
            .map(Some)
            .ok_or(HandlerError::InvalidParamsCode("invalid_params")),
        _ => Ok(None),
    }
}

fn parse_login(p: Option<Value>) -> Option<(Kind, Option<String>)> {
    let object = exact_object(p, &["kind", "localId"])?;
    let kind = Kind::parse(object.get("kind")?.as_str()?)?;
    match kind {
        Kind::CodexAppServer => {
            let local_id = match object.get("localId") {
                Some(value) => Some(plain_field(value)?.to_owned()),
                None => None,
            };
            Some((kind, local_id))
        }
        Kind::ClaudeCode => {
            if object.contains_key("localId") {
                return None;
            }
            Some((kind, None))
        }
        Kind::Byok | Kind::Preset => None,
    }
}

fn parse_accounts(method: &str, p: Option<Value>) -> Result<Map<String, Value>, HandlerError> {
    let allowed: &[&str] = match method {
        "_rf/chatgpt/accounts/list" => &[],
        "_rf/chatgpt/accounts/rename" => &["localId", "label"],
        _ => &["localId"],
    };
    let object = exact_object(p, allowed).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
    match method {
        "_rf/chatgpt/accounts/list" => {
            if object.is_empty() {
                Ok(object)
            } else {
                Err(HandlerError::InvalidParamsCode("invalid_params"))
            }
        }
        "_rf/chatgpt/accounts/rename" => {
            if object.len() == 2
                && plain_field(object.get("localId").unwrap()).is_some()
                && plain_field(object.get("label").unwrap()).is_some()
            {
                Ok(object)
            } else {
                Err(HandlerError::InvalidParamsCode("invalid_params"))
            }
        }
        _ => {
            if object.len() == 1 && plain_field(object.get("localId").unwrap()).is_some() {
                Ok(object)
            } else {
                Err(HandlerError::InvalidParamsCode("invalid_params"))
            }
        }
    }
}

fn attempt_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let hex = id.strip_prefix("a_")?;
    (hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())).then_some(id)
}

fn ended_notification(kind: Kind, attempt_id: &str, ok: bool, code: &str) -> (&'static str, Value) {
    match kind {
        Kind::CodexAppServer if ok => {
            ("_rf/chatgpt/login/ended", json!({"attemptId": attempt_id, "ok": true, "localId": code}))
        }
        Kind::CodexAppServer => {
            ("_rf/chatgpt/login/ended", json!({"attemptId": attempt_id, "ok": false, "code": code}))
        }
        _ if ok => ("_rf/claude/login/ended", json!({"attemptId": attempt_id, "ok": true})),
        _ => ("_rf/claude/login/ended", json!({"attemptId": attempt_id, "ok": false, "code": code})),
    }
}

fn cancelled_code(kind: Kind) -> &'static str {
    match kind {
        Kind::CodexAppServer => "chatgpt_login_cancelled",
        _ => "claude_code_login_cancelled",
    }
}

fn timeout_code(kind: Kind) -> &'static str {
    match kind {
        Kind::CodexAppServer => "chatgpt_login_timeout",
        _ => "claude_code_login_timeout",
    }
}

fn fake_authorize_url(returning: bool) -> String {
    // Synthetic browser URL from the ADR-0003 canonical builder (`auth::chatgpt::Attempt::authorize_url`),
    // so this fixture cannot drift from the URL the app's strict opener accepts. It never carries a
    // token, PKCE verifier or authorization code.
    let account = if returning {
        crate::auth::chatgpt::Account::Returning { client_id: "oaiapp_fixture".to_owned(), email: None }
    } else {
        crate::auth::chatgpt::Account::New
    };
    let attempt = crate::auth::chatgpt::Attempt::new(account, "urn:uuid:00000000-0000-4000-8000-000000000000", 1455)
        .expect("synthetic authorize attempt");
    attempt.authorize_url("https://auth.openai.com/api/accounts/authorize")
}

fn new_local_id() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex = hex(&b);
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    let _ = getrandom::fill(&mut b);
    hex(&b)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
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

    for (method, kind) in
        [("_rf/chatgpt/login/cancel", Kind::CodexAppServer), ("_rf/claude/login/cancel", Kind::ClaudeCode)]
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

    for method in [
        "_rf/chatgpt/accounts/list",
        "_rf/chatgpt/accounts/setActive",
        "_rf/chatgpt/accounts/rename",
        "_rf/chatgpt/accounts/signOut",
    ] {
        let f = fixture.clone();
        engine.register(
            method,
            Rc::new(move |p, ctx| {
                let f = f.clone();
                Box::pin(async move { f.accounts(method, p, &ctx).await })
            }),
        );
    }
}

#[cfg(test)]
#[path = "connection_fixture_tests.rs"]
mod tests;
