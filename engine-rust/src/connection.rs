//! Connection layer (ADR 0005, E-C1): the kinds, the chosen connection and its state, and the release lock.
//! §5.1: `Connections::open_kind` is the one place that checks `LOCKS`, and the only way to get an `Opened`,
//! which is the only way to build anything for a kind. `_rf/setConnection`, `_rf/login`, `_rf/chatgpt/*`,
//! `_rf/disconnect`, the restore at start and every `session/prompt` turn go through it.
//! Responses carry codes only, never request text (§4.2, #59 L3).
//! E-C1a (this): the layer and the turn path. E-C1b: the JSON-RPC methods, `_rf/connection`, the saved
//! connection and its restore at start.

use crate::prompt::{Model, Pick};
use serde_json::{json, Map, Value};
use std::{cell::Cell, cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Byok,
    CodexAppServer,
    ClaudeCode,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Byok, Kind::CodexAppServer, Kind::ClaudeCode];
    pub fn name(self) -> &'static str {
        match self {
            Kind::Byok => "byok",
            Kind::CodexAppServer => "codex_app_server",
            Kind::ClaudeCode => "claude_code",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Kind::Byok => "API key",
            Kind::CodexAppServer => "ChatGPT",
            Kind::ClaudeCode => "Claude Code",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == s)
    }
    /// `_rf/setConnection` params (§2.1): the allowed fields and whether each is required.
    fn fields(self) -> &'static [(&'static str, bool)] {
        match self {
            Kind::Byok => &[("presetId", false), ("baseUrl", false), ("model", true)],
            Kind::CodexAppServer => &[("localId", true), ("model", false)],
            Kind::ClaudeCode => &[("model", false)],
        }
    }
}

/// Release gates (ADR 0005 §5.2). A build-time constant: no file, env or JSON-RPC request changes it.
/// Unlocking a kind is a PR that removes its line and nothing else (§5.3).
pub const LOCKS: &[(Kind, &str)] =
    &[(Kind::ClaudeCode, "RFCODE-RELEASE-GATES 1-3"), (Kind::CodexAppServer, "ADR-0003 §10")];

pub const LOCKED: &str = "connection_locked";
const MAX_FIELD_BYTES: usize = 256;

pub fn is_locked(kind: Kind) -> bool {
    LOCKS.iter().any(|(k, _)| *k == kind) && !dev_unlocked(kind)
}

/// §5.1 / #59 L1: only a build with both the `dev-unlock` feature and debug assertions reads the env.
#[cfg(all(feature = "dev-unlock", debug_assertions))]
fn dev_unlocked(kind: Kind) -> bool {
    std::env::var("RF_ENGINE_DEV_UNLOCK").is_ok_and(|v| v == kind.name())
}
#[cfg(not(all(feature = "dev-unlock", debug_assertions)))]
fn dev_unlocked(_: Kind) -> bool {
    false
}

/// Builds a kind's model. Only an `Opened` (so only after `open_kind`'s lock check) can call it.
pub trait Opener {
    fn build(&self, kind: Kind, params: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str>;
}

/// The engine's opener until the kinds are wired (BYOK E-C2, codex and claude_code E-C3).
pub struct Unwired;
impl Opener for Unwired {
    fn build(&self, _: Kind, _: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        Err("unsupported")
    }
}

/// Proof that the lock check passed for `kind`. Its fields are private, so only `open_kind` makes one.
pub struct Opened<'a> {
    kind: Kind,
    opener: &'a dyn Opener,
}
impl Opened<'_> {
    pub fn model(&self, params: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        self.opener.build(self.kind, params)
    }
}

struct Active {
    kind: Kind,
    params: Map<String, Value>,
    state: Result<(), &'static str>,
}

pub struct Connections {
    opener: Box<dyn Opener>,
    seq: Cell<u64>,
    active: RefCell<Option<Active>>,
}

impl Connections {
    /// Starts with no connection. Restoring the saved one (through `open_kind`) comes with the store (E-C1b).
    pub fn new(opener: Box<dyn Opener>) -> Rc<Self> {
        Rc::new(Connections { opener, seq: Cell::new(0), active: RefCell::new(None) })
    }

    /// The single lock check (ADR 0005 §5.1).
    fn open_kind(&self, kind: Kind) -> Result<Opened<'_>, &'static str> {
        if is_locked(kind) {
            return Err(LOCKED);
        }
        Ok(Opened { kind, opener: self.opener.as_ref() })
    }

    /// For `session/prompt`: the active connection, opened again on every turn.
    pub fn picker(self: &Rc<Self>) -> Pick {
        let c = self.clone();
        Rc::new(move || c.turn_model())
    }

