//! G4-C connection work in the reducer: the engine's snapshot, the app's connection task and the
//! Send rule's connection half. Everything here belongs to one engine generation; a new engine
//! starts from nothing (Send off until its own snapshot and capabilities).
//!
//! Rules (contract §2, §3):
//! - A status counts only when it is the first one of this engine or has a higher `seq`. A
//!   failed request is shown next to its action ([`ConnectionOutcome::Failed`]); it never touches
//!   the status, so it cannot spoil an earlier ready or fake a same-seq error.
//! - A sign-in is one attempt: the ack names it, its `openUrl` and `ended` count only for it and
//!   only once. Cancel, a folder switch and closing the window cancel it; anything that arrives
//!   later is ignored. A successful sign-in is never a ready connection by itself.
//! - The sign-in page opens only after [`SignInUrl::is_allowed`], and only as an app command.

use std::collections::HashMap;

use super::{AppState, Command, EnginePhase};
use crate::connection::{
    Account, AttemptId, Capabilities, ConnectTarget, ConnectionAction, ConnectionBlock, ConnectionFailure,
    ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, ExecutionPolicy, KindCapability, KindInfo,
    Provider, SignInUrl, is_label,
};
use crate::folder::FolderStatus;
use crate::ids::OpId;
use crate::input::{ReplyBody, ReplyError};

/// What one connection request in flight was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConnOp {
    List,
    Capabilities,
    Set(Provider),
    Login(Provider),
    CancelLogin(AttemptId),
    Accounts,
    SetActive,
    Rename,
    SignOut,
    Disconnect(Provider),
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
    /// Its `openUrl` was handled (at most once).
    url_seen: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Conn {
    pub(super) status: Option<ConnectionStatus>,
    capabilities: Capabilities,
    kinds: Vec<KindInfo>,
    accounts: Option<Vec<Account>>,
    pub(super) ops: HashMap<OpId, ConnOp>,
    login: Option<Login>,
    outcome: Option<ConnectionOutcome>,
    bootstrapped: bool,
}

impl Conn {
    /// The engine run ended (failure): nothing of it counts any more.
    pub(super) fn end_run(&mut self) {
        *self = Conn::default();
    }

    fn pending(&self, wanted: impl Fn(&ConnOp) -> bool) -> bool {
        self.ops.values().any(wanted)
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

    /// The ChatGPT accounts the engine listed; `None` before or when the list failed.
    pub fn accounts(&self) -> Option<&[Account]> {
        self.conn.accounts.as_deref()
    }

    /// The last result or failure of a connection action (shown next to it).
    pub fn connection_outcome(&self) -> Option<&ConnectionOutcome> {
        self.conn.outcome.as_ref()
    }

    /// The provider whose sign-in runs now.
    pub fn signing_in(&self) -> Option<Provider> {
        self.conn.login.as_ref().map(|l| l.provider)
    }

    /// Only a live, acknowledged, not-cancelled attempt may execute a sign-in page effect.
    pub fn current_login_attempt(&self) -> Option<&AttemptId> {
        self.conn.login.as_ref().filter(|login| !login.cancel)?.attempt.as_ref()
    }

    /// The capability of the active connection's kind, if this engine named one.
    pub fn active_capability(&self) -> Option<&KindCapability> {
        let kind = self.conn.status.as_ref()?.kind.as_deref()?;
        self.conn.capabilities.of(kind)
    }

    /// Connection buttons may act: an engine runs in a bound folder, no switch, not closing.
    /// Settings shows "Open a folder to connect a provider" without a folder.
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
        if ops.pending(|o| matches!(o, ConnOp::Set(_) | ConnOp::SetActive)) {
            ConnectionTask::Switching
        } else if ops.pending(|o| matches!(o, ConnOp::Disconnect(_) | ConnOp::SignOut)) {
            ConnectionTask::Disconnecting
        } else if ops.pending(|o| matches!(o, ConnOp::List | ConnOp::Capabilities)) {
            ConnectionTask::Checking
        } else {
            ConnectionTask::Idle
        }
    }

