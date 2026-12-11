//! G4-C2 r8.3 protocol engine. Pure state machine; one monotonic clock drives requests and cleanup.
//! Production is closed while the canonical experimental schema digest is absent. No C1 changes.
pub mod approval;
pub mod consent;
pub mod driver;
pub mod process;
mod schema;
#[cfg(test)]
#[path = "c2_tests.rs"]
mod tests;
mod wire;

use schema::Document;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::Path;
use wire::parse_strict_value;

pub const CLI_VERSION: &str = "0.177.1";
pub const SOURCE_COMMIT: &str = "68bee04c62461278e97c4b88a9b04770aaa8539b";
pub const CONTRACT_SHA256: &str = "12efd419a272596e32c2f68265bce333e791da51f3ad0778b46583aa1bc341f5";
pub const CONSENT_VERSION: &str = "codex-user-settings-passthrough-v6";
pub const CONSENT_SHA256: &str = "493a8cdd590f03a473123d901a7116146218f2f19a821682c950a5ca857dcbb5";
/// Deliberate release gate. Source fixtures are not the runtime artifact.
pub const CANONICAL_SCHEMA_SHA256: Option<&str> = None;
pub const ARGV: [&str; 3] = ["app-server", "--listen", "stdio://"];
pub const CLIENT_NAME: &str = "roadfinancial_rfcode";
pub const LINE_MAX: usize = 1 << 20;
pub const QUEUE_MAX: usize = 4 << 20;
pub const QUEUE_SHARE_MAX: usize = QUEUE_MAX / 2;
pub const TURN_MAX: usize = 2 << 20;
pub const PENDING_MAX: usize = 32;
pub const REQUEST_TIMEOUT_MS: u64 = 60_000;
pub const NOTICE_MS: u64 = 300_000;
pub const ABORT_MS: u64 = 1_200_000;
pub const INTERRUPT_MS: u64 = 10_000;
pub const STEP_MS: u64 = 2_000;
pub const NOTICE: &str =
    "Codex has shown no activity for 5 minutes. RF Code will stop this turn after 20 minutes without activity.";
