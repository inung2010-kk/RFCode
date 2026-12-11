//! G4-C connection work in the reducer: the engine's snapshot, the app's connection task and the
//! Send rule's connection half. Everything here belongs to one engine generation; a new engine
//! starts from nothing (Send off until its own snapshot and capabilities).
//!
//! Rules (contract §2-3, Codex CLI amendment r3 §3):
//! - A status counts only when it is the first one of this engine or has a higher `seq`. A
//!   failed request is shown next to its action ([`ConnectionOutcome::Failed`]); it never touches
//!   the status, so it cannot spoil an earlier ready or fake a same-seq error.
//! - A sign-in is one attempt: the ack names it, its `ended` counts only for it and only once.
//!   Cancel, a folder switch and closing the window cancel it in its own namespace; anything that
//!   arrives later is ignored. A successful sign-in is never a ready connection by itself.
//! - Codex has no in-app sign-in (C1 r8): the user runs `codex login` in Terminal. The app keeps
//!   only a per-generation observation ([`CodexAuth`]) from `_rf/codex/status`; a check result
//!   counts only while `(FolderRunId?, Generation, connection epoch)` is still the one it started
//!   with (r3 §3.3, R2-L2: a missing folder is one value, and None↔Some is a mismatch). Without a
//!   folder there is no engine, so Check does not start (the view says so).
//! - A capabilities version other than 2 or a deprecated `_rf/chatgpt/*` notification turns the
//!   connection features off for this engine: no fallback, nothing opened (r3 §3.1, §5.3-9).

use std::collections::HashMap;

use super::codex::codex_chat_allowed;
use super::{AppState, Command, EnginePhase};
use crate::codex::CodexConsent;
use crate::connection::{
    AttemptId, Capabilities, CodexAuth, ConnectTarget, ConnectionAction, ConnectionBlock, ConnectionFailure,
    ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, ExecutionPolicy, KindCapability, KindInfo,
    Provider, is_label,
};
use crate::folder::{FolderRunId, FolderStatus};
use crate::ids::{Generation, OpId};
use crate::input::{ReplyBody, ReplyError};

/// What one `_rf/codex/status` was started for (r3 §3.3-2). Its result counts only while all
/// three are unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StatusBinding {
    run: Option<FolderRunId>,
    generation: Generation,
    epoch: u64,
}

/// What one connection request in flight was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConnOp {
    List,
    Capabilities,
    Set(Provider),
    Login(Provider),
    CancelLogin(AttemptId),
    CodexStatus(StatusBinding),
    Disconnect(Provider),
    /// G4-C2 `_rf/codex/consent/get`.
    ConsentGet,
    /// G4-C2 `_rf/codex/consent/set`.
    ConsentSet,
}

/// The one sign-in attempt of this engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Login {
    provider: Provider,
    /// `_rf/login` asked and not acknowledged yet.
    op: Option<OpId>,
    /// From the ack on.
    attempt: Option<AttemptId>,
    /// Cancel was asked (sent once the attempt is known).
    cancel: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Conn {
    pub(super) status: Option<ConnectionStatus>,
    capabilities: Capabilities,
    kinds: Vec<KindInfo>,
    pub(super) ops: HashMap<OpId, ConnOp>,
    login: Option<Login>,
    outcome: Option<ConnectionOutcome>,
    bootstrapped: bool,
    /// The installed Codex CLI sign-in as last observed in this generation.
    codex: CodexAuth,
    /// Connection generation: grows on Disconnect, setConnection, a folder switch, window close
    /// and protocol incompatibility, so a status check started before is stale.
    epoch: u64,
    /// The engine spoke an old or unknown connection protocol: features stay off for it.
    pub(super) incompatible: bool,
    /// G4-C2: the Codex consent this engine reported (not consented until it says so).
    pub(super) consent: CodexConsent,
}

impl Conn {
    /// The engine run ended (failure): nothing of it counts any more.
    pub(super) fn end_run(&mut self) {
        *self = Conn::default();
    }

    fn pending(&self, wanted: impl Fn(&ConnOp) -> bool) -> bool {
        self.ops.values().any(wanted)
    }

    pub(super) fn consent_busy(&self) -> bool {
        self.pending(|o| matches!(o, ConnOp::ConsentGet | ConnOp::ConsentSet))
    }
}