    /// Why the connection does not allow Send (`None`: it does). The connection half of
    /// `can_send`: active state ready AND the engine's capability for that kind allows chat AND
    /// no connection task. Unknown, missing or unavailable capabilities refuse.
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
        let chat = self.active_capability().is_some_and(|c| c.can_chat && c.policy != ExecutionPolicy::Disabled);
        if chat { None } else { Some(ConnectionBlock::Unavailable) }
    }

    // ── inputs ──────────────────────────────────────────────────────────────────────────────

    fn listed(&self, local_id: &str) -> bool {
        self.conn.accounts.as_ref().is_some_and(|accounts| accounts.iter().any(|a| a.local_id == local_id))
    }

    fn can_start_connection_work(&self) -> bool {
        self.can_change_connection() && self.connection_task() == ConnectionTask::Idle
    }

    /// A request without params (list, capabilities, accounts).
    fn conn_request(&mut self, kind: ConnOp, out: &mut Vec<Command>) {
        let op = self.alloc_op();
        let generation = self.generation;
        let command = match &kind {
            ConnOp::List => Command::ListConnections { generation, op },
            ConnOp::Capabilities => Command::ConnectionCapabilities { generation, op },
            ConnOp::Accounts => Command::ListAccounts { generation, op },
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

    /// Settings opened: list, capabilities and accounts (each at most once in flight).
    pub(super) fn check_connections(&mut self, out: &mut Vec<Command>) {
        if !self.can_change_connection() {
            return;
        }
        self.refresh_connections(true, out);
    }

    fn refresh_connections(&mut self, accounts: bool, out: &mut Vec<Command>) {
        if !self.conn.pending(|o| *o == ConnOp::List) {
            self.conn_request(ConnOp::List, out);
        }
        if !self.conn.pending(|o| *o == ConnOp::Capabilities) {
            self.conn_request(ConnOp::Capabilities, out);
        }
        if accounts {
            self.refresh_accounts(out);
        }
    }

    fn refresh_accounts(&mut self, out: &mut Vec<Command>) {
        if !self.conn.pending(|o| *o == ConnOp::Accounts) {
            self.conn_request(ConnOp::Accounts, out);
        }
    }

    pub(super) fn sign_in(&mut self, provider: Provider, local_id: Option<String>, out: &mut Vec<Command>) {
        if !self.can_start_connection_work() {
            return;
        }
        if !self.conn.capabilities.of(provider.wire()).is_some_and(|c| c.can_login) {
            return;
        }
        let account_ok = match (&local_id, provider) {
            (None, _) => true,
            (Some(id), Provider::ChatGpt) => self.listed(id),
            (Some(_), Provider::ClaudeCode) => false,
        };
        if !account_ok {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::Login { generation: self.generation, op, provider, local_id });
        self.conn.ops.insert(op, ConnOp::Login(provider));
        self.conn.login = Some(Login { provider, op: Some(op), attempt: None, cancel: false, url_seen: false });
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

    fn send_cancel(&mut self, provider: Provider, attempt: AttemptId, out: &mut Vec<Command>) {
        if !self.live {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::CancelLogin { generation: self.generation, op, provider, attempt: attempt.clone() });
        self.conn.ops.insert(op, ConnOp::CancelLogin(attempt));
    }

    /// Folder switch or window closing: the attempt is cancelled and forgotten now, so its late
    /// ack, page or end change nothing. A pending ack is cancelled when it arrives.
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
        let valid = match &target {
            ConnectTarget::ClaudeCode { model } => model.as_deref().is_none_or(is_label),
            ConnectTarget::ChatGpt { local_id, model } => {
                self.listed(local_id) && model.as_deref().is_none_or(is_label)
            }
        };
        if !valid {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::SetConnection { generation: self.generation, op, target });
        self.conn.ops.insert(op, ConnOp::Set(provider));
        self.conn.outcome = None;
    }

    pub(super) fn use_account(&mut self, local_id: String, out: &mut Vec<Command>) {
        if !self.can_start_connection_work() || !self.listed(&local_id) {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::SetActiveAccount { generation: self.generation, op, local_id });
        self.conn.ops.insert(op, ConnOp::SetActive);
        self.conn.outcome = None;
    }

    /// A display label only; it does not block Send.
    pub(super) fn rename_account(&mut self, local_id: String, label: String, out: &mut Vec<Command>) {
        if !self.can_change_connection() || !self.listed(&local_id) || !is_label(&label) {
            return;
        }
        if self.conn.pending(|o| *o == ConnOp::Rename) {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::RenameAccount { generation: self.generation, op, local_id, label });
        self.conn.ops.insert(op, ConnOp::Rename);
        self.conn.outcome = None;
    }

    pub(super) fn sign_out(&mut self, local_id: String, out: &mut Vec<Command>) {
        if !self.can_start_connection_work() || !self.listed(&local_id) {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::SignOut { generation: self.generation, op, local_id });
        self.conn.ops.insert(op, ConnOp::SignOut);
        self.conn.outcome = None;
    }

    pub(super) fn disconnect(&mut self, provider: Provider, out: &mut Vec<Command>) {
        if !self.can_start_connection_work() {
            return;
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
            self.conn.status = Some(status);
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
            ConnOp::Capabilities => {
                // `-32601` (an engine before G4-C) or any failure: nothing is allowed.
                self.conn.capabilities = match result {
                    Ok(ReplyBody::Capabilities(kinds)) => Capabilities::Known(kinds),
                    _ => Capabilities::Unavailable,
                };
            }
            ConnOp::Accounts => {
                self.conn.accounts = match result {
                    Ok(ReplyBody::Accounts(accounts)) => Some(accounts),
                    _ => None,
                };
            }
            ConnOp::Set(provider) => self.status_reply(ConnectionAction::Connect(provider), result),
            ConnOp::Disconnect(provider) => self.status_reply(ConnectionAction::Disconnect(provider), result),
            ConnOp::SetActive => {
                self.status_reply(ConnectionAction::UseAccount, result);
                self.refresh_accounts(out);
            }
            ConnOp::Rename => {
                match result {
                    Ok(ReplyBody::AccountRenamed) => self.conn.outcome = Some(ConnectionOutcome::Renamed),
                    other => self.failed(ConnectionAction::Rename, &other),
                }
                self.refresh_accounts(out);
            }
            ConnOp::SignOut => {
                match result {
                    Ok(ReplyBody::SignedOut { remote_revoked, local_deleted }) => {
                        self.conn.outcome = Some(ConnectionOutcome::SignedOut { remote_revoked, local_deleted });
                    }
                    other => self.failed(ConnectionAction::SignOut, &other),
                }
                self.refresh_connections(true, out);
            }
            ConnOp::Login(provider) => self.login_ack(op, provider, result, out),
            ConnOp::CancelLogin(attempt) => self.cancel_reply(&attempt, result),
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

    /// `_rf/chatgpt/openUrl`: only the current ChatGPT attempt's page, once, and only when it is
    /// exactly the expected sign-in page. Anything else cancels the attempt.
    pub(super) fn open_url(&mut self, attempt: AttemptId, url: SignInUrl, out: &mut Vec<Command>) {
        let Some(login) = self.conn.login.as_mut() else { return };
        let current = login.provider == Provider::ChatGpt && login.attempt.as_ref() == Some(&attempt);
        if !current || login.cancel || login.url_seen {
            return;
        }
        login.url_seen = true;
        if url.is_allowed() {
            out.push(Command::OpenSignInPage { attempt, url });
            return;
        }
        self.reject_sign_in_link(attempt, out);
    }

    /// Keep the original bad-link reason after cancel acknowledgement or a late ended event.
    /// Remove the attempt before sending CancelLogin so neither can overwrite this outcome.
    pub(super) fn reject_sign_in_link(&mut self, attempt: AttemptId, out: &mut Vec<Command>) {
        if self.signing_in() != Some(Provider::ChatGpt) || self.current_login_attempt() != Some(&attempt) {
            return;
        }
        self.conn.login = None;
        self.conn.outcome = Some(ConnectionOutcome::Failed {
            action: ConnectionAction::SignIn(Provider::ChatGpt),
            failure: ConnectionFailure::BadSignInLink,
        });
        self.send_cancel(Provider::ChatGpt, attempt, out);
    }

    /// `login/ended` of the current, not cancelled attempt; late, cancelled or foreign ones change
    /// nothing. A success
    /// refreshes the snapshot; only the engine's status can make the connection ready.
    pub(super) fn login_ended(
        &mut self,
        provider: Provider,
        attempt: &AttemptId,
        ok: bool,
        _local_id: Option<String>,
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
            self.refresh_connections(provider == Provider::ChatGpt, out);
        }
    }
}