    fn turn_model(&self) -> Result<Rc<dyn Model>, &'static str> {
        let (kind, params) = match &*self.active.borrow() {
            None => return Err("no_connection"),
            Some(a) => (a.kind, a.params.clone()),
        };
        self.open_kind(kind)?.model(&params)
    }

    pub fn status(&self) -> Value {
        let mut s = json!({"seq": self.seq.get(), "kind": null, "state": "none"});
        if let Some(a) = &*self.active.borrow() {
            s["kind"] = a.kind.name().into();
            s["state"] = if a.state.is_ok() { "ready" } else { "error" }.into();
            if let Err(code) = a.state {
                s["code"] = code.into();
            }
            if let Some(m) = a.params.get("model") {
                s["model"] = m.clone();
            }
        }
        s
    }

    /// A refused request: nothing ran, the active connection and `seq` are unchanged.
    fn refusal(&self, kind: Option<Kind>, code: &str) -> Value {
        json!({"seq": self.seq.get(), "kind": kind.map(Kind::name), "state": "error", "code": code})
    }

    fn change(&self, active: Option<Active>) -> Value {
        *self.active.borrow_mut() = active;
        self.seq.set(self.seq.get() + 1);
        self.status()
    }

    pub fn list(&self) -> Value {
        let kinds: Vec<Value> = Kind::ALL
            .iter()
            .map(|&k| {
                let locked = is_locked(k);
                json!({"kind": k.name(), "available": !locked,
                       "locked": if locked { Some("release_gate") } else { None }, "label": k.label()})
            })
            .collect();
        json!({"kinds": kinds, "active": self.status()})
    }

    /// `_rf/setConnection {kind, params}`. Returns the Status and whether it changed.
    pub fn set(&self, p: Option<Value>) -> (Value, bool) {
        let Some((kind, params)) = parse_set(p) else { return (self.refusal(None, "invalid_params"), false) };
        let opened = match self.open_kind(kind) {
            Ok(o) => o,
            Err(code) => return (self.refusal(Some(kind), code), false),
        };
        let Some(params) = check_params(kind, params) else {
            return (self.refusal(Some(kind), "invalid_params"), false);
        };
        let state = opened.model(&params).map(drop);
        (self.change(Some(Active { kind, params, state })), true)
    }

    /// `_rf/disconnect {kind}`: drops the active connection if it is that kind.
    pub fn disconnect(&self, p: Option<Value>) -> (Value, bool) {
        let Some(kind) = only_kind(p.as_ref(), &["kind"]) else { return (self.refusal(None, "invalid_params"), false) };
        if let Err(code) = self.open_kind(kind) {
            return (self.refusal(Some(kind), code), false);
        }
        if self.active.borrow().as_ref().map(|a| a.kind) != Some(kind) {
            return (self.status(), false);
        }
        (self.change(None), true)
    }

    /// `_rf/login` and `_rf/chatgpt/*`: the codex kind's account store. Not wired until E-C3.
    pub fn chatgpt(&self, kind: Option<Kind>) -> Value {
        match kind.filter(|k| *k == Kind::CodexAppServer) {
            None => self.refusal(None, "invalid_params"),
            Some(k) => match self.open_kind(k) {
                Err(code) => self.refusal(Some(k), code),
                Ok(_) => self.refusal(Some(k), "unsupported"),
            },
        }
    }
}

/// Exactly `{kind, params: {}}`: unknown fields or a non-object are `invalid_params`.
fn parse_set(p: Option<Value>) -> Option<(Kind, Map<String, Value>)> {
    let Value::Object(mut o) = p? else { return None };
    let Value::Object(params) = o.remove("params")? else { return None };
    let kind = only_kind(Some(&Value::Object(o)), &["kind"])?;
    Some((kind, params))
}

/// The `kind` of an object whose fields are all in `allowed`.
fn only_kind(p: Option<&Value>, allowed: &[&str]) -> Option<Kind> {
    let o = p?.as_object()?;
    if o.keys().any(|k| !allowed.contains(&k.as_str())) {
        return None;
    }
    Kind::parse(o.get("kind")?.as_str()?)
}

fn check_params(kind: Kind, params: Map<String, Value>) -> Option<Map<String, Value>> {
    let fields = kind.fields();
    for (k, v) in &params {
        fields.iter().find(|(f, _)| f == k)?;
        v.as_str().filter(|s| !s.is_empty() && s.len() <= MAX_FIELD_BYTES)?;
    }
    if fields.iter().any(|(f, req)| *req && !params.contains_key(*f)) {
        return None;
    }
    // BYOK: a preset or a base URL, not both (RF-ENGINE-ARCH §3.6).
    if kind == Kind::Byok && params.contains_key("presetId") == params.contains_key("baseUrl") {
        return None;
    }
    Some(params)
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