/// How a failed connection reply is shown. Unknown codes stay codes (the view words them as a
/// general error); nothing here is ever read as ready.
fn failure_of(result: &Result<ReplyBody, ReplyError>) -> ConnectionFailure {
    match result {
        Err(ReplyError::Connection { data: Some(code), .. }) => ConnectionFailure::Code(code.clone()),
        Err(ReplyError::Timeout) => ConnectionFailure::Timeout,
        Err(ReplyError::Closed) => ConnectionFailure::Closed,
        _ => ConnectionFailure::General,
    }
}

impl AppState {
    // ── what the view reads ─────────────────────────────────────────────────────────────────

    /// This engine's `_rf/connection/capabilities` snapshot.
    pub fn capabilities(&self) -> &Capabilities {
        &self.conn.capabilities
    }

    /// `_rf/listConnections` kinds (labels, locks), in the engine's order.
    pub fn connection_kinds(&self) -> &[KindInfo] {
        &self.conn.kinds
    }

    /// The last result or failure of a connection action (shown next to it).
    pub fn connection_outcome(&self) -> Option<&ConnectionOutcome> {
        self.conn.outcome.as_ref()
    }

    /// The installed Codex CLI sign-in as last observed for this engine (never a Send reason).
    pub fn codex_auth(&self) -> CodexAuth {
        self.conn.codex
    }

    /// The provider whose sign-in runs now.
    pub fn signing_in(&self) -> Option<Provider> {
        self.conn.login.as_ref().map(|l| l.provider)
    }

    /// The live, acknowledged, not-cancelled attempt.
    pub fn current_login_attempt(&self) -> Option<&AttemptId> {
        self.conn.login.as_ref().filter(|login| !login.cancel)?.attempt.as_ref()
    }

    /// The capability of the active connection's kind, if this engine named one.
    pub fn active_capability(&self) -> Option<&KindCapability> {
        let kind = self.conn.status.as_ref()?.kind.as_deref()?;
        self.conn.capabilities.of(kind)
    }

    /// Connection buttons may act: an engine runs in a bound folder, no switch, not closing.
    /// Settings shows "Open a folder to connect a provider" without a folder (the engine runs
    /// in the open folder, so there is none to ask).
    pub fn can_change_connection(&self) -> bool {
        matches!(self.phase, EnginePhase::Ready)
            && self.live
            && self.folder.as_ref().is_some_and(|f| f.status == FolderStatus::Bound)
            && self.switch.is_none()
    }

    /// The app's connection work in flight (contract §2).
    pub fn connection_task(&self) -> ConnectionTask {
        if let Some(login) = &self.conn.login {
            return ConnectionTask::SigningIn(login.provider);
        }
        let ops = &self.conn;
        if ops.pending(|o| matches!(o, ConnOp::Set(_))) {
            ConnectionTask::Switching
        } else if ops.pending(|o| matches!(o, ConnOp::Disconnect(_))) {
            ConnectionTask::Disconnecting
        } else if ops.pending(|o| matches!(o, ConnOp::List | ConnOp::Capabilities | ConnOp::CodexStatus(_))) {
            ConnectionTask::Checking
        } else {
            ConnectionTask::Idle
        }
    }

    /// Why the connection does not allow Send (`None`: it does). The connection half of
    /// `can_send`: active state ready AND the engine's capability for that kind allows chat AND
    /// no connection task. Unknown, missing, unavailable or incompatible capabilities refuse;
    /// Codex refuses in this build (r3 §3.2).
    pub fn connection_block(&self) -> Option<ConnectionBlock> {
        match self.connection_task() {
            ConnectionTask::Idle => {}
            ConnectionTask::SigningIn(_) => return Some(ConnectionBlock::SigningIn),
            ConnectionTask::Checking => return Some(ConnectionBlock::Checking),
            ConnectionTask::Switching | ConnectionTask::Disconnecting => return Some(ConnectionBlock::Busy),
        }
        let Some(status) = &self.conn.status else { return Some(ConnectionBlock::NoProvider) };
        match status.state {
            ConnectionState::None => return Some(ConnectionBlock::NoProvider),
            ConnectionState::Error => return Some(ConnectionBlock::Unavailable),
            ConnectionState::Ready => {}
        }
        let Some(capability) = self.active_capability() else { return Some(ConnectionBlock::Unavailable) };
        match Provider::from_wire(&capability.kind) {
            // r8.3: `canChat`, `codex_passthrough` and the current v6 consent.
            Some(Provider::Codex) => match codex_chat_allowed(capability, &self.conn.consent) {
                Ok(()) => None,
                Err(true) => Some(ConnectionBlock::CodexConsent),
                Err(false) => Some(ConnectionBlock::Unavailable),
            },
            _ if capability.can_chat
                && matches!(capability.policy, ExecutionPolicy::Fixture | ExecutionPolicy::TextOnly) =>
            {
                None
            }
            _ => Some(ConnectionBlock::Unavailable),
        }
    }

