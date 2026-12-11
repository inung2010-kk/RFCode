//! Connection layer (ADR 0005, E-C1): the kinds, the chosen connection and its state, and the release lock.
//! §5.1: `Connections::open_kind` is the one place that checks `LOCKS`, and the only way to get an `Opened`,
//! which is the only way to build anything for a kind. `_rf/setConnection`, `_rf/login`, `_rf/chatgpt/*`,
//! `_rf/disconnect`, the restore at start and every `session/prompt` turn go through it.
//! Responses carry codes only, never request text (§4.2, #59 L3).

use crate::io::{AsyncHandler, Engine, HandlerError};
use crate::prompt::{handler_from, Model, OpenError, Opening, Pick};
use crate::session::Sessions;
use crate::workspace::WorkspaceState;
use serde_json::{json, Map, Value};
use std::{cell::Cell, cell::RefCell, path::PathBuf, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Byok,
    /// A shipped preset by id (E13c, #82 LOW): its own kind, so a preset is never saved as a BYOK connection.
    Preset,
    CodexAppServer,
    ClaudeCode,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Byok, Kind::Preset, Kind::CodexAppServer, Kind::ClaudeCode];
    pub fn name(self) -> &'static str {
        match self {
            Kind::Byok => "byok",
            Kind::Preset => "preset",
            Kind::CodexAppServer => "codex_app_server",
            Kind::ClaudeCode => "claude_code",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Kind::Byok => "API key",
            Kind::Preset => "Preset",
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
            Kind::Byok => &[("baseUrl", true), ("model", true)],
            Kind::Preset => &[("presetId", true), ("model", true)],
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
const MAX_STORE_BYTES: u64 = 16 * 1024;
/// ADR 0003 §4.2 `chatgpt/accounts.json`, read for `signedIn` only.
const MAX_ACCOUNTS_BYTES: u64 = 64 * 1024;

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
    /// `unlocked` is `open_kind`'s proof for the kind; the provider constructors that start a model take it.
    fn build(&self, unlocked: &Unlocked, params: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str>;
}

/// Proof that `open_kind` let `kind` through (§5.1). Only this module makes one (GUARD3 #68 L1), and the
/// constructors that start `claude` or codex require it, so neither can start where the lock was not checked.
pub struct Unlocked {
    kind: Kind,
}
impl Unlocked {
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// For the provider integration tests only (GUARD3 #77 L1): `test-support` is turned on by the
    /// dev-dependency on this crate, so app builds lack it, and release builds lack it even if they turn it on.
    /// No JSON-RPC or env path reaches it.
    #[cfg(all(feature = "test-support", debug_assertions))]
    #[doc(hidden)]
    pub fn for_tests(kind: Kind) -> Self {
        Unlocked { kind }
    }
}

/// The engine's opener. claude_code: `claude` is detected again on every build, so at `setConnection` and
/// at the start of every turn (§3); its turn is not wired yet (E-C3b) and ends `_rf/error unsupported`.
/// BYOK (E-C2) and codex are not wired. (The name stays until the last kind is wired: main.rs is shared.)
pub struct Unwired;
impl Opener for Unwired {
    fn build(&self, unlocked: &Unlocked, _: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        match unlocked.kind {
            #[cfg(unix)]
            Kind::ClaudeCode => claude_code(std::env::var_os("HOME").filter(|h| !h.is_empty()), SYSTEM_PATHS),
            _ => Err("unsupported"),
        }
    }
}

#[cfg(unix)]
use crate::provider::claude_code::{detect::detect, detect::SYSTEM_PATHS, Code};

/// ADR 0002 §5: no custom path yet (§2.1 params are `{model?}`), so `~/.local/bin` then `system`.
#[cfg(unix)]
fn claude_code(home: Option<std::ffi::OsString>, system: &[&str]) -> Result<Rc<dyn Model>, &'static str> {
    let home = PathBuf::from(home.ok_or(Code::Failed.code())?);
    detect(None, &home, system).map_err(|e| Code::from(e).code())?;
    Ok(Rc::new(NotWired))
}

/// A detected claude_code whose turn is not wired yet (E-C3b): no process is started.
#[cfg(unix)]
struct NotWired;
#[cfg(unix)]
impl Model for NotWired {
    fn open(&self, _: &str) -> Opening {
        Box::pin(async { Err(OpenError::NotWired) })
    }
}