pub const ABORT_NOTICE: &str = "A Codex subtask may be waiting for an answer RF Code did not receive.";
pub const TIMEOUT_NOTICE: &str = "No answer in 60 seconds: declined";
pub const AUTH_EXPIRED: &str = "Codex is not signed in for this environment. Run codex login in Terminal.";
const LEDGER_MAX: usize = 4096;
const THREAD_MAX: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Disabled,
    VersionUnsupported,
    ConsentRequired,
    Stale,
    Protocol,
    Unsupported,
    InvalidChoice,
    Limit,
    Clock,
    Transport,
    Cleanup,
    CleanupUnverified,
    Busy,
}
impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::Disabled | Self::VersionUnsupported => "codex_version_unsupported",
            Self::ConsentRequired => "codex_consent_required",
            Self::Stale => "codex_stale",
            Self::Protocol => "codex_protocol_incompatible",
            Self::Unsupported => "codex_request_unsupported",
            Self::InvalidChoice => "codex_invalid_choice",
            Self::Limit => "codex_resource_limit",
            Self::Clock => "codex_clock_error",
            Self::Transport => "codex_transport_error",
            Self::Cleanup | Self::CleanupUnverified => "codex_cleanup_incomplete",
            Self::Busy => "connection_busy",
        }
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConsentTuple {
    pub consent_version: String,
    pub consent_sha256: String,
    pub exact_cli_version: String,
    pub schema_sha256: String,
    pub connection_contract_sha256: String,
}
impl ConsentTuple {
    fn expected(schema: &str) -> Self {
        Self {
            consent_version: CONSENT_VERSION.into(),
            consent_sha256: CONSENT_SHA256.into(),
            exact_cli_version: CLI_VERSION.into(),
            schema_sha256: schema.into(),
            connection_contract_sha256: CONTRACT_SHA256.into(),
        }
    }
}
/// A valid Check must be coupled by the caller to the same launcher source and connection generation.
/// Values are never inspected, normalized, hashed, logged or exposed in UI events.
pub struct LauncherEnvironment {
    generation: u64,
    values: Vec<(OsString, OsString)>,
}
impl LauncherEnvironment {
    pub fn capture(generation: u64) -> Self {
        Self { generation, values: std::env::vars_os().collect() }
    }
    /// C1 calls this after its env_clear/minimal OS environment. Values are forwarded opaquely
    /// from this same launcher snapshot; absent keys stay absent and empty values stay empty.
    pub fn forward_auth_to(&self, command: &mut std::process::Command) {
        for (key, value) in &self.values {
            if key == "HOME" || key == "CODEX_HOME" {
                command.env(key, value);
            }
        }
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    #[cfg(test)]
    fn synthetic(generation: u64, values: Vec<(OsString, OsString)>) -> Self {
        Self { generation, values }
    }
}
/// This is a gate, not a tool-execution permit or a path policy.
pub struct PinnedArtifact<'a> {
    pub version: &'a str,
    pub os: &'a str,
    pub arch: &'a str,
    pub schema_bytes: &'a [u8],
}
pub struct LaunchGate {
    generation: u64,
}
impl LaunchGate {
    pub fn verify(
        unlocked: &crate::connection::Unlocked,
        artifact: PinnedArtifact<'_>,
        tuple: &ConsentTuple,
        check_generation: u64,
        environment: &LauncherEnvironment,
        signed_in: bool,
    ) -> Result<Self, Error> {
        if unlocked.kind() != crate::connection::Kind::CodexAppServer {
            return Err(Error::Disabled);
        }
        check_admission(CANONICAL_SCHEMA_SHA256, artifact, tuple, check_generation, environment, signed_in)?;
        Ok(Self { generation: check_generation })
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
}
pub fn supported_tuple() -> Option<ConsentTuple> {
    CANONICAL_SCHEMA_SHA256.map(ConsentTuple::expected)
}
fn check_admission(
    schema: Option<&str>,
    artifact: PinnedArtifact<'_>,
    tuple: &ConsentTuple,
    check_generation: u64,
    environment: &LauncherEnvironment,
    signed_in: bool,
) -> Result<(), Error> {
    let schema = schema.ok_or(Error::Disabled)?;
    if artifact.version != CLI_VERSION
        || artifact.os != std::env::consts::OS
        || artifact.arch != std::env::consts::ARCH
        || format!("{:x}", Sha256::digest(artifact.schema_bytes)) != schema
    {
        return Err(Error::VersionUnsupported);
    }
    if tuple != &ConsentTuple::expected(schema) {
        return Err(Error::ConsentRequired);
    }
    if !signed_in || check_generation != environment.generation {
        return Err(Error::Stale);
    }
    Ok(())
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Debug)]
#[serde(untagged)]
pub enum RpcId {
    Number(i64),
    String(String),
}
impl RpcId {
    fn parse(v: &Value) -> Result<Self, Error> {
        if let Some(i) = v.as_i64() {
            Ok(Self::Number(i))
        } else if let Some(s) = v.as_str().filter(|s| s.len() <= 256) {
            Ok(Self::String(s.into()))
        } else {
            Err(Error::Protocol)
        }
    }
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestKey {
    pub generation: u64,
    pub id: RpcId,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiEvent {
    Request {
        session_id: String,
        root_thread_id: Option<String>,
        key: RequestKey,
        method: String,
        params: Value,
        known_thread: bool,
        choices: Vec<approval::Choice>,
        form: bool,
        bound_item: Option<Value>,
        deadline_ms: u64,
    },
    Closed {
        key: RequestKey,
        reason: CloseReason,
        message: Option<String>,
        delivery: Delivery,
    },
    Activity {
        origin: ActivityOrigin,
        generation: u64,
        method: String,
        params: Value,
    },
    Notice {
        code: NoticeCode,
        generation: u64,
        message: String,
    },
    Error {
        generation: u64,
        code: String,
    },
    AuthExpired {
        generation: u64,
        code: String,
        message: String,
    },
    Discarded {
        generation: u64,
    },
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub enum CloseReason {
    User,
    Dismissed,
    Timeout,
    Unsupported,
    Limit,
    UnknownThread,
    TurnCompleted,
    ThreadClosed,
    Resolved,
    Stopping,
    Stopped,
    Transport,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub enum NoticeCode {
    Stall,
    StallAbort,
    StallCleared,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub enum ActivityOrigin {
    Notification,
    Response,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    NotAttempted,
    Queued,
    Written,
    Undelivered,
    Resolved,
}
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Action {
    Wire { message: Value, key: Option<RequestKey> },
    Ui { event: UiEvent },
    Terminate,
    Kill,
    Join,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Initializing,
    Starting,
    Ready,
    Interrupting,
    Terminating,
    Killing,
    Joining,
    Discarded,
    Failed,
}
struct Pending {
    method: String,
    params: Value,
    menu: approval::Menu,
    known: bool,
    deadline: u64,
    size: usize,
    identity: [u8; 32],
    delivery: Delivery,
}
struct Thread {
    closed: bool,
    active: Option<String>,
    bytes: usize,
}
#[derive(Clone)]
enum Call {
    Initialize,
    ThreadStart,
    TurnStart(String),
    Interrupt,
}

pub struct Engine {
    session_id: String,
    internal_drops: [u64; 2],
    generation: u64,
    phase: Phase,
    now: u64,
    silence: Option<u64>,
    noticed: bool,
    cleanup_deadline: u64,
    ledger: BTreeMap<RpcId, Pending>,
    pending_bytes: usize,
    threads: BTreeMap<String, Thread>,
    root: Option<String>,
    closed_turns: BTreeSet<(String, String)>,
    items: BTreeMap<(String, String, String), Value>,
    item_bytes: usize,
    calls: BTreeMap<RpcId, Call>,
    next: u64,
    queue: VecDeque<(Action, usize)>,
    queue_bytes: usize,
    cwd: String,
    model: Option<String>,
    auth_valid: bool,
    ownership_unverified: bool,
}
impl Engine {
    pub fn new(
        gate: &LaunchGate,
        session_id: &str,
        cwd: &Path,
        model: Option<String>,
        now: u64,
    ) -> Result<Self, Error> {
        let cwd = cwd.to_str().filter(|_| cwd.is_absolute()).ok_or(Error::Protocol)?;
        Self::create(gate.generation, session_id, cwd, model, now)
    }
    fn create(generation: u64, session_id: &str, cwd: &str, model: Option<String>, now: u64) -> Result<Self, Error> {
        if session_id.is_empty() || session_id.len() > 256 || session_id.chars().any(char::is_control) {
            return Err(Error::Protocol);
        }
        let mut e = Self {
            session_id: session_id.into(),
            internal_drops: [0; 2],
            generation,
            phase: Phase::Initializing,
            now,
            silence: None,
            noticed: false,
            cleanup_deadline: now.saturating_add(INTERRUPT_MS),
            ledger: BTreeMap::new(),
            pending_bytes: 0,
            threads: BTreeMap::new(),
            root: None,
            closed_turns: BTreeSet::new(),
            items: BTreeMap::new(),
            item_bytes: 0,
            calls: BTreeMap::new(),
            next: 0,
            queue: VecDeque::new(),
            queue_bytes: 0,
            cwd: cwd.into(),
            model,
            auth_valid: true,
            ownership_unverified: false,
        };
        e.call("initialize",json!({"clientInfo":{"name":CLIENT_NAME,"version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true,"requiredHumanApproval":true}}),Call::Initialize)?;
        Ok(e)
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn internal_drop_counts(&self) -> [(&'static str, u64); 2] {
        [("rawResponse/completed", self.internal_drops[0]), ("rawResponseItem/completed", self.internal_drops[1])]
    }
    pub fn buffered_bytes(&self) -> usize {
        self.queue_bytes + self.pending_bytes + self.item_bytes
    }
    pub fn can_send(&self) -> bool {
        self.phase == Phase::Ready && self.auth_valid && self.pending_count() == 0 && !self.active()
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn pending_count(&self) -> usize {
        self.ledger.values().filter(|p| p.delivery == Delivery::NotAttempted).count()
    }
    pub fn next_action(&mut self) -> Option<Action> {
        self.queue.pop_front().map(|(a, n)| {
            self.queue_bytes -= n;
            a
        })
    }
    pub fn next_deadline(&self) -> Option<u64> {
        if matches!(self.phase, Phase::Discarded | Phase::Failed) {
            return None;
        }
        if matches!(
            self.phase,
            Phase::Initializing
                | Phase::Starting
                | Phase::Interrupting
                | Phase::Terminating
                | Phase::Killing
                | Phase::Joining
        ) {
            return Some(self.cleanup_deadline);
        }
        self.ledger
            .values()
            .filter(|p| p.delivery == Delivery::NotAttempted)
            .map(|p| p.deadline)
            .min()
            .or_else(|| self.silence.map(|s| s.saturating_add(if self.noticed { ABORT_MS } else { NOTICE_MS })))
    }
    // One hard engine share in every phase; the transport owns the other share.
    // Reserve 64KiB for small terminal/control actions, never for arbitrary data.
    fn prepare_batch(&self, actions: Vec<Action>, releasing: usize) -> Result<Vec<(Action, usize)>, Error> {
        let mut batch = Vec::new();
        let mut size = 0usize;
        let mut data = false;
        for action in actions {
            if let Action::Wire { message, .. } = &action {
                if serde_json::to_vec(message).map_err(|_| Error::Protocol)?.len() > LINE_MAX {
                    return Err(Error::Limit);
                }
            }
            data |= matches!(
                &action,
                Action::Wire { .. } | Action::Ui { event: UiEvent::Request { .. } | UiEvent::Activity { .. } }
            );
            let n = serde_json::to_vec(&action).map_err(|_| Error::Protocol)?.len();
            size = size.checked_add(n).ok_or(Error::Limit)?;
            batch.push((action, n));
        }
        let cap = if data { QUEUE_SHARE_MAX - 65536 } else { QUEUE_SHARE_MAX };
        let retained = self.buffered_bytes().checked_sub(releasing).ok_or(Error::Protocol)?;
        if retained.checked_add(size).ok_or(Error::Limit)? > cap {
            return Err(Error::Limit);
        }
        Ok(batch)
    }
    fn commit_batch(&mut self, batch: Vec<(Action, usize)>) {
        for (action, n) in batch {
            self.queue_bytes += n;
            self.queue.push_back((action, n));
        }
    }
    fn emit(&mut self, a: Action) -> Result<(), Error> {
        let batch = self.prepare_batch(vec![a], 0)?;
        self.commit_batch(batch);
        Ok(())
    }
    fn ui(&mut self, event: UiEvent) -> Result<(), Error> {
        self.emit(Action::Ui { event })
    }
    fn wire(&mut self, message: Value, key: Option<RequestKey>) -> Result<(), Error> {
        if serde_json::to_vec(&message).map_err(|_| Error::Protocol)?.len() > LINE_MAX {
            return Err(Error::Limit);
        }
        self.emit(Action::Wire { message, key })
    }
    fn call(&mut self, method: &str, params: Value, call: Call) -> Result<(), Error> {
        if self.calls.len() >= THREAD_MAX {
            return Err(Error::Limit);
        }
        let id = RpcId::String(format!("rf:{}:{}", self.generation, self.next));
        self.next = self.next.checked_add(1).ok_or(Error::Limit)?;
        let message = json!({"id":id,"method":method,"params":params});
        if !Document::Client.validate(&message) {
            return Err(Error::Protocol);
        }
        self.wire(message, None)?;
        self.calls.insert(id, call);
        Ok(())
    }
    fn clock(&mut self, now: u64) -> Result<(), Error> {
        if now < self.now {
            return Err(Error::Clock);
        }
        self.now = now;
        Ok(())
    }
    fn active(&self) -> bool {
        self.threads.values().any(|t| t.active.is_some())
            || self.calls.values().any(|c| matches!(c, Call::TurnStart(_)))
    }
    fn activity(&mut self) {
        if self.phase == Phase::Ready {
            if self.noticed {
                let _ = self.ui(UiEvent::Notice {
                    code: NoticeCode::StallCleared,
                    generation: self.generation,
                    message: String::new(),
                });
            }
            self.silence = if self.active() && self.pending_count() == 0 { Some(self.now) } else { None };
            self.noticed = false;
        }
    }
    pub fn start_turn(&mut self, thread: &str, input: Value, now: u64) -> Result<(), Error> {
        self.tick(now)?;
        if self.phase != Phase::Ready
            || self.pending_count() != 0
            || self.active()
            || self.calls.values().any(|c| matches!(c, Call::TurnStart(_)))
        {
            return Err(Error::Busy);
        }
        if !self.threads.contains_key(thread) {
            return Err(Error::Stale);
        }
        self.items.clear();
        self.item_bytes = 0;
        self.call("turn/start", json!({"threadId":thread,"input":input}), Call::TurnStart(thread.into()))?;
        self.activity();
        Ok(())
    }
    /// Receiver runs before root startup response and remains open for all child requests.
    pub fn receive(&mut self, generation: u64, line: &[u8], now: u64) -> Result<(), Error> {
        if generation != self.generation || matches!(self.phase, Phase::Discarded | Phase::Failed) {
            return Ok(());
        }
        self.tick(now)?;
        if line.len() > LINE_MAX {
            return self.fail(Error::Limit);
        }
        match wire::internal_notification(line) {
            Ok(Some(index)) => {
                self.internal_drops[index] = self.internal_drops[index].saturating_add(1);
                return Ok(());
            }
            Ok(None) => {}
            Err(_) => return self.fail(Error::Protocol),
        }
        let parsed = std::str::from_utf8(line).ok().and_then(|s| parse_strict_value(s).ok());
        let Some(mut v) = parsed else {
            return self.fail(Error::Protocol);
        };
        if !v.is_object() {
            return self.fail(Error::Protocol);
        }
        if let Some(version) = v.as_object_mut().and_then(|o| o.remove("jsonrpc")) {
            if version != "2.0" {
                return self.fail(Error::Protocol);
            }
        }
        let r = if v.get("method").is_some() {
            if v.get("id").is_some() {
                self.request(v)
            } else {
                self.notification(v)
            }
        } else {
            self.response(v)
        };
        if let Err(e) = r {
            self.fail(e)
        } else {
            Ok(())
        }
    }
    fn request(&mut self, v: Value) -> Result<(), Error> {
        if !Document::Requests.validate(&v) {
            return Err(Error::Protocol);
        }
        let id = RpcId::parse(&v["id"])?;
        let method = v["method"].as_str().ok_or(Error::Protocol)?.to_owned();
        let p = v["params"].clone();
        let identity: [u8; 32] = Sha256::digest(serde_json::to_vec(&p).map_err(|_| Error::Protocol)?).into();
        if let Some(old) = self.ledger.get(&id) {
            if old.identity != identity || old.method != method {
                return Err(Error::Protocol);
            }
            return Ok(());
        }
        if self.ledger.len() >= LEDGER_MAX {
            return Err(Error::Limit);
        }
        if !matches!(self.phase, Phase::Ready | Phase::Initializing | Phase::Starting) {
            self.ledger.insert(
                id.clone(),
                Pending {
                    method: method.clone(),
                    params: Value::Null,
                    menu: approval::Menu { choices: vec![], form: false },
                    known: false,
                    deadline: self.now.saturating_add(REQUEST_TIMEOUT_MS),
                    size: 0,
                    identity,
                    delivery: Delivery::NotAttempted,
                },
            );
            let unsupported =
                ![approval::COMMAND, approval::FILE, approval::PERMISSIONS, approval::MCP, approval::INPUT]
                    .contains(&method.as_str());
            let result = self.reject(&id, CloseReason::Stopping, unsupported);
            if result.is_err() {
                self.ledger.remove(&id);
            }
            return result;
        }
        let known = p["threadId"].as_str().is_some_and(|t| self.threads.get(t).is_some_and(|s| !s.closed));
        let terminal = p["threadId"]
            .as_str()
            .zip(p["turnId"].as_str())
            .is_some_and(|(t, u)| self.closed_turns.contains(&(t.into(), u.into())));
        let menu = approval::menu(&method, &p);
        let unsupported = matches!(menu, Err(Error::Unsupported));
        let menu = match menu {
            Ok(m) => m,
            Err(Error::Unsupported) => approval::Menu { choices: vec![], form: false },
            Err(e) => return Err(e),
        };
        let size = serde_json::to_vec(&p).map_err(|_| Error::Protocol)?.len();
        let overflow = self.pending_count() >= PENDING_MAX || self.pending_bytes + size > QUEUE_SHARE_MAX;
        let key = RequestKey { generation: self.generation, id: id.clone() };
        let bound_item = p["threadId"]
            .as_str()
            .zip(p["turnId"].as_str())
            .zip(p["itemId"].as_str())
            .and_then(|((t, u), i)| self.items.get(&(t.into(), u.into(), i.into())).cloned());
        // Unsupported requests still surface as received, not as successful fake tool calls.
        let request_event = UiEvent::Request {
            session_id: self.session_id.clone(),
            root_thread_id: self.root.clone(),
            key: key.clone(),
            method: method.clone(),
            params: p.clone(),
            known_thread: known,
            choices: menu.choices.clone(),
            form: menu.form,
            bound_item,
            deadline_ms: self.now.saturating_add(REQUEST_TIMEOUT_MS),
        };
        if self.buffered_bytes().saturating_add(size) > QUEUE_SHARE_MAX - 65536 {
            return Err(Error::Limit);
        }
        self.pending_bytes += size;
        if let Err(error) = self.ui(request_event) {
            self.pending_bytes -= size;
            return Err(error);
        }
        self.ledger.insert(
            id.clone(),
            Pending {
                method,
                params: p,
                menu,
                known,
                deadline: self.now.saturating_add(REQUEST_TIMEOUT_MS),
                size,
                identity,
                delivery: Delivery::NotAttempted,
            },
        );
        if unsupported {
            self.reject(&id, CloseReason::Unsupported, true)?;
        } else if overflow {
            self.reject(&id, CloseReason::Limit, false)?;
        } else if terminal {
            self.reject(&id, CloseReason::TurnCompleted, false)?;
        } else if !known {
            self.reject(&id, CloseReason::UnknownThread, false)?;
        } else if self.phase != Phase::Ready && self.phase != Phase::Initializing && self.phase != Phase::Starting {
            self.reject(&id, CloseReason::Stopping, false)?;
        }
        self.activity();
        Ok(())
    }
    fn close(
        &mut self,
        id: &RpcId,
        result: Option<Value>,
        reason: CloseReason,
        delivery: Delivery,
    ) -> Result<(), Error> {
        let message = result.map(|result| json!({"id":id,"result":result}));
        self.close_message(id, message, reason, delivery)
    }
    fn close_message(
        &mut self,
        id: &RpcId,
        message: Option<Value>,
        reason: CloseReason,
        delivery: Delivery,
    ) -> Result<(), Error> {
        let p = self.ledger.get(id).ok_or(Error::Stale)?;
        if p.delivery != Delivery::NotAttempted {
            return Err(Error::Stale);
        }
        let key = RequestKey { generation: self.generation, id: id.clone() };
        let mut actions = Vec::new();
        if let Some(message) = message {
            actions.push(Action::Wire { message, key: Some(key.clone()) });
        }
        actions.push(Action::Ui {
            event: UiEvent::Closed {
                key,
                reason,
                message: (reason == CloseReason::Timeout).then(|| TIMEOUT_NOTICE.into()),
                delivery,
            },
        });
        // Encode, line cap, combined queue and Closed reservation precede all ledger mutation.
        let batch = self.prepare_batch(actions, p.size)?;
        let p = self.ledger.get_mut(id).ok_or(Error::Stale)?;
        p.delivery = delivery;
        self.pending_bytes -= p.size;
        p.params = Value::Null;
        p.menu.choices.clear();
        self.commit_batch(batch);
        self.activity();
        Ok(())
    }
    fn reject(&mut self, id: &RpcId, reason: CloseReason, unsupported: bool) -> Result<(), Error> {
        if unsupported {
            self.close_message(
                id,
                Some(json!({"id":id,"error":{"code":-32601,"message":"RF Code does not support this request"}})),
                reason,
                Delivery::Queued,
            )
        } else {
            let p = self.ledger.get(id).ok_or(Error::Stale)?;
            let r = approval::denial(&p.method);
            self.close(id, Some(r), reason, Delivery::Queued)
        }
    }
    pub fn answer(&mut self, key: &RequestKey, index: usize, fields: Option<Value>, now: u64) -> Result<(), Error> {
        if key.generation != self.generation {
            return Err(Error::Stale);
        }
        self.tick(now)?;
        if self.phase != Phase::Ready {
            return Err(Error::Stale);
        }
        let p = self.ledger.get(&key.id).ok_or(Error::Stale)?;
        if p.delivery != Delivery::NotAttempted || !p.known {
            return Err(Error::Stale);
        }
        let r = approval::input(&p.method, &p.params, &p.menu, index, fields)?;
        self.close(&key.id, Some(r), CloseReason::User, Delivery::Queued)
    }
    pub fn dismiss(&mut self, key: &RequestKey, now: u64) -> Result<(), Error> {
        if key.generation != self.generation {
            return Err(Error::Stale);
        }
        self.tick(now)?;
        self.reject(&key.id, CloseReason::Dismissed, false)
    }
    /// Called only after the transport flush result. Written means pipe write, never semantic receipt.
    pub fn written(&mut self, key: &RequestKey, ok: bool, now: u64) -> Result<(), Error> {
        if key.generation != self.generation {
            return Err(Error::Stale);
        }
        self.clock(now)?;
        let p = self.ledger.get_mut(&key.id).ok_or(Error::Stale)?;
        if p.delivery == Delivery::Resolved {
            return Ok(());
        }
        if p.delivery != Delivery::Queued {
            return Err(Error::Stale);
        }
        p.delivery = if ok { Delivery::Written } else { Delivery::Undelivered };
        let delivery = p.delivery;
        self.ui(UiEvent::Closed { key: key.clone(), reason: CloseReason::Transport, message: None, delivery })?;
        if !ok {
            self.stop(now)?;
        }
        Ok(())
    }
    fn response(&mut self, v: Value) -> Result<(), Error> {
        let o = v.as_object().ok_or(Error::Protocol)?;
        if o.keys().any(|k| !["id", "result", "error"].contains(&k.as_str()))
            || o.contains_key("result") == o.contains_key("error")
        {
            return Err(Error::Protocol);
        }
        let id = RpcId::parse(&v["id"])?;
        let call = self.calls.remove(&id).ok_or(Error::Protocol)?;
        if matches!(
            self.phase,
            Phase::Interrupting | Phase::Terminating | Phase::Killing | Phase::Joining | Phase::Failed
        ) && !matches!(call, Call::Interrupt)
        {
            return Ok(());
        }

        if v.get("error").is_some() {
            return Err(Error::Protocol);
        }
        let r = &v["result"];
        match call {
            Call::Initialize => {
                if !Document::InitializeReply.validate(r) {
                    return Err(Error::Protocol);
                }
                self.wire(json!({"method":"initialized"}), None)?;
                let mut p = json!({"cwd":self.cwd});
                if let Some(m) = &self.model {
                    p["model"] = json!(m);
                }
                self.call("thread/start", p, Call::ThreadStart)?;
                self.phase = Phase::Starting;
            }
            Call::ThreadStart => {
                if !Document::ThreadReply.validate(r) {
                    return Err(Error::Protocol);
                }
                let root = r["thread"]["id"].as_str().ok_or(Error::Protocol)?.to_string();
                self.know(&root)?;
                self.root = Some(root);
                self.phase = Phase::Ready;
                self.ui(UiEvent::Activity {
                    generation: self.generation,
                    origin: ActivityOrigin::Response,
                    method: "thread/start".into(),
                    params: r.clone(),
                })?;
            }
            Call::TurnStart(thread) => {
                if !Document::TurnReply.validate(r) {
                    return Err(Error::Protocol);
                }
                let turn = r["turn"]["id"].as_str().ok_or(Error::Protocol)?.to_string();
                self.know(&thread)?;
                let state = self.threads.get_mut(&thread).ok_or(Error::Protocol)?;
                let prior = state.active.clone();
                state.active = (r["turn"]["status"] == "inProgress"
                    && !self.closed_turns.contains(&(thread.clone(), turn.clone()))
                    && !state.closed)
                    .then_some(turn);
                if state.active != prior {
                    state.bytes = 0;
                }
                if r["turn"]["error"]["codexErrorInfo"] == "unauthorized" {
                    self.auth_expired()?;
                }
                self.activity();
            }
            Call::Interrupt => {
                if !r.is_object() || !r.as_object().is_some_and(|o| o.is_empty()) {
                    return Err(Error::Protocol);
                }
            }
        }
        Ok(())
    }
    fn auth_expired(&mut self) -> Result<(), Error> {
        if self.auth_valid {
            self.auth_valid = false;
            self.ui(UiEvent::AuthExpired {
                generation: self.generation,
                code: "codex_auth_expired".into(),
                message: AUTH_EXPIRED.into(),
            })?;
            self.stop(self.now)?;
        }
        Ok(())
    }
    fn know(&mut self, t: &str) -> Result<(), Error> {
        if !self.threads.contains_key(t) && self.threads.len() >= THREAD_MAX {
            return Err(Error::Limit);
        }
        self.threads.entry(t.into()).or_insert(Thread { closed: false, active: None, bytes: 0 });
        Ok(())
    }
    fn notification(&mut self, v: Value) -> Result<(), Error> {
        if !Document::Notifications.validate(&v) {
            return Err(Error::Protocol);
        }
        let m = v["method"].as_str().ok_or(Error::Protocol)?;
        let p = &v["params"];
        if (m == "error" && p["error"]["codexErrorInfo"] == "unauthorized")
            || (m == "turn/completed" && p["turn"]["error"]["codexErrorInfo"] == "unauthorized")
        {
            self.auth_expired()?;
        }

        let t = p["threadId"].as_str().or_else(|| p["thread"]["id"].as_str());
        if m == "thread/started" {
            if let Some(t) = t {
                self.know(t)?;
            }
        }
        if let Some(t) = t.filter(|t| self.threads.contains_key(*t)) {
            let thread = self.threads.get_mut(t).ok_or(Error::Protocol)?;
            let n = serde_json::to_vec(p).map_err(|_| Error::Protocol)?.len();
            if thread.active.is_some() {
                thread.bytes = thread.bytes.saturating_add(n);
                if thread.bytes > TURN_MAX {
                    return Err(Error::Limit);
                }
            }
            if m == "turn/started" {
                let turn = p["turn"]["id"].as_str().ok_or(Error::Protocol)?;
                if !thread.closed && !self.closed_turns.contains(&(t.into(), turn.into())) {
                    if thread.active.as_deref() != Some(turn) {
                        thread.bytes = 0;
                    }
                    thread.active = Some(turn.into());
                }
            }
            if m == "turn/completed" {
                let turn = p["turn"]["id"].as_str().ok_or(Error::Protocol)?;
                self.closed_turns.insert((t.into(), turn.into()));
                if self.closed_turns.len() > LEDGER_MAX {
                    return Err(Error::Limit);
                }
                if thread.active.as_deref() == Some(turn) {
                    thread.active = None;
                }
                let ids: Vec<_> = self
                    .ledger
                    .iter()
                    .filter(|(_, r)| {
                        r.delivery == Delivery::NotAttempted && r.params["threadId"] == t && r.params["turnId"] == turn
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    self.close(&id, None, CloseReason::TurnCompleted, Delivery::Resolved)?;
                }
            }
            if ["thread/closed", "thread/archived"].contains(&m) {
                if let Some(state) = self.threads.get_mut(t) {
                    state.closed = true;
                    state.active = None;
                }
                let ids: Vec<_> = self
                    .ledger
                    .iter()
                    .filter(|(_, r)| r.delivery == Delivery::NotAttempted && r.params["threadId"] == t)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    self.close(&id, None, CloseReason::ThreadClosed, Delivery::Resolved)?;
                }
            }
            let item = &p["item"];
            if ["item/started", "item/completed"].contains(&m) {
                if item["type"] == "collabAgentToolCall" {
                    if let Some(ids) = item["receiverThreadIds"].as_array() {
                        for child in ids {
                            self.know(child.as_str().ok_or(Error::Protocol)?)?;
                        }
                    }
                }
                if item["type"] == "subAgentActivity" {
                    self.know(item["agentThreadId"].as_str().ok_or(Error::Protocol)?)?;
                }
                if item["type"] == "fileChange" {
                    let key = (
                        t.into(),
                        p["turnId"].as_str().ok_or(Error::Protocol)?.into(),
                        item["id"].as_str().ok_or(Error::Protocol)?.into(),
                    );
                    let old = self.items.get(&key).map_or(0, |v| v.to_string().len());
                    let n = item.to_string().len();
                    if self.item_bytes - old + n > TURN_MAX {
                        return Err(Error::Limit);
                    }
                    self.item_bytes = self.item_bytes - old + n;
                    self.items.insert(key, item.clone());
                }
            }
            self.activity();
        }
        if m == "serverRequest/resolved" {
            let id = RpcId::parse(&p["requestId"])?;
            if self
                .ledger
                .get(&id)
                .is_some_and(|r| r.delivery == Delivery::NotAttempted && r.params["threadId"] != p["threadId"])
            {
                return Err(Error::Protocol);
            }
            if self.ledger.get(&id).is_some_and(|r| r.delivery == Delivery::NotAttempted) {
                self.close(&id, None, CloseReason::Resolved, Delivery::Resolved)?;
            }
        }
        self.ui(UiEvent::Activity {
            origin: ActivityOrigin::Notification,
            generation: self.generation,
            method: m.into(),
            params: p.clone(),
        })
    }
    pub fn tick(&mut self, now: u64) -> Result<(), Error> {
        self.clock(now)?;
        if self.phase == Phase::Discarded {
            return Ok(());
        }
        let ids: Vec<_> = self
            .ledger
            .iter()
            .filter(|(_, p)| p.delivery == Delivery::NotAttempted && p.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Err(error) = self.reject(&id, CloseReason::Timeout, false) {
                return self.fail(error);
            }
        }
        match self.phase {
            Phase::Ready => {
                if self.pending_count() > 0 {
                    self.silence = None;
                    self.noticed = false;
                }
                if let Some(s) = self.silence {
                    let elapsed = now.saturating_sub(s);
                    if elapsed >= ABORT_MS {
                        self.ui(UiEvent::Notice {
                            code: NoticeCode::StallAbort,
                            generation: self.generation,
                            message: ABORT_NOTICE.into(),
                        })?;
                        self.stop(now)?;
                    } else if elapsed >= NOTICE_MS && !self.noticed {
                        self.noticed = true;
                        self.ui(UiEvent::Notice {
                            code: NoticeCode::Stall,
                            generation: self.generation,
                            message: NOTICE.into(),
                        })?;
                    }
                }
            }
            Phase::Initializing | Phase::Starting if now >= self.cleanup_deadline => self.stop(now)?,
            Phase::Interrupting if now >= self.cleanup_deadline => {
                self.phase = Phase::Terminating;
                self.cleanup_deadline = now.saturating_add(STEP_MS);
                self.emit(Action::Terminate)?;
            }
            Phase::Terminating if now >= self.cleanup_deadline => {
                self.phase = Phase::Killing;
                self.cleanup_deadline = now.saturating_add(STEP_MS);
                self.emit(Action::Kill)?;
            }
            Phase::Killing if now >= self.cleanup_deadline => {
                self.phase = Phase::Joining;
                self.cleanup_deadline = now.saturating_add(STEP_MS);
                self.emit(Action::Join)?;
            }
            Phase::Joining if now >= self.cleanup_deadline => {
                self.phase = Phase::Failed;
                self.ui(UiEvent::Error { generation: self.generation, code: Error::Cleanup.code().into() })?;
            }
            _ => {}
        }
        Ok(())
    }
    pub fn stop(&mut self, now: u64) -> Result<(), Error> {
        self.clock(now)?;
        if matches!(
            self.phase,
            Phase::Interrupting
                | Phase::Terminating
                | Phase::Killing
                | Phase::Joining
                | Phase::Discarded
                | Phase::Failed
        ) {
            return Ok(());
        }
        let ids: Vec<_> = self
            .ledger
            .iter()
            .filter(|(_, p)| p.delivery == Delivery::NotAttempted)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Err(error) = self.reject(&id, CloseReason::Stopped, false) {
                return self.fail(error);
            }
        }
        self.phase = Phase::Interrupting;
        self.cleanup_deadline = now.saturating_add(INTERRUPT_MS);
        self.silence = None;
        let targets: Vec<_> =
            self.threads.iter().filter_map(|(t, s)| s.active.as_ref().map(|u| (t.clone(), u.clone()))).collect();
        for (thread, turn) in targets {
            self.call("turn/interrupt", json!({"threadId":thread,"turnId":turn}), Call::Interrupt)?;
        }
        Ok(())
    }
    /// A process/tree/join adapter must provide positive completion; never inferred from silence.
    pub fn cleaned(&mut self, owned_tree_empty: bool, all_joined: bool, now: u64) -> Result<(), Error> {
        self.clock(now)?;
        if self.ownership_unverified {
            return Err(Error::CleanupUnverified);
        }
        if !matches!(
            self.phase,
            Phase::Interrupting | Phase::Terminating | Phase::Killing | Phase::Joining | Phase::Failed
        ) {
            return Err(Error::Protocol);
        }
        if !owned_tree_empty || !all_joined {
            return Err(Error::Cleanup);
        }
        self.phase = Phase::Discarded;
        self.ledger.clear();
        self.pending_bytes = 0;
        self.items.clear();
        self.item_bytes = 0;
        self.threads.clear();
        self.closed_turns.clear();
        self.calls.clear();
        self.queue.clear();
        self.queue_bytes = 0;
        self.ui(UiEvent::Discarded { generation: self.generation })
    }
    pub(super) fn report_and_stop(&mut self, error: Error, now: u64) -> Result<(), Error> {
        self.clock(now)?;
        let _: Result<(), Error> = self.fail(error);
        Ok(())
    }
    pub(super) fn cleanup_unverified(&mut self, now: u64) -> Result<(), Error> {
        self.clock(now)?;
        self.ownership_unverified = true;
        self.phase = Phase::Failed;
        self.silence = None;
        self.ui(UiEvent::Error { generation: self.generation, code: Error::CleanupUnverified.code().into() })
    }
    fn fail<T>(&mut self, e: Error) -> Result<T, Error> {
        self.queue.clear();
        self.queue_bytes = 0;
        if e == Error::Limit {
            // Hard overflow has no room for arbitrary payloads. Scrub them and reserve only
            // a fixed error + KILL; do not claim a terminal answer was delivered.
            self.pending_bytes = 0;
            self.items.clear();
            self.item_bytes = 0;
            for p in self.ledger.values_mut() {
                if matches!(p.delivery, Delivery::NotAttempted | Delivery::Queued) {
                    p.delivery = Delivery::Undelivered;
                }
                p.params = Value::Null;
                p.menu.choices.clear();
                p.size = 0;
            }
            let control = match self.phase {
                Phase::Joining => Action::Join,
                Phase::Killing | Phase::Failed => Action::Kill,
                _ => {
                    self.phase = Phase::Killing;
                    self.cleanup_deadline = self.now.saturating_add(STEP_MS);
                    Action::Kill
                }
            };
            self.silence = None;
            let _ = self.ui(UiEvent::Error { generation: self.generation, code: e.code().into() });
            let _ = self.emit(control);
            return Err(e);
        }
        for p in self.ledger.values_mut() {
            if p.delivery == Delivery::Queued {
                p.delivery = Delivery::Undelivered;
            }
        }
        let _ = self.ui(UiEvent::Error { generation: self.generation, code: e.code().into() });
        if self.stop(self.now).is_err() {
            return self.fail(Error::Limit);
        }
        Err(e)
    }
}