    // ── inputs ──────────────────────────────────────────────────────────────────────────────

    fn can_start_connection_work(&self) -> bool {
        self.can_change_connection() && self.connection_task() == ConnectionTask::Idle && !self.conn.incompatible
    }

    /// The engine lists the provider as not available in this build (`release_gate`).
    fn locked(&self, provider: Provider) -> bool {
        self.conn.kinds.iter().any(|k| k.kind == provider.wire() && !k.available)
    }

    /// A request without params (list, capabilities).
    fn conn_request(&mut self, kind: ConnOp, out: &mut Vec<Command>) {
        let op = self.alloc_op();
        let generation = self.generation;
        let command = match &kind {
            ConnOp::List => Command::ListConnections { generation, op },
            ConnOp::Capabilities => Command::ConnectionCapabilities { generation, op },
            // The others carry params; their callers build them.
            _ => return,
        };
        out.push(command);
        self.conn.ops.insert(op, kind);
    }

    /// After the first bind of this engine: its snapshot and capabilities, once.
    pub(super) fn bootstrap_connection(&mut self, out: &mut Vec<Command>) {
        if self.conn.bootstrapped || !self.live {
            return;
        }
        self.conn.bootstrapped = true;
        self.conn_request(ConnOp::List, out);
        self.conn_request(ConnOp::Capabilities, out);
    }

    /// Settings opened: list and capabilities (each at most once in flight).
    pub(super) fn check_connections(&mut self, out: &mut Vec<Command>) {
        if !self.can_change_connection() || self.conn.incompatible {
            return;
        }
        self.refresh_connections(out);
    }

    fn refresh_connections(&mut self, out: &mut Vec<Command>) {
        if !self.conn.pending(|o| *o == ConnOp::List) {
            self.conn_request(ConnOp::List, out);
        }
        if !self.conn.pending(|o| *o == ConnOp::Capabilities) {
            self.conn_request(ConnOp::Capabilities, out);
        }
    }

    /// The binding a status check started now carries (r3 §3.3-2, R2-L2).
    fn status_binding(&self) -> StatusBinding {
        StatusBinding { run: self.folder.as_ref().map(|f| f.run), generation: self.generation, epoch: self.conn.epoch }
    }

    /// A status check started before now must not commit: Disconnect, set, folder switch, window
    /// closing, incompatibility. The observation is no longer known.
    pub(super) fn end_connection_checks(&mut self) {
        self.conn.epoch += 1;
        self.conn.codex = CodexAuth::Unchecked;
    }

    /// "Check connection" for Codex: `_rf/codex/status {}`. Never a connection and never Send.
    pub(super) fn check_codex(&mut self, out: &mut Vec<Command>) {
        let provider = Provider::Codex;
        if !self.can_start_connection_work()
            || self.conn.capabilities.of(provider.wire()).is_none()
            || self.locked(provider)
        {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::CodexStatus { generation: self.generation, op });
        let binding = self.status_binding();
        self.conn.ops.insert(op, ConnOp::CodexStatus(binding));
        self.conn.outcome = None;
    }

    /// Claude Code only. C1 r8: RF Code never runs the Codex CLI's login; a Codex sign-in is
    /// refused here (no command, no task).
    pub(super) fn sign_in(&mut self, provider: Provider, out: &mut Vec<Command>) {
        if provider == Provider::Codex || !self.can_start_connection_work() || self.locked(provider) {
            return;
        }
        if !self.conn.capabilities.of(provider.wire()).is_some_and(|c| c.can_login) {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::Login { generation: self.generation, op, provider });
        self.conn.ops.insert(op, ConnOp::Login(provider));
        self.conn.login = Some(Login { provider, op: Some(op), attempt: None, cancel: false });
        self.conn.outcome = None;
    }