/// Proof that the lock check passed for `kind`. Its fields are private, so only `open_kind` makes one.
pub struct Opened<'a> {
    kind: Kind,
    opener: &'a dyn Opener,
}
impl Opened<'_> {
    pub fn model(&self, params: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        self.opener.build(&Unlocked { kind: self.kind }, params)
    }
}

struct Active {
    kind: Kind,
    params: Map<String, Value>,
    state: Result<(), &'static str>,
}

pub struct Connections {
    opener: Box<dyn Opener>,
    store: Option<PathBuf>,
    /// `presets.json` (E13a): the app bundle's, by the engine's realpath; `None` outside a `.app`.
    presets: Option<PathBuf>,
    seq: Cell<u64>,
    active: RefCell<Option<Active>>,
    /// Debug test-provider binaries may advertise their synthetic policy; compiled out of release.
    #[cfg(feature = "test-provider")]
    fixture_policy: Cell<bool>,
}

/// `~/Library/Application Support/RF Code/engine/connection.json`: kind and params only, never a secret.
pub fn default_store() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join("Library/Application Support/RF Code/engine/connection.json"))
}

/// G2 test engine policy: the local synthetic connection can chat under `fixture`; login kinds
/// stay closed. Only compiled with `test-provider`, so release `capabilities` is unchanged.
#[cfg(feature = "test-provider")]
fn fixture_capabilities() -> Value {
    let kinds: Vec<Value> = Kind::ALL
        .iter()
        .map(|&kind| {
            let chat = matches!(kind, Kind::Byok | Kind::Preset);
            json!({
                "kind": kind.name(),
                "canLogin": false,
                "canChat": chat,
                "executionPolicy": if chat { "fixture" } else { "disabled" }
            })
        })
        .collect();
    json!({"version": 1, "kinds": kinds})
}

