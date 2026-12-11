//! The stdio loop (ADR-0001 §4.2): reader, dispatcher tasks and one writer on a current_thread runtime.
//! I1: the reader never writes stdout and never waits for an in-flight slot (T1 refuses with -32001);
//! the only place it waits is an output slot (`tx.send`).
//! I2: output goes through `send().await` only (try_send is a clippy error), so nothing is dropped silently.
//! I3: the writer task alone owns stdout and is drained and flushed before the process exits.

use crate::jsonrpc::{
    encode_error, encode_error_with_data, encode_notification, encode_request, encode_result, scan, ReadLine, Scan,
    CONNECTION_UNAVAILABLE, INTERNAL_ERROR, INVALID_PARAMS, MAX_LINE_BYTES, SERVER_BUSY, SESSION_LIMIT,
};
use crate::permission::{
    self, PendingPermission, PermissionDecision, PermissionState, MAX_PERMISSION_LINE_BYTES, PERMISSION_TIMEOUT,
};
use crate::server::{truncate, Connection, Step};
use crate::{EXIT_OK, EXIT_PEER};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::{JoinSet, LocalSet};

/// ADR-0001 T1–T3. Values are [추정] until the R2 measurements in the PR confirm them.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub in_flight: usize,
    pub out_queue: usize,
    pub shutdown_grace: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Limits { in_flight: 32, out_queue: 64, shutdown_grace: Duration::from_secs(2) }
    }
}

pub type Reply = Pin<Box<dyn Future<Output = Result<Value, HandlerError>>>>;
pub type AsyncHandler = Rc<dyn Fn(Option<Value>, Ctx) -> Reply>;