    /// Cancel the current attempt (button or Settings closed). Before the ack it is cancelled as
    /// soon as the ack names it.
    pub(super) fn cancel_sign_in(&mut self, out: &mut Vec<Command>) {
        let live = self.live;
        let Some(login) = self.conn.login.as_mut() else { return };
        if login.cancel {
            return;
        }
        login.cancel = true;
        if !live {
            self.conn.login = None;
            return;
        }
        if let Some(attempt) = login.attempt.clone() {
            let provider = login.provider;
            self.send_cancel(provider, attempt, out);
        }
    }

    /// Cancel in the attempt's own namespace (r3 §3.1: a cross-namespace cancel is a no-op).
    fn send_cancel(&mut self, provider: Provider, attempt: AttemptId, out: &mut Vec<Command>) {
        if !self.live {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::CancelLogin { generation: self.generation, op, provider, attempt: attempt.clone() });
        self.conn.ops.insert(op, ConnOp::CancelLogin(attempt));
    }

    /// Folder switch, window closing or an incompatible engine: the attempt is cancelled and
    /// forgotten now, so its late ack or end change nothing. A pending ack is cancelled when it
    /// arrives.
    pub(super) fn end_sign_in(&mut self, out: &mut Vec<Command>) {
        let Some(login) = self.conn.login.take() else { return };
        if let (Some(attempt), false) = (login.attempt, login.cancel) {
            self.send_cancel(login.provider, attempt, out);
        }
    }

    pub(super) fn connect(&mut self, target: ConnectTarget, out: &mut Vec<Command>) {
        if !self.can_start_connection_work() {
            return;
        }
        let provider = target.provider();
        if self.conn.capabilities.of(provider.wire()).is_none() {
            return;
        }
        let model = match &target {
            ConnectTarget::ClaudeCode { model } | ConnectTarget::Codex { model } => model,
        };
        if !model.as_deref().is_none_or(is_label) {
            return;
        }
        self.conn.epoch += 1;
        let op = self.alloc_op();
        out.push(Command::SetConnection { generation: self.generation, op, target });
        self.conn.ops.insert(op, ConnOp::Set(provider));
        self.conn.outcome = None;
    }

    /// Release the RF connection only: never a CLI logout (r3 §3.1).
    pub(super) fn disconnect(&mut self, provider: Provider, out: &mut Vec<Command>) {
        if !self.can_start_connection_work() {
            return;
        }
        self.end_connection_checks();
        if provider == Provider::Codex {
            // C2: the Codex turns and their questions end with the connection.
            self.stop_codex_turns(out);
        }
        let op = self.alloc_op();
        out.push(Command::Disconnect { generation: self.generation, op, provider });
        self.conn.ops.insert(op, ConnOp::Disconnect(provider));
        self.conn.outcome = None;
    }

    // ── engine ──────────────────────────────────────────────────────────────────────────────

    /// The only way a status gets in: the first of this engine (seq 0 included), then only a
    /// higher seq.
    pub(super) fn accept_status(&mut self, status: ConnectionStatus) {
        if self.conn.status.as_ref().is_none_or(|seen| status.seq > seen.seq) {
            // C2 r8.1: Codex is not signed in for this environment. The Check result is no
            // longer known (a later Check fills it again); Send is off with the error state, and
            // RF Code never signs in by itself.
            if status.state == ConnectionState::Error && status.code.as_deref() == Some("codex_auth_expired") {
                self.forget_codex_sign_in();
            }
            self.conn.status = Some(status);
        }
    }

    fn forget_codex_sign_in(&mut self) {
        self.conn.codex = CodexAuth::Unchecked;
        for kind in &mut self.conn.kinds {
            if kind.kind == Provider::Codex.wire() {
                kind.signed_in = None;
            }
        }
    }

    /// C2 `authExpired` for this engine: the same as the `codex_auth_expired` status. The Check
    /// result is dropped, the Codex connection shows the error and Send is off.
    pub(super) fn codex_auth_expired(&mut self) {
        self.forget_codex_sign_in();
        if let Some(status) = self.conn.status.as_mut()
            && status.kind.as_deref() == Some(Provider::Codex.wire())
        {
            status.state = ConnectionState::Error;
            status.code = Some("codex_auth_expired".into());
        }
    }