/// `(Status, changed, refusal)`: the refusal code is `Some` only when nothing ran. A no-op
/// (unchanged Status) is not a refusal even if the Status carries an `error` code.
pub type Change = (Value, bool, Option<&'static str>);

impl Connections {
    /// Restores the saved active connection through `open_kind` (§5.1): a locked kind starts as `none`
    /// and the saved value stays, so a build where it is unlocked restores it again.
    pub fn new(opener: Box<dyn Opener>, store: Option<PathBuf>) -> Rc<Self> {
        let presets = std::env::current_exe().ok().and_then(|e| crate::presets::bundle_path(&e));
        Self::with_presets(opener, store, presets)
    }

    /// `new` with the presets file given (tests, and an engine that is not in a `.app`).
    pub fn with_presets(opener: Box<dyn Opener>, store: Option<PathBuf>, presets: Option<PathBuf>) -> Rc<Self> {
        let c = Connections {
            opener,
            store,
            presets,
            seq: Cell::new(0),
            active: RefCell::new(None),
            #[cfg(feature = "test-provider")]
            fixture_policy: Cell::new(false),
        };
        if let Some((kind, params)) = c.load() {
            if let Ok(o) = c.open_kind(kind) {
                let state = c.build(&o, &params).map(drop);
                *c.active.borrow_mut() = Some(Active { kind, params, state });
            }
        }
        Rc::new(c)
    }

    /// The single lock check (ADR 0005 §5.1).
    fn open_kind(&self, kind: Kind) -> Result<Opened<'_>, &'static str> {
        if is_locked(kind) {
            return Err(LOCKED);
        }
        Ok(Opened { kind, opener: self.opener.as_ref() })
    }

    /// For `session/prompt`: the active connection, opened again on every turn.
    pub(crate) fn picker(self: &Rc<Self>) -> Pick {
        let c = self.clone();
        Rc::new(move || c.turn_model())
    }

    fn turn_model(&self) -> Result<Rc<dyn Model>, &'static str> {
        let (kind, params) = match &*self.active.borrow() {
            None => return Err("no_connection"),
            Some(a) => (a.kind, a.params.clone()),
        };
        self.build(&self.open_kind(kind)?, &params)
    }

    /// E13b/E13c (RF-ENGINE-ARCH §3.6): a `preset` `{presetId, model}` is saved and kept as it is; the address
    /// is looked up in `presets.json` (integrity checked, E13a) on every build, so it never reaches the store,
    /// a Status or the app, and the opener gets `{baseUrl, model}` like a direct connection.
    fn resolve(&self, kind: Kind, params: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
        let Some(id) = params.get("presetId").filter(|_| kind == Kind::Preset) else { return Ok(params.clone()) };
        let presets = crate::presets::load(self.presets.as_deref()).map_err(|e| e.code())?;
        let preset = presets.get(id.as_str().unwrap_or_default()).ok_or("invalid_params")?;
        let mut out = params.clone();
        out.remove("presetId");
        out.insert("baseUrl".into(), preset.base_url().into());
        Ok(out)
    }

    /// The preset `[{id, label}]` list, if this engine's `presets.json` passes the integrity check.
    pub fn preset_list(&self) -> Option<Value> {
        crate::presets::load(self.presets.as_deref()).ok().map(|p| p.list())
    }

    fn build(&self, opened: &Opened, params: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        opened.model(&self.resolve(opened.kind, params)?)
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

    /// G4-C1 `_rf/connection/capabilities`: a build/policy snapshot, never a Ready claim.
    /// `executionPolicy` is one of `disabled|fixture|text_only`; no `tools` value is issued.
    pub fn capabilities(&self) -> Value {
        #[cfg(feature = "test-provider")]
        if self.fixture_policy.get() {
            return fixture_capabilities();
        }
        let kinds: Vec<Value> = Kind::ALL
            .iter()
            .map(|&kind| {
                // C1 production has no real login/adapter yet: every kind is closed. The debug
                // `rf-engine-c1-test` binary replaces this snapshot with its fixture policy.
                json!({
                    "kind": kind.name(),
                    "canLogin": false,
                    "canChat": false,
                    "executionPolicy": "disabled"
                })
            })
            .collect();
        json!({"version": 1, "kinds": kinds})
    }

    /// Debug `rf-engine-g2-test` only: the synthetic byok connection can chat, under `fixture`.
    /// Never settable in a release build (the method and field are compiled out).
    #[cfg(feature = "test-provider")]
    pub fn use_fixture_capabilities(&self) {
        self.fixture_policy.set(true);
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
                let mut row = json!({"kind": k.name(), "available": !locked,
                       "locked": if locked { Some("release_gate") } else { None }, "label": k.label()});
                // ADR 0005 §2.3: the ChatGPT row only, and only when open (a locked kind's store is not read).
                if k == Kind::CodexAppServer && self.open_kind(k).is_ok() {
                    row["signedIn"] = self.chatgpt_signed_in().into();
                }
                row
            })
            .collect();
        json!({"kinds": kinds, "active": self.status()})
    }

    /// `_rf/setConnection {kind, params}`. Returns the Status, whether it changed, and the refusal
    /// code when nothing ran. A legitimate no-op (unchanged Status) has no refusal even if the
    /// current active connection is in an `error` state and its Status carries a `code`.
    pub fn set(&self, p: Option<Value>) -> Change {
        let Some((kind, params)) = parse_set(p) else {
            return (self.refusal(None, "invalid_params"), false, Some("invalid_params"));
        };
        let opened = match self.open_kind(kind) {
            Ok(o) => o,
            Err(code) => return (self.refusal(Some(kind), code), false, Some(code)),
        };
        let Some(params) = check_params(kind, params) else {
            return (self.refusal(Some(kind), "invalid_params"), false, Some("invalid_params"));
        };
        // A preset that is unknown or fails the integrity check refuses the request: nothing saved or changed.
        let resolved = match self.resolve(kind, &params) {
            Ok(r) => r,
            Err(code) => return (self.refusal(Some(kind), code), false, Some(code)),
        };
        let mut state = opened.model(&resolved).map(drop);
        if state.is_ok() && !self.save(Some((kind, &params))) {
            state = Err("storage_failed");
        }
        (self.change(Some(Active { kind, params, state })), true, None)
    }

    /// `_rf/disconnect {kind}`: drops the active connection if it is that kind. Disconnecting a kind
    /// that is not active is a no-op: it returns the unchanged Status with no refusal, even when that
    /// Status is an `error` with a `code`.
    pub fn disconnect(&self, p: Option<Value>) -> Change {
        let Some(kind) = only_kind(p.as_ref(), &["kind"]) else {
            return (self.refusal(None, "invalid_params"), false, Some("invalid_params"));
        };
        if let Err(code) = self.open_kind(kind) {
            return (self.refusal(Some(kind), code), false, Some(code));
        }
        if self.active.borrow().as_ref().map(|a| a.kind) != Some(kind) {
            return (self.status(), false, None);
        }
        if !self.save(None) {
            return (self.refusal(Some(kind), "storage_failed"), false, Some("storage_failed"));
        }
        (self.change(None), true, None)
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

    /// `signedIn` (ADR 0005 §2.3, #81 LOW-2): an account in the engine data folder's `chatgpt/accounts.json`
    /// (ADR 0003 §4.2, not a secret) with `signed_in: true`. The file only: no keychain, no network, no
    /// token, name or count leaves this function. Missing, too large or unreadable is false.
    fn chatgpt_signed_in(&self) -> bool {
        let Some(dir) = self.store.as_ref().and_then(|p| p.parent()) else { return false };
        let Ok(f) = std::fs::File::open(dir.join("chatgpt/accounts.json")) else { return false };
        let mut text = String::new();
        let read = std::io::Read::read_to_string(&mut std::io::Read::take(f, MAX_ACCOUNTS_BYTES + 1), &mut text);
        if read.is_err() || text.len() as u64 > MAX_ACCOUNTS_BYTES {
            return false;
        }
        let file: Option<Value> = serde_json::from_str(&text).ok();
        let accounts = file.as_ref().and_then(|v| v.get("accounts")?.as_array());
        accounts.is_some_and(|a| a.iter().any(|x| x.get("signed_in") == Some(&Value::Bool(true))))
    }

    fn load(&self) -> Option<(Kind, Map<String, Value>)> {
        let path = self.store.as_ref()?;
        let f = std::fs::File::open(path).ok()?;
        let mut text = String::new();
        let read = std::io::Read::read_to_string(&mut std::io::Read::take(f, MAX_STORE_BYTES), &mut text);
        let parsed = read.ok().and_then(|_| parse_set(serde_json::from_str(&text).ok()));
        let checked = parsed.map(migrate).and_then(|(m, kind, params)| Some((m, kind, check_params(kind, params)?)));
        // E13c: a migrated value is written back in the new form once (a failed write is retried next start).
        if let Some((true, kind, params)) = &checked {
            self.save(Some((*kind, params)));
        }
        let checked = checked.map(|(_, kind, params)| (kind, params));
        // GUARD3 #74 L1: a saved value that fails the check (say, a baseUrl with userinfo from an older build)
        // is removed, not kept in plain text. A locked but valid kind is kept (L1b).
        if checked.is_none() {
            self.save(None);
        }
        checked
    }

    /// Temp file (0600) + rename; `None` removes the file. A store-less engine (no HOME) saves nothing.
    fn save(&self, active: Option<(Kind, &Map<String, Value>)>) -> bool {
        let Some(path) = &self.store else { return true };
        let Some((kind, params)) = active else {
            return std::fs::remove_file(path)
                .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
                .is_ok();
        };
        let text = json!({"kind": kind.name(), "params": params}).to_string();
        write_private(path, text.as_bytes()).is_ok()
    }
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let tmp = path.with_extension("tmp");
    // GUARD3 #69 L1: a fresh file every time, so the mode always applies and a planted link is not followed.
    std::fs::remove_file(&tmp).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}