/// A handler failure that keeps the JSON-RPC error code instead of collapsing every case to -32603.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandlerError {
    Internal,
    InvalidParams,
    ServerBusy,
    /// G4-A: the process already holds MAX_SESSIONS sessions.
    SessionLimit,
    /// G4-A: a well-formed session id that the process does not hold.
    SessionNotFound,
    /// G4-B: a path-policy refusal, carried as `error.data.code`.
    Path(&'static str),
    /// G4-B: root IO/identity/local-filesystem failure (-32603 + workspace_unavailable).
    WorkspaceUnavailable,
    /// G4-C1: a connection control refusal (-32004) carrying a fixed code in `error.data.code`.
    Connection(&'static str),
    /// G4-C1: the connection coordinator already runs another control operation.
    ConnectionBusy,
    /// G4-C1: invalid params on a connection control request (-32602 + invalid_params).
    InvalidParamsCode(&'static str),
}

impl HandlerError {
    pub fn code(self) -> i64 {
        match self {
            Self::Internal => INTERNAL_ERROR,
            Self::InvalidParams => INVALID_PARAMS,
            Self::ServerBusy => SERVER_BUSY,
            Self::SessionLimit => SESSION_LIMIT,
            Self::SessionNotFound => INVALID_PARAMS,
            Self::Path(_) => INVALID_PARAMS,
            Self::WorkspaceUnavailable => INTERNAL_ERROR,
            Self::Connection(_) => CONNECTION_UNAVAILABLE,
            Self::ConnectionBusy => SERVER_BUSY,
            Self::InvalidParamsCode(_) => INVALID_PARAMS,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Internal => "Internal error",
            Self::InvalidParams => "Invalid params",
            Self::ServerBusy => "Server busy",
            Self::SessionLimit => "Session limit reached",
            Self::SessionNotFound => "Invalid params",
            Self::Path(_) => "Invalid params",
            Self::WorkspaceUnavailable => "Internal error",
            Self::Connection(_) => "Connection unavailable",
            Self::ConnectionBusy => "Server busy",
            Self::InvalidParamsCode(_) => "Invalid params",
        }
    }

    /// A stable app-level code in `error.data.code`, when the wire contract defines one.
    pub fn data(self) -> Option<&'static str> {
        match self {
            Self::SessionLimit => Some("session_limit"),
            Self::SessionNotFound => Some("session_not_found"),
            Self::Path(code) => Some(code),
            Self::WorkspaceUnavailable => Some("workspace_unavailable"),
            Self::Connection(code) => Some(code),
            Self::ConnectionBusy => Some("connection_busy"),
            Self::InvalidParamsCode(code) => Some(code),
            _ => None,
        }
    }
}

/// G4-A: the session table cancels a turn or every turn without the reader knowing its internals.
pub trait SessionControl {
    fn cancel(&self, session: &str);
    fn cancel_all(&self);
}

impl From<()> for HandlerError {
    fn from((): ()) -> Self {
        Self::Internal
    }
}

/// The output went away or the request was cancelled; the handler should wind down.
#[derive(Debug, PartialEq)]
pub struct Stopped;

/// What a running request may do: stream notifications, ask for one simulation-only approval and
/// watch for its cancellation.
pub struct Ctx {
    out: mpsc::Sender<String>,
    cancel: watch::Receiver<bool>,
    permissions: Rc<PermissionState>,
    /// G4-C1: notifications that must follow this request's result (`_rf/chatgpt/openUrl` after the
    /// login ack). The dispatcher drains this only after it has queued the result.
    #[allow(dead_code)] // The G4-C1 fixture (test-provider) is the only user until real login starts.
    deferred: Rc<RefCell<VecDeque<String>>>,
}
impl Ctx {
    /// G4-C1 fixture tests: a standalone context with no outstanding request.
    #[cfg(all(test, feature = "test-provider"))]
    pub(crate) fn fixture_test_ctx(out: mpsc::Sender<String>) -> Self {
        let (fire, cancel) = watch::channel(false);
        // Keep the sender alive for the test process: a closed channel looks like shutdown to
        // Notifier and would suppress the mock login's ended event.
        std::mem::forget(fire);
        Self { out, cancel, permissions: PermissionState::new(), deferred: Rc::new(RefCell::new(VecDeque::new())) }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel.borrow()
    }
    /// Resolves once `session/cancel` (or shutdown) reaches this request.
    pub async fn cancelled(&self) {
        let _ = self.cancel.clone().wait_for(|c| *c).await;
    }

    /// A handle for notifications that outlive this request (a mock login that finishes later).
    pub fn notifier(&self) -> Notifier {
        Notifier { out: self.out.clone(), cancel: self.cancel.clone() }
    }

    /// Queue `method` to be sent after this request's result. Order within the queue is preserved.
    #[allow(dead_code)] // G4-C1 fixture only; keep the ordering primitive for real login in C2.
    pub(crate) fn reply_then(&self, method: &str, params: &Value) {
        self.deferred.borrow_mut().push_back(encode_notification(method, params));
    }

    async fn send_text(&self, text: String) -> Result<(), Stopped> {
        if self.is_cancelled() {
            return Err(Stopped);
        }
        tokio::select! {
            biased;
            _ = self.cancelled() => Err(Stopped),
            r = self.out.send(text) => r.map_err(|_| Stopped),
        }
    }

    /// Delivered in order, or Err. Once cancelled nothing more is sent, even if it was waiting for room.
    /// Updates already in the output queue when the cancel arrives (at most `out_queue`) still go out;
    /// the app drops late updates for a cancelled prompt (GUARD #14 LOW-2, ADR §4.3).
    pub async fn notify(&self, method: &str, params: &Value) -> Result<(), Stopped> {
        self.send_text(encode_notification(method, params)).await
    }

    /// G4-A: a prompt handler adopts its session's cancel channel before any work. Other handlers
    /// keep the per-call channel created by the reader.
    pub(crate) fn adopt_cancel(&mut self, cancel: watch::Receiver<bool>) {
        self.cancel = cancel;
    }

    /// G4-A: close drops only this session's pending approval.
    pub(crate) fn cancel_session_permissions(&self, session: &str) {
        self.permissions.cancel_session(session);
    }

    /// G4-B: a root change cancels every pending approval in this engine.
    pub(crate) fn cancel_all_permissions(&self) {
        self.permissions.cancel_all();
    }

    /// Send one `session/request_permission` and wait for its JSON-RPC response. The reader keeps
    /// routing cancel/EOF/responses while this waits; no polling.
    pub async fn request_permission(
        &self,
        session: &str,
        turn: u64,
        call_id: &str,
        params: &Value,
    ) -> PermissionDecision {
        self.request_permission_for(session, turn, call_id, params, PERMISSION_TIMEOUT).await
    }

    /// The 600 s production wait, with an explicit deadline for unit tests.
    async fn request_permission_for(
        &self,
        session: &str,
        turn: u64,
        call_id: &str,
        params: &Value,
        timeout: Duration,
    ) -> PermissionDecision {
        let deadline = Instant::now() + timeout;
        let hash = params
            .get("toolCall")
            .and_then(|tool| tool.get("contentHash"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Ok(pending) = self.permissions.begin(session, turn, call_id, hash, &permission::OPTIONS, deadline) else {
            return PermissionDecision::Unavailable;
        };
        let PendingPermission { id, options, reply } = pending;
        let line = encode_request(&Value::String(id.clone()), "session/request_permission", params);
        if line.len().saturating_sub(1) > MAX_PERMISSION_LINE_BYTES {
            self.permissions.cancel(&id);
            return PermissionDecision::Unavailable;
        }
        if self.send_text(line).await.is_err() {
            self.permissions.cancel(&id);
            return PermissionDecision::Cancelled;
        }
        // G2E-H1: a cancel or deadline that becomes ready in the same poll as the reply wins. The
        // reply branch rechecks both before accepting anything (ARCH §3.2 fail-closed).
        let decision = tokio::select! {
            biased;
            _ = self.cancelled() => {
                self.permissions.cancel(&id);
                PermissionDecision::Cancelled
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                self.permissions.cancel(&id);
                PermissionDecision::Timeout
            }
            reply = reply => {
                if self.is_cancelled() {
                    PermissionDecision::Cancelled
                } else if Instant::now() >= deadline {
                    PermissionDecision::Timeout
                } else {
                    match reply {
                        Ok(reply) => permission::decide(&options, reply),
                        Err(_) => PermissionDecision::Invalid,
                    }
                }
            }
        };
        // A synthetic follow-up event may only follow an allow that is still inside its deadline
        // and not cancelled; recheck once more on the way out of the wait.
        if decision == PermissionDecision::Allowed {
            if self.is_cancelled() {
                return PermissionDecision::Cancelled;
            }
            if Instant::now() >= deadline {
                return PermissionDecision::Timeout;
            }
        }
        decision
    }
}

/// G4-C1: a cloneable notification handle used by a control operation that finishes after its
/// request (the mock login). It respects shutdown cancellation and never touches stdout directly.
#[derive(Clone)]
pub struct Notifier {
    out: mpsc::Sender<String>,
    cancel: watch::Receiver<bool>,
}

impl Notifier {
    pub async fn notify(&self, method: &str, params: &Value) -> Result<(), Stopped> {
        if *self.cancel.borrow() {
            return Err(Stopped);
        }
        let line = encode_notification(method, params);
        let mut cancel = self.cancel.clone();
        tokio::select! {
            biased;
            _ = cancel.wait_for(|c| *c) => Err(Stopped),
            r = self.out.send(line) => r.map_err(|_| Stopped),
        }
    }
}

pub struct Engine {
    conn: Connection,
    handlers: HashMap<String, AsyncHandler>,
    limits: Limits,
    diag: fn(&str),
    session_control: Option<Rc<dyn SessionControl>>,
}

impl Engine {
    pub fn new(version: &str, limits: Limits, diag: fn(&str)) -> Self {
        Engine {
            conn: Connection::new(version, Box::new(diag)),
            handlers: HashMap::new(),
            limits,
            diag,
            session_control: None,
        }
    }

    /// G4-A: `session/cancel` and shutdown reach the current turn of each session.
    pub fn attach_session_control(&mut self, control: Rc<dyn SessionControl>) {
        self.session_control = Some(control);
    }

    pub fn register(&mut self, method: &str, handler: AsyncHandler) {
        self.conn.expose(method);
        self.handlers.insert(method.into(), handler);
    }

    /// Runs until stdin ends, stdout closes, or the peer breaks; returns the exit code.
    pub async fn serve<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin + 'static>(self, input: R, output: W) -> i32 {
        LocalSet::new().run_until(self.serve_local(input, output)).await
    }

    async fn serve_local<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin + 'static>(
        mut self,
        mut input: R,
        output: W,
    ) -> i32 {
        let diag = self.diag;
        let (tx, rx) = mpsc::channel::<String>(self.limits.out_queue);
        let mut writer = tokio::task::spawn_local(write_out(rx, output, diag));
        let gate = Arc::new(Semaphore::new(self.limits.in_flight));
        // G4-A/G4-B: a small separate gate keeps session control and workspace calls usable under
        // full prompt load without letting control calls spawn unbounded tasks.
        let control_gate = Arc::new(Semaphore::new(4));
        let permissions = PermissionState::new();
        // Keyed by sessionId; requests without one (None) are reached only by shutdown, never by a cancel.
        let mut tokens: HashMap<Option<String>, Vec<watch::Sender<bool>>> = HashMap::new();
        let mut tasks = JoinSet::new();
        let mut writer_code = None;
        // LOW-5: one stderr line per burst of refusals, plus a count when a slot is taken again.
        let mut refused: u64 = 0;
        // G2E-L1: ignored permission responses get at most one line per burst plus a count.
        let mut ignored: u64 = 0;
        let mut line = Vec::new();
        let read_code = loop {
            while tasks.try_join_next().is_some() {}
            tokens.retain(|_, v| {
                v.retain(|t| !t.is_closed());
                !v.is_empty()
            });
            let step = tokio::select! {
                w = &mut writer => {
                    writer_code = Some(w.unwrap_or(EXIT_PEER));
                    break EXIT_OK;
                }
                r = read_line(&mut input, &mut line) => r,
            };
            let msg = match step {
                Ok(ReadLine::Line(l)) => l,
                Ok(ReadLine::Eof) => break EXIT_OK,
                Ok(ReadLine::TooLong) => {
                    diag(&format!("line exceeds {MAX_LINE_BYTES} bytes"));
                    break EXIT_PEER;
                }
                Err(_) => {
                    diag("stdin read failed");
                    break EXIT_PEER;
                }
            };
            match self.conn.route(&msg) {
                Step::Quiet => {}
                Step::Reply(text) => {
                    if tx.send(text).await.is_err() {
                        break EXIT_OK;
                    }
                }
                Step::Response { id, result } => {
                    if !permissions.deliver(&id, result) {
                        ignored += 1;
                        if ignored == 1 {
                            diag("permission response ignored");
                        }
                    }
                }
                Step::Invalid { id, text } => {
                    permissions.invalidate(&id);
                    if tx.send(text).await.is_err() {
                        break EXIT_OK;
                    }
                }
                Step::Cancel(session) => {
                    // G4-A: the session's own turn, not any other session's.
                    if let Some(control) = &self.session_control {
                        control.cancel(&session);
                    }
                    for t in tokens.get(&Some(session)).into_iter().flatten() {
                        let _ = t.send(true);
                    }
                }
                Step::Call { id, method, params } => {
                    // T1 (ADR-0001, decided A): a full gate refuses at once. The reader never waits for a slot,
                    // so session/cancel, responses to engine requests and stdin EOF are always read (§4.2).
                    // G4-A/G4-B: session control and workspace open/refresh are tiny local calls and
                    // must still work when all prompt slots are used.
                    let control = is_control(&method);
                    let slot = if control {
                        let Ok(slot) = control_gate.clone().try_acquire_owned() else {
                            if tx.send(encode_error(&id, SERVER_BUSY, "Server busy")).await.is_err() {
                                break EXIT_OK;
                            }
                            continue;
                        };
                        Some(slot)
                    } else {
                        let Ok(slot) = gate.clone().try_acquire_owned() else {
                            refused += 1;
                            if refused == 1 {
                                diag(&format!("in-flight limit reached: {}", truncate(&method, 64)));
                            }
                            if tx.send(encode_error(&id, SERVER_BUSY, "Server busy")).await.is_err() {
                                break EXIT_OK;
                            }
                            continue;
                        };
                        Some(slot)
                    };
                    report_refused(&mut refused, diag);
                    report_ignored(&mut ignored, diag);
                    let session = params.as_ref().and_then(|p| p.get("sessionId")).and_then(Value::as_str);
                    let (fire, cancel) = watch::channel(false);
                    tokens.entry(session.map(str::to_owned)).or_default().push(fire);
                    let handler = self.handlers[&method].clone();
                    let out = tx.clone();
                    let permissions = permissions.clone();
                    tasks.spawn_local(async move {
                        let deferred = Rc::new(RefCell::new(VecDeque::new()));
                        let ctx = Ctx { out: out.clone(), cancel, permissions, deferred: deferred.clone() };
                        let text = match handler(params, ctx).await {
                            Ok(v) => encode_result(&id, &v),
                            Err(error) => {
                                diag(&format!("handler failed: {}", truncate(&method, 64)));
                                encode_error_with_data(&id, error.code(), error.message(), error.data())
                            }
                        };
                        let _ = out.send(text).await; // Err: the writer is gone, which is the exit path already.
                                                      // G4-C1: only now may the ack's follow-up notification (`openUrl`) go out.
                        loop {
                            let next = deferred.borrow_mut().pop_front();
                            let Some(line) = next else { break };
                            if out.send(line).await.is_err() {
                                break;
                            }
                        }
                        drop(slot);
                    });
                }
            }
        };
        report_refused(&mut refused, diag);
        report_ignored(&mut ignored, diag);
        // Shutdown (ADR §4.2 I3): no new requests, cancel the running ones, give them the grace period.
        if let Some(control) = &self.session_control {
            control.cancel_all();
        }
        for t in tokens.values().flatten() {
            let _ = t.send(true);
        }
        permissions.cancel_all();
        let grace = self.limits.shutdown_grace;
        if tokio::time::timeout(grace, async { while tasks.join_next().await.is_some() {} }).await.is_err() {
            diag("shutdown: requests ignored cancel; stopped");
            tasks.shutdown().await;
        }
        drop(tx);
        self.handlers.clear();
        let write_code = match writer_code {
            Some(c) => c,
            None => tokio::time::timeout(grace, writer).await.map_or_else(
                |_| {
                    diag("shutdown: stdout not drained");
                    EXIT_PEER
                },
                |w| w.unwrap_or(EXIT_PEER),
            ),
        };
        if read_code == EXIT_PEER {
            EXIT_PEER
        } else {
            write_code
        }
    }
}

/// Tiny control calls that must work under full prompt load. Codex has no login cancel; only
/// Claude's remains. `_rf/codex/status` intentionally runs on the normal gate: it is a bounded
/// worker, not a control call.
fn is_control(method: &str) -> bool {
    matches!(
        method,
        "_rf/session/list"
            | "_rf/session/close"
            | "_rf/workspace/open"
            | "_rf/workspace/refresh"
            | "_rf/listConnections"
            | "_rf/connection/capabilities"
            | "_rf/login"
            | "_rf/claude/login/cancel"
    )
}

fn report_refused(refused: &mut u64, diag: fn(&str)) {
    if *refused > 1 {
        diag(&format!("in-flight limit: {refused} requests refused", refused = *refused));
    }
    *refused = 0;
}

fn report_ignored(ignored: &mut u64, diag: fn(&str)) {
    if *ignored > 1 {
        diag(&format!("permission responses ignored: {ignored} total", ignored = *ignored));
    }
    *ignored = 0;
}

async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R, line: &mut Vec<u8>) -> std::io::Result<ReadLine> {
    line.clear();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok(ReadLine::Eof);
        }
        match scan(buf, MAX_LINE_BYTES, line) {
            Scan::More(n) => r.consume(n),
            Scan::Done(n) => {
                r.consume(n);
                return Ok(ReadLine::Line(std::mem::take(line)));
            }
            Scan::TooLong => return Ok(ReadLine::TooLong),
        }
    }
}