    /// r3 §3.1/§5.3-9: an old protocol. The one handling: the sign-in is cancelled, the check
    /// results are dropped, login, chat and Send stay off for this engine, and (G4C1R1-M8, the
    /// first time) every turn and approval ends and the engine's child is stopped.
    pub(super) fn connection_incompatible(&mut self, out: &mut Vec<Command>) {
        let first = !self.conn.incompatible;
        self.conn.incompatible = true;
        self.conn.capabilities = Capabilities::Incompatible;
        self.end_sign_in(out);
        self.end_connection_checks();
        if first {
            self.stop_incompatible_run(out);
        }
    }

    fn failed(&mut self, action: ConnectionAction, result: &Result<ReplyBody, ReplyError>) {
        self.conn.outcome = Some(ConnectionOutcome::Failed { action, failure: failure_of(result) });
    }

    pub(super) fn connection_reply(
        &mut self,
        op: OpId,
        kind: ConnOp,
        result: Result<ReplyBody, ReplyError>,
        out: &mut Vec<Command>,
    ) {
        match kind {
            ConnOp::List => match result {
                Ok(ReplyBody::Connections { kinds, active }) => {
                    self.conn.kinds = kinds;
                    self.accept_status(active);
                }
                other => self.failed(ConnectionAction::Check, &other),
            },
            ConnOp::Capabilities => match result {
                _ if self.conn.incompatible => {}
                Ok(ReplyBody::Capabilities(kinds)) => {
                    let passthrough = kinds.iter().any(|k| {
                        Provider::from_wire(&k.kind) == Some(Provider::Codex)
                            && k.policy == ExecutionPolicy::CodexPassthrough
                    });
                    self.conn.capabilities = Capabilities::Known(kinds);
                    if passthrough && !self.conn.consent_busy() && self.live {
                        let op = self.alloc_op();
                        out.push(Command::CodexConsentGet { generation: self.generation, op });
                        self.conn.ops.insert(op, ConnOp::ConsentGet);
                    }
                }
                Ok(ReplyBody::CapabilitiesIncompatible) => self.connection_incompatible(out),
                // `-32601` (an engine before G4-C) or any failure: nothing is allowed.
                _ => self.conn.capabilities = Capabilities::Unavailable,
            },
            ConnOp::CodexStatus(binding) => self.codex_status_reply(binding, result),
            ConnOp::Set(provider) => self.status_reply(ConnectionAction::Connect(provider), result),
            ConnOp::Disconnect(provider) => self.status_reply(ConnectionAction::Disconnect(provider), result),
            ConnOp::Login(provider) => self.login_ack(op, provider, result, out),
            ConnOp::CancelLogin(attempt) => self.cancel_reply(&attempt, result),
            ConnOp::ConsentGet | ConnOp::ConsentSet => self.consent_reply(result),
        }
    }

    /// The engine's consent tuple. Only the current r8.3 tuple, accepted, allows Codex Send; an
    /// older tuple (v5, r8.2) is incompatible and never carries over.
    fn consent_reply(&mut self, result: Result<ReplyBody, ReplyError>) {
        if self.conn.incompatible {
            return;
        }
        match result {
            Ok(ReplyBody::CodexConsent { tuple, accepted }) => {
                self.conn.consent = match (tuple.is_current(self.codex_schema.as_deref()), accepted) {
                    (false, _) => CodexConsent::Incompatible,
                    (true, true) => CodexConsent::Accepted(tuple),
                    (true, false) => CodexConsent::Required(tuple),
                };
            }
            // Contract v1.1 §6: no pinned schema digest yet, so the engine has no tuple to offer.
            // Nothing to accept; the consent panel hides.
            Err(ReplyError::Connection { data: Some(code), .. }) if code == "codex_version_unsupported" => {
                self.conn.consent = CodexConsent::Unsupported;
            }
            other => {
                // Not known: Codex Send stays off. A withdrawal already turned it off.
                if !matches!(self.conn.consent, CodexConsent::Required(_)) {
                    self.conn.consent = CodexConsent::Failed;
                }
                self.failed(ConnectionAction::Consent, &other);
            }
        }
    }