#[cfg(not(unix))]
fn write_private(_: &std::path::Path, _: &[u8]) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Exactly `{kind, params: {}}`: unknown fields or a non-object are `invalid_params`.
fn parse_set(p: Option<Value>) -> Option<(Kind, Map<String, Value>)> {
    let Value::Object(mut o) = p? else { return None };
    let Value::Object(params) = o.remove("params")? else { return None };
    let kind = only_kind(Some(&Value::Object(o)), &["kind"])?;
    Some((kind, params))
}

/// E13c: a value saved before `preset` was its own kind, `byok {presetId, model}` (E13b), is read as
/// `preset {presetId, model}`; `true` when it changed. Anything else is left to `check_params` as it is.
fn migrate((kind, params): (Kind, Map<String, Value>)) -> (bool, Kind, Map<String, Value>) {
    let old = kind == Kind::Byok && params.contains_key("presetId") && !params.contains_key("baseUrl");
    (old, if old { Kind::Preset } else { kind }, params)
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
    // GUARD3 #69 L2: no userinfo or query in a base URL that is saved in plain text.
    if let Some(url) = params.get("baseUrl") {
        crate::connection_url::classify(url.as_str()?)?;
    }
    Some(params)
}

/// Fixed connection-control codes (G4-C ARCH §3.2). A refusal keeps the previous Status and never
/// sends `_rf/connection`; the code travels in `error.data.code` and `Status.code` alike.
pub const CONTROL_CODES: [&str; 28] = [
    "connection_locked",
    "connection_busy",
    "unsupported",
    "invalid_params",
    "no_connection",
    "storage_failed",
    "preset_integrity_failed",
    "invalid_api_key",
    "tools_not_isolated",
    "tool_execution_unavailable",
    "claude_code_not_found",
    "claude_code_login_cancelled",
    "claude_code_login_timeout",
    "chatgpt_signin_required",
    "chatgpt_consent_declined",
    "chatgpt_login_cancelled",
    "chatgpt_login_timeout",
    "chatgpt_plan_disabled",
    "chatgpt_account_mismatch",
    "chatgpt_not_eligible",
    "chatgpt_usage_limit",
    "chatgpt_unavailable",
    "chatgpt_auth_expired",
    "chatgpt_client_invalid",
    "chatgpt_storage_failed",
    "chatgpt_unsupported",
    "codex_unavailable",
    "codex_version_unsupported",
];