/// The only owner of stdout. Flushes whenever the queue runs empty. A closed stdout (EPIPE) is exit 0.
async fn write_out<W: AsyncWrite + Unpin>(mut rx: mpsc::Receiver<String>, mut out: W, diag: fn(&str)) -> i32 {
    let fail = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            diag("stdout closed by the app");
            EXIT_OK
        } else {
            diag("stdout write failed");
            EXIT_PEER
        }
    };
    while let Some(text) = rx.recv().await {
        let mut r = out.write_all(text.as_bytes()).await;
        if r.is_ok() && rx.is_empty() {
            r = out.flush().await;
        }
        if let Err(e) = r {
            return fail(e);
        }
    }
    out.flush().await.map_or_else(fail, |_| EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn permission_timeout_clears_the_pending_slot() {
        let (tx, mut rx) = mpsc::channel(8);
        let (_fire, cancel) = watch::channel(false);
        let permissions = PermissionState::new();
        let ctx =
            Ctx { out: tx, cancel, permissions: permissions.clone(), deferred: Rc::new(RefCell::new(VecDeque::new())) };
        let params = json!({"sessionId":"s","toolCall":{"toolCallId":"c"},"options":[]});
        let (decision, line) =
            tokio::join!(ctx.request_permission_for("s", 1, "c", &params, Duration::from_millis(20)), rx.recv());
        assert_eq!(decision, PermissionDecision::Timeout);
        assert!(line.unwrap().contains("session/request_permission"));
        assert_eq!(permissions.pending_count(), 0);
    }

    /// G2E-H1: an allow-once delivered after the deadline is never accepted, even when the reply
    /// and the timer are ready at the same time; the prompt ends as Timeout.
    #[tokio::test]
    async fn a_late_allow_after_the_deadline_is_timeout_not_allowed() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (tx, _rx) = mpsc::channel(8);
                let (_fire, cancel) = watch::channel(false);
                let permissions = PermissionState::new();
                let ctx = Ctx {
                    out: tx,
                    cancel,
                    permissions: permissions.clone(),
                    deferred: Rc::new(RefCell::new(VecDeque::new())),
                };
                let params = json!({"sessionId":"s","toolCall":{"toolCallId":"c"},"options":[]});
                let table = permissions.clone();
                let late = tokio::task::spawn_local(async move {
                    // Past the 15 ms deadline: the timer is already ready, so the reply is late.
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    table.deliver(&json!("p_0"), Ok(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}})))
                });
                let decision = ctx.request_permission_for("s", 1, "c", &params, Duration::from_millis(15)).await;
                assert_eq!(decision, PermissionDecision::Timeout);
                assert!(!late.await.unwrap(), "an expired deliver must be refused");
                assert_eq!(permissions.pending_count(), 0);
            })
            .await;
    }

    /// G2E-L2: a local limit failure is not an app response error and leaves no pending slot.
    #[tokio::test]
    async fn an_oversize_request_line_is_unavailable_without_pending() {
        let (tx, _rx) = mpsc::channel(8);
        let (_fire, cancel) = watch::channel(false);
        let permissions = PermissionState::new();
        let ctx =
            Ctx { out: tx, cancel, permissions: permissions.clone(), deferred: Rc::new(RefCell::new(VecDeque::new())) };
        let params = json!({"sessionId":"s","padding": "x".repeat(MAX_PERMISSION_LINE_BYTES)});
        let decision = ctx.request_permission_for("s", 1, "c", &params, Duration::from_secs(1)).await;
        assert_eq!(decision, PermissionDecision::Unavailable);
        assert_eq!(permissions.pending_count(), 0);
    }

    #[test]
    fn only_claude_login_cancel_is_a_control_call() {
        assert!(is_control("_rf/claude/login/cancel"));
        assert!(is_control("_rf/login"));
        assert!(!is_control("_rf/codex/login/cancel"));
        assert!(!is_control("_rf/chatgpt/login/cancel"));
        assert!(!is_control("_rf/codex/status"));
    }

    /// G2E-L1: a burst of ignored responses writes one first line and one count, not one per line.
    #[test]
    fn ignored_permission_diagnostics_are_limited_per_burst() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn count(_: &str) {
            CALLS.fetch_add(1, Ordering::SeqCst);
        }
        let mut ignored = 0;
        ignored += 1;
        report_ignored(&mut ignored, count);
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
        for _ in 0..10 {
            ignored += 1;
        }
        report_ignored(&mut ignored, count);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        report_ignored(&mut ignored, count);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }
}