    /// r3 §3.3: a late result (any of the three changed) commits nothing and says nothing. A
    /// failure invalidates the observation; only `connection_busy` leaves it as it was.
    fn codex_status_reply(&mut self, binding: StatusBinding, result: Result<ReplyBody, ReplyError>) {
        if binding != self.status_binding() || self.conn.incompatible {
            return;
        }
        match result {
            Ok(ReplyBody::CodexStatus { signed_in }) => {
                self.conn.codex = if signed_in { CodexAuth::SignedIn } else { CodexAuth::SignedOut };
                self.conn.outcome = Some(ConnectionOutcome::CodexChecked);
            }
            Err(ReplyError::Connection { data: Some(ref code), .. }) if code == "connection_busy" => {
                self.failed(ConnectionAction::CheckCodex, &result);
            }
            other => {
                self.conn.codex = CodexAuth::Unchecked;
                self.failed(ConnectionAction::CheckCodex, &other);
            }
        }
    }

    /// A Status result goes through the same seq rule as a notification; a failure stays with
    /// its action and leaves the status alone.
    fn status_reply(&mut self, action: ConnectionAction, result: Result<ReplyBody, ReplyError>) {
        match result {
            Ok(ReplyBody::ConnectionChanged(status)) => self.accept_status(status),
            other => self.failed(action, &other),
        }
    }

    fn login_ack(
        &mut self,
        op: OpId,
        provider: Provider,
        result: Result<ReplyBody, ReplyError>,
        out: &mut Vec<Command>,
    ) {
        let mine = self.conn.login.as_ref().is_some_and(|l| l.op == Some(op));
        match result {
            Ok(ReplyBody::LoginStarted { attempt }) => {
                if !mine {
                    // Abandoned (folder switch, window closing) before its ack: cancel it now.
                    self.send_cancel(provider, attempt, out);
                    return;
                }
                let Some(login) = self.conn.login.as_mut() else { return };
                login.op = None;
                login.attempt = Some(attempt.clone());
                if login.cancel {
                    self.send_cancel(provider, attempt, out);
                }
            }
            other => {
                if mine {
                    self.conn.login = None;
                    self.failed(ConnectionAction::SignIn(provider), &other);
                }
            }
        }
    }

    fn cancel_reply(&mut self, attempt: &AttemptId, result: Result<ReplyBody, ReplyError>) {
        let Some(login) = self.conn.login.as_ref().filter(|l| l.attempt.as_ref() == Some(attempt)) else { return };
        let provider = login.provider;
        self.conn.login = None;
        match result {
            Ok(ReplyBody::LoginCancelled) => self.conn.outcome = Some(ConnectionOutcome::SignInCancelled(provider)),
            other => self.failed(ConnectionAction::SignIn(provider), &other),
        }
    }

    /// `login/ended` of the current, not cancelled attempt, in its own namespace; late,
    /// duplicate, cancelled or foreign ones change nothing. A success refreshes the snapshot;
    /// only the engine's status can make the connection ready. Only Claude Code has attempts
    /// (C1 r8), so a Codex end never matches and never changes [`CodexAuth`].
    pub(super) fn login_ended(
        &mut self,
        provider: Provider,
        attempt: &AttemptId,
        ok: bool,
        code: Option<String>,
        out: &mut Vec<Command>,
    ) {
        // G4C1-SWIFT4-1 (contract §3.2): once Cancel was asked for, the attempt's own end is a
        // late callback, success or not. Its cancel reply (or that reply's failure) ends it.
        let current = self
            .conn
            .login
            .as_ref()
            .is_some_and(|l| l.provider == provider && l.attempt.as_ref() == Some(attempt) && !l.cancel);
        if !current {
            return;
        }
        self.conn.login = None;
        self.conn.outcome = Some(match (ok, code) {
            (true, _) => ConnectionOutcome::SignedIn(provider),
            (false, Some(code)) if code.ends_with("_login_cancelled") => ConnectionOutcome::SignInCancelled(provider),
            (false, code) => ConnectionOutcome::Failed {
                action: ConnectionAction::SignIn(provider),
                failure: code.map_or(ConnectionFailure::General, ConnectionFailure::Code),
            },
        });
        if ok && self.can_change_connection() {
            self.refresh_connections(out);
        }
    }
}