/// Map a legacy `Status.code` refusal to the G4-C JSON-RPC error shape. Unknown internal codes are
/// hidden behind `unsupported`; they never become a new wire code.
pub(crate) fn control_error(code: &str) -> HandlerError {
    let code = CONTROL_CODES.iter().find(|known| **known == code).copied().unwrap_or("unsupported");
    match code {
        "invalid_params" => HandlerError::InvalidParamsCode("invalid_params"),
        "connection_busy" => HandlerError::ConnectionBusy,
        _ => HandlerError::Connection(code),
    }
}

/// Exact object with only `allowed` keys; unknown fields and non-objects are refused.
pub(crate) fn exact_object(p: Option<Value>, allowed: &[&str]) -> Option<Map<String, Value>> {
    let object = p?.as_object()?.clone();
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return None;
    }
    Some(object)
}

/// A non-secret display/identifier field: printable, non-empty, at most 256 bytes.
pub(crate) fn plain_field(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= MAX_FIELD_BYTES && !text.chars().any(char::is_control))
}

/// `_rf/login`: `{kind:"codex_app_server", localId?}` or `{kind:"claude_code"}` only.
fn parse_login(p: Option<Value>) -> Option<Kind> {
    let object = exact_object(p, &["kind", "localId"])?;
    let kind = Kind::parse(object.get("kind")?.as_str()?)?;
    match kind {
        Kind::CodexAppServer => {
            if let Some(local_id) = object.get("localId") {
                plain_field(local_id)?;
            }
        }
        Kind::ClaudeCode => {
            if object.contains_key("localId") {
                return None;
            }
        }
        Kind::Byok | Kind::Preset => return None,
    }
    Some(kind)
}

/// `a_` + 32 lowercase hex.
fn attempt_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let hex = id.strip_prefix("a_")?;
    (hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())).then_some(id)
}

fn parse_cancel(p: Option<Value>) -> Option<()> {
    let object = exact_object(p, &["attemptId"])?;
    if object.len() != 1 {
        return None;
    }
    attempt_id(object.get("attemptId")?)?;
    Some(())
}

/// Account method params, exact. `list` is `{}`; `setActive`/`signOut` take `{localId}`;
/// `rename` takes `{localId,label}`.
fn parse_accounts(method: &str, p: Option<Value>) -> Option<()> {
    let object = exact_object(
        p,
        if method.ends_with("/rename") {
            &["localId", "label"]
        } else if method.ends_with("/list") {
            &[]
        } else {
            &["localId"]
        },
    )?;
    match method {
        "_rf/chatgpt/accounts/list" => (object.is_empty()).then_some(()),
        "_rf/chatgpt/accounts/rename" => {
            if object.len() != 2 {
                return None;
            }
            plain_field(object.get("localId")?)?;
            plain_field(object.get("label")?)?;
            Some(())
        }
        _ => {
            if object.len() != 1 {
                return None;
            }
            plain_field(object.get("localId")?)?;
            Some(())
        }
    }
}

/// `_rf/login` in a production engine: locked kinds are refused before any account access; a kind
/// that this build cannot log in returns `unsupported`. No attempt is started here.
fn login(c: &Connections, p: Option<Value>) -> Result<Value, HandlerError> {
    let kind = parse_login(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
    c.open_kind(kind).map_err(control_error)?;
    Err(HandlerError::Connection("unsupported"))
}

/// Cancel is an idempotent no-op when no matching attempt exists; the production engine has none.
fn cancel(p: Option<Value>) -> Result<Value, HandlerError> {
    parse_cancel(p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
    Ok(json!({}))
}

/// Account methods in a production engine: the codex kind is locked in release, and no account store
/// is wired yet. The lock check stays before any store access.
fn accounts(c: &Connections, method: &str, p: Option<Value>) -> Result<Value, HandlerError> {
    parse_accounts(method, p).ok_or(HandlerError::InvalidParamsCode("invalid_params"))?;
    c.open_kind(Kind::CodexAppServer).map_err(control_error)?;
    Err(HandlerError::Connection("unsupported"))
}

/// Registers `session/prompt` (its model comes from `picker`, so every turn goes through `open_kind`) and
/// the connection methods. `_rf/connection` goes out when a request changed the Status.
pub fn register(engine: &mut Engine, c: &Rc<Connections>) {
    register_inner(engine, c, None, None);
}

/// G2-G4 production entry: the session guard and the G4-B workspace binding for prompt.
pub fn register_with_sessions(
    engine: &mut Engine,
    c: &Rc<Connections>,
    sessions: Rc<Sessions>,
    workspace: Option<Rc<WorkspaceState>>,
) {
    register_inner(engine, c, Some(sessions), workspace);
}

/// `{}` only: `_rf/listConnections` and `_rf/connection/capabilities` take no parameters
/// (G4-C contract §3.1). Missing params, null, arrays, strings and unknown fields are refused.
fn exact_empty(p: Option<Value>) -> Result<(), HandlerError> {
    match p {
        Some(Value::Object(map)) if map.is_empty() => Ok(()),
        _ => Err(HandlerError::InvalidParamsCode("invalid_params")),
    }
}

fn register_inner(
    engine: &mut Engine,
    c: &Rc<Connections>,
    sessions: Option<Rc<Sessions>>,
    workspace: Option<Rc<WorkspaceState>>,
) {
    engine.register("session/prompt", handler_from(c.picker(), sessions, workspace));
    let h = |f: fn(&Connections, Option<Value>) -> Change| -> AsyncHandler {
        let c = c.clone();
        Rc::new(move |p, ctx| {
            let (v, changed, refused) = f(&c, p);
            Box::pin(async move {
                if let Some(code) = refused {
                    return Err(control_error(code));
                }
                if changed {
                    let _ = ctx.notify("_rf/connection", &v).await;
                }
                Ok(v)
            })
        })
    };
    let list_conn = c.clone();
    engine.register(
        "_rf/listConnections",
        Rc::new(move |p, _ctx| {
            let c = list_conn.clone();
            Box::pin(async move {
                exact_empty(p)?;
                Ok(c.list())
            })
        }),
    );
    let cap_conn = c.clone();
    engine.register(
        "_rf/connection/capabilities",
        Rc::new(move |p, _ctx| {
            let c = cap_conn.clone();
            Box::pin(async move {
                exact_empty(p)?;
                Ok(c.capabilities())
            })
        }),
    );
    engine.register("_rf/setConnection", h(Connections::set));
    engine.register("_rf/disconnect", h(Connections::disconnect));

    let login_conn = c.clone();
    engine.register(
        "_rf/login",
        Rc::new(move |p, _ctx| {
            let c = login_conn.clone();
            Box::pin(async move { login(&c, p) })
        }),
    );
    for method in ["_rf/chatgpt/login/cancel", "_rf/claude/login/cancel"] {
        engine.register(method, Rc::new(move |p, _ctx| Box::pin(async move { cancel(p) })));
    }
    for method in [
        "_rf/chatgpt/accounts/list",
        "_rf/chatgpt/accounts/setActive",
        "_rf/chatgpt/accounts/rename",
        "_rf/chatgpt/accounts/signOut",
    ] {
        let conn = c.clone();
        engine.register(
            method,
            Rc::new(move |p, _ctx| {
                let c = conn.clone();
                Box::pin(async move { accounts(&c, method, p) })
            }),
        );
    }
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
