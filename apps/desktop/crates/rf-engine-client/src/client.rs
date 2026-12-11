use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rf_code_state::{
    Command, EngineEvent, EngineStop, Folder, FolderIdentity, Generation, OpId, Provider, ReplyBody, ReplyError,
    SessionActivity, SessionInfo, WorkspaceError, WorkspaceInfo,
};
use serde_json::json;

use crate::codex;
use crate::connection::{self, ConnReply};
use crate::error::ClientError;
use crate::event::{Activity, EventQueue, EventReceiver, EventSink, SendResult, StopState};
use crate::framing::{FrameError, LineFramer, LineQueue, QueueError, QueueStats};
use crate::jsonrpc::{self, Incoming, WireId};
use crate::limits::EngineLimits;
use crate::pending::{PendingKind, PendingState};
use crate::process::{DoneSignal, EngineConfig, ExitState, GroupCleanup, spawn_child, start_supervisor};
use crate::timer::Timer;
use crate::writer::{WriteQueue, WriteStats};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownReport {
    pub exit_code: Option<i32>,
    pub killed: bool,
    pub timed_out: bool,
    pub joined_threads: usize,
}

/// One engine run. The client owns the generation, command generation check and child lifecycle;
/// a restart is a new client, never a reused one.
pub struct EngineClient {
    generation: Generation,
    pid: u32,
    cwd: PathBuf,
    limits: EngineLimits,
    writer: Arc<WriteQueue>,
    lines: Arc<LineQueue>,
    pending: Arc<PendingState>,
    sink: Arc<EventSink>,
    exit: Arc<ExitState>,
    cleanup: Arc<GroupCleanup>,
    reader_done: Arc<DoneSignal>,
    parser_done: Arc<DoneSignal>,
    activity: Arc<Activity>,
    timer: Option<Timer>,
    writer_thread: Option<JoinHandle<()>>,
    reader_thread: Option<JoinHandle<()>>,
    parser_thread: Option<JoinHandle<()>>,
    supervisor: Option<JoinHandle<()>>,
    events: Option<EventReceiver>,
    report: Option<ShutdownReport>,
}

impl EngineClient {
    pub fn spawn(config: EngineConfig) -> Result<Self, ClientError> {
        let child = spawn_child(&config)?;
        let pid = child.pid;
        let events = EventQueue::new(config.limits.max_subscription_events, config.limits.max_subscription_bytes);
        let lines = Arc::new(LineQueue::new(config.limits.max_queued_lines, config.limits.max_queued_bytes));
        let writer = Arc::new(WriteQueue::new(config.limits.max_queued_write_bytes, config.limits.max_queued_requests));
        let pending = Arc::new(PendingState::new());
        let exit = Arc::new(ExitState::new());
        let reader_done = Arc::new(DoneSignal::new());
        let parser_done = Arc::new(DoneSignal::new());
        let activity = Arc::new(Activity::default());
        let stop = Arc::new(StopState::default());
        let cleanup = GroupCleanup::new(pid);
        let sink = EventSink::new(
            config.generation,
            events.clone(),
            config.limits.event_send_timeout,
            stop.clone(),
            writer.clone(),
            lines.clone(),
            cleanup.clone(),
        );
        let supervisor = start_supervisor(
            child.child,
            exit.clone(),
            cleanup.clone(),
            parser_done.clone(),
            activity.clone(),
            parser_stall(config.limits.event_send_timeout),
            config.limits.parser_wait_max,
            sink.clone(),
        );
        let writer_thread = spawn_writer(child.stdin, writer.clone(), sink.clone(), activity.clone());
        let reader_thread = spawn_reader(
            child.stdout,
            lines.clone(),
            sink.clone(),
            activity.clone(),
            reader_done.clone(),
            config.limits.max_line_bytes,
            config.limits.read_chunk_bytes,
        );
        let timer = Timer::start(pending.clone(), sink.clone(), activity.clone());
        let parser_thread = spawn_parser(
            lines.clone(),
            pending.clone(),
            writer.clone(),
            sink.clone(),
            activity.clone(),
            parser_done.clone(),
        );
        Ok(Self {
            generation: config.generation,
            pid,
            cwd: config.cwd,
            limits: config.limits,
            writer,
            lines,
            pending,
            sink,
            exit,
            cleanup,
            reader_done,
            parser_done,
            activity,
            timer: Some(timer),
            writer_thread: Some(writer_thread),
            reader_thread: Some(reader_thread),
            parser_thread: Some(parser_thread),
            supervisor: Some(supervisor),
            events: Some(EventReceiver::new(events, config.generation, stop)),
            report: None,
        })
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Take the one typed event receiver. Call once, before sending commands that expect events.
    pub fn take_events(&mut self) -> Option<EventReceiver> {
        self.events.take()
    }

    pub fn activity(&self) -> crate::event::ActivitySnapshot {
        self.activity.snapshot()
    }

    pub fn queue_stats(&self) -> (QueueStats, WriteStats) {
        (self.lines.stats(), self.writer.stats())
    }

    pub fn send(&mut self, command: Command) -> Result<(), ClientError> {
        // App commands (files) have no generation: they are never for the engine.
        let Some(generation) = command.generation() else {
            return Err(ClientError::WrongGeneration);
        };
        if generation != self.generation {
            return Err(ClientError::WrongGeneration);
        }
        match command {
            Command::SpawnEngine { .. } => Ok(()),
            Command::Initialize { op, .. } => {
                let deadline = Instant::now() + self.limits.initialize_timeout;
                self.request("initialize", initialize_params(), op, PendingKind::Initialize, Some(deadline))
            }
            Command::NewSession { op, .. } => {
                let deadline = Instant::now() + self.limits.request_timeout;
                // Strict UTF-8: a lossy path would name another directory (G4-B).
                let cwd = self.cwd.to_str().ok_or(ClientError::FolderMismatch)?;
                self.request("session/new", json!({"cwd": cwd}), op, PendingKind::NewSession, Some(deadline))
            }
            Command::OpenWorkspace { op, folder, .. } => {
                if self.cwd.to_str() != Some(folder.path.as_str()) {
                    return Err(ClientError::FolderMismatch);
                }
                let deadline = Instant::now() + self.limits.request_timeout;
                self.request("_rf/workspace/open", open_params(&folder), op, PendingKind::OpenWorkspace, Some(deadline))
            }
            Command::RefreshWorkspace { op, .. } => {
                let deadline = Instant::now() + self.limits.request_timeout;
                self.request("_rf/workspace/refresh", json!({}), op, PendingKind::RefreshWorkspace, Some(deadline))
            }
            Command::Prompt { op, session_id, text, .. } => {
                let params = json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]});
                self.request("session/prompt", params, op, PendingKind::Prompt, None)
            }
            Command::CancelTurn { session_id, .. } => self.notify("session/cancel", json!({"sessionId": session_id})),
            Command::RespondPermission { request_id, outcome, .. } => {
                let line = jsonrpc::permission_result(&request_id, &outcome)
                    .map_err(|error| ClientError::Encode(error.to_string()))?;
                self.enqueue_write(line)
            }
            Command::CloseSession { op, session_id, .. } => {
                let deadline = Instant::now() + self.limits.request_timeout;
                let params = json!({"sessionId": session_id});
                self.request("_rf/session/close", params, op, PendingKind::CloseSession, Some(deadline))
            }
            Command::ListSessions { op, .. } => {
                let deadline = Instant::now() + self.limits.request_timeout;
                self.request("_rf/session/list", json!({}), op, PendingKind::ListSessions, Some(deadline))
            }
            Command::ShutdownEngine { .. } => {
                let _ = self.shutdown(self.limits.shutdown_grace);
                Ok(())
            }
            Command::ListConnections { op, .. } => self.control("_rf/listConnections", json!({}), op, ConnReply::List),
            Command::ConnectionCapabilities { op, .. } => {
                self.control("_rf/connection/capabilities", json!({}), op, ConnReply::Capabilities)
            }
            Command::SetConnection { op, target, .. } => {
                self.control("_rf/setConnection", connection::set_connection_params(&target), op, ConnReply::Status)
            }
            // C1 r8: only Claude Code signs in through RF Code. A Codex login or cancel is refused
            // before any write (the Codex CLI signs in with `codex login` in Terminal).
            Command::Login { op, provider, .. } => {
                let params = connection::login_params(provider).ok_or(ClientError::NoCodexSignIn)?;
                self.control("_rf/login", params, op, ConnReply::LoginAck)
            }
            Command::CancelLogin { op, provider, attempt, .. } => {
                let method = connection::cancel_method(provider).ok_or(ClientError::NoCodexSignIn)?;
                self.control(method, json!({"attemptId": attempt.as_str()}), op, ConnReply::LoginCancelled)
            }
            Command::CodexStatus { op, .. } => {
                self.control(connection::CODEX_STATUS, json!({}), op, ConnReply::CodexStatus)
            }
            Command::CodexConsentGet { op, .. } => self.control(codex::CONSENT_GET, json!({}), op, ConnReply::Consent),
            Command::CodexConsentSet { op, tuple, accepted, .. } => {
                self.control(codex::CONSENT_SET, codex::consent_set_params(&tuple, accepted), op, ConnReply::Consent)
            }
            // Contract v1.1 §3: only the key, the menu index and the typed fields go back.
            Command::CodexRespond { op, key, index, fields, .. } => self.control(
                codex::RESPOND,
                codex::respond_params(&key, index, fields.as_ref()),
                op,
                ConnReply::CodexDelivery,
            ),
            Command::CodexDismiss { op, key, .. } => {
                self.control(codex::DISMISS, codex::dismiss_params(&key), op, ConnReply::CodexDelivery)
            }
            Command::Disconnect { op, provider, .. } => {
                self.control("_rf/disconnect", json!({"kind": provider.wire()}), op, ConnReply::Status)
            }
            Command::SaveConversation(_)
            | Command::LoadConversation(_)
            | Command::DeleteStored(_)
            | Command::DeleteAllStored
            | Command::FlushSaves => Err(ClientError::WrongGeneration),
        }
    }

    fn request(
        &self,
        method: &str,
        params: serde_json::Value,
        op: OpId,
        kind: PendingKind,
        deadline: Option<Instant>,
    ) -> Result<(), ClientError> {
        let id = self.pending.allocate(op, kind);
        let line = match jsonrpc::request(id, method, params) {
            Ok(line) => line,
            Err(error) => {
                self.pending.remove(id);
                return Err(ClientError::Encode(error.to_string()));
            }
        };
        if let Err(error) = enqueue_or_stop(&self.writer, &self.sink, line) {
            self.pending.remove(id);
            return Err(error);
        }
        if let Some(deadline) = deadline
            && !self.timer.as_ref().is_some_and(|timer| timer.add(id, deadline))
        {
            self.pending.remove(id);
            return Err(ClientError::TimerClosed);
        }
        Ok(())
    }

    /// A G4-C connection request: the control timeout, its typed result.
    fn control(&self, method: &str, params: serde_json::Value, op: OpId, reply: ConnReply) -> Result<(), ClientError> {
        let deadline = Instant::now() + self.limits.request_timeout;
        self.request(method, params, op, PendingKind::Connection(reply), Some(deadline))
    }

    fn notify(&self, method: &str, params: serde_json::Value) -> Result<(), ClientError> {
        let line = jsonrpc::notification(method, params).map_err(|error| ClientError::Encode(error.to_string()))?;
        self.enqueue_write(line)
    }

    fn enqueue_write(&self, line: Vec<u8>) -> Result<(), ClientError> {
        enqueue_or_stop(&self.writer, &self.sink, line)
    }

    /// Bounded shutdown: drain the writer, wait for a normal exit and both workers, then terminate
    /// the process group and join every thread. It never joins a thread while the child (or a
    /// grandchild that inherited stdout) may still be blocked on a pipe.
    pub fn shutdown(&mut self, timeout: Duration) -> ShutdownReport {
        if let Some(report) = &self.report {
            return report.clone();
        }
        let started = Instant::now();
        // A parser waiting for event room must not hold the joins below: from here a full
        // subscription ends delivery instead of waiting (G2-N backpressure).
        self.sink.begin_shutdown();
        self.writer.finish();
        let deadline = started + timeout;
        let exited = self.exit.wait_until(deadline);
        let reader_done = self.reader_done.wait_until(deadline);
        let parser_done = self.parser_done.wait_until(deadline);
        let mut timed_out = false;
        let mut killed = false;
        if !exited || !reader_done || !parser_done {
            // A direct child may already be gone while a grandchild still holds stdout. Terminate
            // the whole group, not just the direct child, before any join (G1-H2).
            killed = true;
            timed_out = !exited;
            self.cleanup.ensure();
            let hard = Instant::now() + Duration::from_secs(2);
            let _ = self.exit.wait_until(hard);
            self.reader_done.wait_until(hard);
            self.parser_done.wait_until(hard);
        }
        self.lines.close();
        self.writer.stop();
        let mut joined_threads = 0;
        if let Some(mut timer) = self.timer.take() {
            timer.stop();
            joined_threads += 1;
        }
        for handle in
            [self.reader_thread.take(), self.parser_thread.take(), self.writer_thread.take(), self.supervisor.take()]
                .into_iter()
                .flatten()
        {
            let _ = handle.join();
            joined_threads += 1;
        }
        let report = ShutdownReport { exit_code: self.exit.code(), killed, timed_out, joined_threads };
        self.report = Some(report.clone());
        report
    }
}

impl Drop for EngineClient {
    fn drop(&mut self) {
        let _ = self.shutdown(self.limits.shutdown_grace);
    }
}

/// A full writer is a controlled `BacklogFull` close. A writer that is merely `Finishing` during
/// shutdown is normal: it must never overwrite the real stop reason (G1-R3/M22).
fn enqueue_or_stop(writer: &WriteQueue, sink: &EventSink, line: Vec<u8>) -> Result<(), ClientError> {
    if let Err(error) = writer.enqueue(line) {
        if error == QueueError::Full {
            sink.stop(EngineStop::BacklogFull);
        }
        return Err(match error {
            QueueError::Full => ClientError::WriterFull,
            QueueError::Closed => ClientError::WriterClosed,
        });
    }
    Ok(())
}

fn initialize_params() -> serde_json::Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "rf-code-mac", "title": "RF Code", "version": env!("CARGO_PKG_VERSION")}
    })
}

fn spawn_writer(
    mut stdin: std::process::ChildStdin,
    queue: Arc<WriteQueue>,
    sink: Arc<EventSink>,
    activity: Arc<Activity>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("rf-engine-client-writer".into())
        .spawn(move || {
            while let Some(item) = queue.pop() {
                activity.bump_writer();
                if stdin.write_all(&item.line).and_then(|_| stdin.flush()).is_err() {
                    sink.stop(EngineStop::WriteFailed);
                    queue.stop();
                    return;
                }
                queue.complete(item.bytes);
            }
        })
        .expect("failed to start writer thread")
}

fn spawn_reader(
    mut stdout: std::process::ChildStdout,
    lines: Arc<LineQueue>,
    sink: Arc<EventSink>,
    activity: Arc<Activity>,
    reader_done: Arc<DoneSignal>,
    max_line_bytes: usize,
    read_chunk_bytes: usize,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("rf-engine-client-reader".into())
        .spawn(move || {
            struct DoneOnDrop(Arc<DoneSignal>);
            impl Drop for DoneOnDrop {
                fn drop(&mut self) {
                    self.0.mark();
                }
            }
            let _done = DoneOnDrop(reader_done);
            let mut framer = LineFramer::new(max_line_bytes);
            let mut buffer = vec![0; read_chunk_bytes];
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        activity.bump_reader();
                        match framer.push(&buffer[..read]) {
                            Ok(lines_from_chunk) => {
                                for line in lines_from_chunk {
                                    // Bounded backpressure, not a burst fail-closed: a fast stream
                                    // pauses the reader while the parser drains (G2 load finding).
                                    if let Err(error) = lines.push_blocking(line) {
                                        // Closed means this generation is already ending; only a
                                        // line that can never fit is a backlog failure.
                                        if error == QueueError::Full {
                                            sink.stop(EngineStop::BacklogFull);
                                        }
                                        lines.close();
                                        return;
                                    }
                                }
                            }
                            Err(error) => {
                                sink.stop(frame_stop(error));
                                lines.close();
                                return;
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        sink.stop(EngineStop::ProtocolViolation);
                        lines.close();
                        return;
                    }
                }
            }
            if framer.finish().is_err() {
                sink.stop(EngineStop::ProtocolViolation);
            }
            lines.close();
        })
        .expect("failed to start reader thread")
}

fn frame_stop(error: FrameError) -> EngineStop {
    match error {
        FrameError::LineTooLong => EngineStop::LineTooLong,
        FrameError::InvalidUtf8 | FrameError::TruncatedTail => EngineStop::ProtocolViolation,
    }
}

fn spawn_parser(
    lines: Arc<LineQueue>,
    pending: Arc<PendingState>,
    writer: Arc<WriteQueue>,
    sink: Arc<EventSink>,
    activity: Arc<Activity>,
    parser_done: Arc<DoneSignal>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("rf-engine-client-parser".into())
        .spawn(move || {
            struct DoneOnDrop(Arc<DoneSignal>);
            impl Drop for DoneOnDrop {
                fn drop(&mut self) {
                    self.0.mark();
                }
            }
            let _done = DoneOnDrop(parser_done);
            while let Some(line) = lines.pop() {
                activity.bump_parser();
                let incoming = match jsonrpc::parse(&line) {
                    Ok(incoming) => incoming,
                    Err(_) => {
                        sink.stop(EngineStop::ProtocolViolation);
                        lines.close();
                        return;
                    }
                };
                match incoming {
                    Incoming::Response { id: WireId::Int(id), result } => {
                        if let Some(entry) = u64::try_from(id).ok().and_then(|id| pending.remove(id)) {
                            let reply = reply_for(entry.kind, &result);
                            // Contract v1.1 §2: a malformed respond/dismiss result is a violation.
                            if matches!(entry.kind, PendingKind::Connection(ConnReply::CodexDelivery)) && reply.is_err()
                            {
                                sink.stop(EngineStop::ProtocolViolation);
                                lines.close();
                                return;
                            }
                            if !deliver(&sink, &lines, EngineEvent::Reply { op: entry.op, result: reply }) {
                                return;
                            }
                        }
                    }
                    Incoming::Response { id: WireId::Str(_), .. } => {}
                    Incoming::Error { id: Some(WireId::Int(id)), code, message, data_code } => {
                        if let Some(entry) = u64::try_from(id).ok().and_then(|id| pending.remove(id)) {
                            let error = match entry.kind {
                                PendingKind::Connection(_) => connection::error(code, data_code),
                                _ => error_for(code, message, data_code),
                            };
                            if !deliver(&sink, &lines, EngineEvent::Reply { op: entry.op, result: Err(error) }) {
                                return;
                            }
                        }
                    }
                    Incoming::Error { .. } => {}
                    Incoming::Notification { method, params } => {
                        if method == "session/update"
                            && let Some((session_id, text)) = jsonrpc::chunk_from_params(params.as_deref())
                            && !deliver(&sink, &lines, EngineEvent::AgentChunk { session_id, text })
                        {
                            return;
                        }
                        if method == codex::EVENT {
                            // Contract v1.1 §2: anything but a contract event fails closed.
                            let Some(event) = codex::event(params.as_deref()) else {
                                sink.stop(EngineStop::ProtocolViolation);
                                lines.close();
                                return;
                            };
                            if !deliver(&sink, &lines, EngineEvent::Codex(event)) {
                                return;
                            }
                        }
                        if let Some(event) = connection_event(&method, params.as_deref()) {
                            // A malformed connection notification fails closed: the app must not
                            // guess a status or a login result.
                            let Some(event) = event else {
                                sink.stop(EngineStop::ProtocolViolation);
                                lines.close();
                                return;
                            };
                            if !deliver(&sink, &lines, event) {
                                return;
                            }
                        }
                    }
                    Incoming::Request { id, method, params } if method == "session/request_permission" => {
                        let approval = jsonrpc::approval_from_params(
                            id.to_request_id(),
                            params.unwrap_or_else(|| "{}".to_owned()),
                        );
                        if !deliver(&sink, &lines, EngineEvent::PermissionRequested(approval)) {
                            return;
                        }
                    }
                    Incoming::Request { id, .. } => match jsonrpc::method_not_found(&id) {
                        Ok(line) => {
                            if let Err(error) = writer.enqueue(line) {
                                if error == QueueError::Full {
                                    sink.stop(EngineStop::BacklogFull);
                                }
                                lines.close();
                                return;
                            }
                        }
                        Err(_) => {
                            sink.stop(EngineStop::ProtocolViolation);
                            lines.close();
                            return;
                        }
                    },
                }
                if sink.is_stopped() {
                    return;
                }
            }
        })
        .expect("failed to start parser thread")
}

/// How long the supervisor waits for a parser that makes no progress after the child exited:
/// the parser's own send timeout plus a margin, so the parser always records its real reason
/// (`BacklogFull`, `ProtocolViolation`) before the supervisor offers `Exited` (G2N-H2).
const PARSER_STALL_MARGIN: Duration = Duration::from_secs(5);

fn parser_stall(event_send_timeout: Duration) -> Duration {
    event_send_timeout.saturating_add(PARSER_STALL_MARGIN)
}

/// Hand one event to the UI, waiting for room (bounded). `false` ends the parser: a timeout or a
/// gone consumer fail-closes with `BacklogFull`; an already ending generation keeps its reason.
fn deliver(sink: &EventSink, lines: &LineQueue, event: EngineEvent) -> bool {
    match sink.send(event) {
        SendResult::Sent => true,
        SendResult::Backlog => {
            sink.stop(EngineStop::BacklogFull);
            lines.close();
            false
        }
        SendResult::Ended => {
            lines.close();
            false
        }
    }
}

/// `{cwd, expectedIdentity}` exactly (G4-B §5). birthNsec is a JSON integer, the rest strings.
fn open_params(folder: &Folder) -> serde_json::Value {
    let identity = &folder.identity;
    json!({
        "cwd": folder.path,
        "expectedIdentity": {
            "dev": identity.dev,
            "ino": identity.ino,
            "birthSec": identity.birth_sec,
            "birthNsec": identity.birth_nsec,
        },
    })
}

/// The G4-C notifications: `None` when `method` is not one of them, `Some(None)` when it is but
/// its params are not exactly the contract's.
fn connection_event(method: &str, params: Option<&str>) -> Option<Option<EngineEvent>> {
    // r3 §3.1/§5.3-9, C1 r8: an old `_rf/chatgpt/*` or removed `_rf/codex/login/*` notification
    // is never read, ignored or opened; it turns the connection features off.
    if connection::deprecated(method) {
        return Some(Some(EngineEvent::ConnectionIncompatible));
    }
    let params = params.unwrap_or("");
    let provider = match method {
        connection::CONNECTION => return Some(connection::status(params).map(EngineEvent::Connection)),
        connection::CLAUDE_LOGIN_ENDED => Provider::ClaudeCode,
        _ => return None,
    };
    Some(connection::login_ended(provider, params).map(|end| EngineEvent::LoginEnded {
        provider: end.provider,
        attempt: end.attempt,
        ok: end.ok,
        code: end.code,
    }))
}

/// A workspace code is only trusted with its own JSON-RPC code; anything else stays `Remote`.
fn error_for(code: i64, message: String, data_code: Option<String>) -> ReplyError {
    match data_code.as_deref().and_then(|data| WorkspaceError::from_wire(code, data)) {
        Some(error) => ReplyError::Workspace(error),
        None => ReplyError::Remote { code, message },
    }
}

/// Longest branch name the app shows (contract §2: 1..256 UTF-8 bytes).
const BRANCH_MAX_BYTES: usize = 256;

/// The engine already validated the branch; the app only drops what it could not show safely.
fn branch_of(value: &serde_json::Value) -> Option<Option<String>> {
    match value {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(text) => Some(
            (!text.is_empty()
                && text.len() <= BRANCH_MAX_BYTES
                && !text.chars().any(|c| c.is_control() || c.is_whitespace()))
            .then(|| text.clone()),
        ),
        _ => None,
    }
}

/// `{"workspace":{"path","identity","branch"},"simulationOnly":true}` (G4-B §5).
fn workspace_of(result: &serde_json::Value) -> Option<WorkspaceInfo> {
    if !result.get("simulationOnly")?.as_bool()? {
        return None;
    }
    let workspace = result.get("workspace")?;
    let identity = workspace.get("identity")?;
    let text = |key: &str| identity.get(key)?.as_str().map(str::to_owned);
    let folder = Folder {
        path: workspace.get("path")?.as_str()?.to_owned(),
        identity: FolderIdentity {
            dev: text("dev")?,
            ino: text("ino")?,
            birth_sec: text("birthSec")?,
            birth_nsec: u32::try_from(identity.get("birthNsec")?.as_u64()?).ok()?,
        },
    };
    if !folder.is_valid() {
        return None;
    }
    let branch = branch_of(workspace.get("branch").unwrap_or(&serde_json::Value::Null))?;
    Some(WorkspaceInfo { folder, branch })
}

fn reply_for(kind: PendingKind, raw: &str) -> Result<ReplyBody, ReplyError> {
    if let PendingKind::Connection(reply) = kind {
        return connection::reply(reply, raw);
    }
    let Ok(result) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Err(ReplyError::Remote { code: -32603, message: "invalid result".into() });
    };
    match kind {
        PendingKind::Initialize => {
            if result.is_object() {
                Ok(ReplyBody::Initialized)
            } else {
                Err(ReplyError::Remote { code: -32603, message: "invalid initialize result".into() })
            }
        }
        PendingKind::NewSession => result
            .get("sessionId")
            .and_then(serde_json::Value::as_str)
            .map(|session_id| ReplyBody::SessionCreated { session_id: session_id.to_owned() })
            .ok_or_else(|| ReplyError::Remote { code: -32603, message: "invalid session/new result".into() }),
        PendingKind::Prompt => result
            .get("stopReason")
            .and_then(serde_json::Value::as_str)
            .map(|reason| ReplyBody::PromptFinished { stop_reason: jsonrpc::stop_reason(reason) })
            .ok_or_else(|| ReplyError::Remote { code: -32603, message: "invalid prompt result".into() }),
        PendingKind::CloseSession => {
            if result.is_object() {
                Ok(ReplyBody::SessionClosed)
            } else {
                Err(ReplyError::Remote { code: -32603, message: "invalid session close result".into() })
            }
        }
        PendingKind::ListSessions => sessions_of(&result)
            .map(ReplyBody::Sessions)
            .ok_or_else(|| ReplyError::Remote { code: -32603, message: "invalid session list result".into() }),
        PendingKind::OpenWorkspace | PendingKind::RefreshWorkspace => workspace_of(&result)
            .map(ReplyBody::WorkspaceOpened)
            .ok_or_else(|| ReplyError::Remote { code: -32603, message: "invalid workspace result".into() }),
        PendingKind::Connection(_) => Err(ReplyError::Remote { code: -32603, message: "invalid result".into() }),
    }
}

/// `{"sessions":[{"sessionId","createdAt","state"}]}` (FORGE2 G4 wire). An unknown state reads as
/// idle; a malformed entry fails the whole list.
fn sessions_of(result: &serde_json::Value) -> Option<Vec<SessionInfo>> {
    result
        .get("sessions")?
        .as_array()?
        .iter()
        .map(|entry| {
            let activity = match entry.get("state").and_then(serde_json::Value::as_str) {
                Some("running") => SessionActivity::Running,
                Some("awaiting_permission") => SessionActivity::AwaitingPermission,
                _ => SessionActivity::Idle,
            };
            Some(SessionInfo {
                session_id: entry.get("sessionId")?.as_str()?.to_owned(),
                created_ms: entry.get("createdAt")?.as_u64()?,
                activity,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g4a_close_and_list_replies() {
        assert_eq!(reply_for(PendingKind::CloseSession, &json!({}).to_string()), Ok(ReplyBody::SessionClosed));
        assert!(reply_for(PendingKind::CloseSession, &json!(null).to_string()).is_err());
        let list = json!({"sessions": [
            {"sessionId": "s_1", "createdAt": 1765400000000u64, "state": "idle"},
            {"sessionId": "s_2", "createdAt": 1765400000001u64, "state": "running"},
            {"sessionId": "s_3", "createdAt": 1765400000002u64, "state": "awaiting_permission"},
        ]});
        assert_eq!(
            reply_for(PendingKind::ListSessions, &list.to_string()),
            Ok(ReplyBody::Sessions(vec![
                SessionInfo { session_id: "s_1".into(), created_ms: 1765400000000, activity: SessionActivity::Idle },
                SessionInfo { session_id: "s_2".into(), created_ms: 1765400000001, activity: SessionActivity::Running },
                SessionInfo {
                    session_id: "s_3".into(),
                    created_ms: 1765400000002,
                    activity: SessionActivity::AwaitingPermission
                },
            ]))
        );
        assert_eq!(
            reply_for(PendingKind::ListSessions, &json!({"sessions": []}).to_string()),
            Ok(ReplyBody::Sessions(vec![]))
        );
        assert!(reply_for(PendingKind::ListSessions, &json!({"sessions": [{"sessionId": 1}]}).to_string()).is_err());
        assert!(reply_for(PendingKind::ListSessions, &json!({}).to_string()).is_err());
    }

    fn a() -> Folder {
        Folder {
            path: "/Users/example/Projects/App 한글".into(),
            identity: FolderIdentity {
                dev: "1".into(),
                ino: "42".into(),
                birth_sec: "1700000000".into(),
                birth_nsec: 0,
            },
        }
    }

    #[test]
    fn g4b_open_params_are_exactly_cwd_and_expected_identity() {
        assert_eq!(
            open_params(&a()),
            json!({"cwd": "/Users/example/Projects/App 한글",
                "expectedIdentity": {"dev": "1", "ino": "42", "birthSec": "1700000000", "birthNsec": 0}})
        );
    }

    #[test]
    fn g4b_workspace_result_is_parsed_strictly() {
        let ok = json!({"workspace": {"path": "/Users/example/Projects/App 한글",
            "identity": {"dev": "1", "ino": "42", "birthSec": "1700000000", "birthNsec": 0}, "branch": "main"},
            "simulationOnly": true});
        let info = WorkspaceInfo { folder: a(), branch: Some("main".into()) };
        assert_eq!(
            reply_for(PendingKind::OpenWorkspace, &ok.clone().to_string()),
            Ok(ReplyBody::WorkspaceOpened(info.clone()))
        );
        assert_eq!(
            reply_for(PendingKind::RefreshWorkspace, &ok.clone().to_string()),
            Ok(ReplyBody::WorkspaceOpened(info))
        );
        let mut null_branch = ok.clone();
        null_branch["workspace"]["branch"] = json!(null);
        assert_eq!(
            reply_for(PendingKind::OpenWorkspace, &null_branch.to_string()),
            Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: a(), branch: None }))
        );
        let mut odd_branch = ok.clone();
        odd_branch["workspace"]["branch"] = json!("a b\n");
        assert_eq!(
            reply_for(PendingKind::OpenWorkspace, &odd_branch.to_string()),
            Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: a(), branch: None })),
            "an unshowable branch hides the chip, the folder stays usable"
        );
        let broken: [fn(&mut serde_json::Value); 8] = [
            |v| v["simulationOnly"] = json!(false),
            |v| v.as_object_mut().unwrap().remove("simulationOnly").map(drop).unwrap(),
            |v| v["workspace"]["path"] = json!("relative/path"),
            |v| v["workspace"]["identity"]["dev"] = json!(1),
            |v| v["workspace"]["identity"]["ino"] = json!("042"),
            |v| v["workspace"]["identity"]["birthNsec"] = json!(1_000_000_000u64),
            |v| v["workspace"]["identity"]["birthNsec"] = json!("0"),
            |v| v["workspace"]["branch"] = json!(7),
        ];
        for (index, breaker) in broken.iter().enumerate() {
            let mut value = ok.clone();
            breaker(&mut value);
            assert!(reply_for(PendingKind::OpenWorkspace, &value.to_string()).is_err(), "case {index} accepted");
        }
    }

    #[test]
    fn g4b_workspace_errors_need_the_matching_rpc_code() {
        assert_eq!(
            error_for(-32602, "Invalid params".into(), Some("path_symlink".into())),
            ReplyError::Workspace(WorkspaceError::PathSymlink)
        );
        assert_eq!(
            error_for(-32603, "Internal error".into(), Some("workspace_unavailable".into())),
            ReplyError::Workspace(WorkspaceError::Unavailable)
        );
        assert_eq!(
            error_for(-32603, "x".into(), Some("path_symlink".into())),
            ReplyError::Remote { code: -32603, message: "x".into() }
        );
        assert_eq!(error_for(-32602, "x".into(), None), ReplyError::Remote { code: -32602, message: "x".into() });
    }

    fn queues(bytes: usize, jobs: usize) -> (Arc<WriteQueue>, Arc<EventSink>) {
        let writer = Arc::new(WriteQueue::new(bytes, jobs));
        let sink = EventSink::new(
            Generation(1),
            EventQueue::new(2, 32 << 20),
            Duration::from_millis(50),
            Arc::new(StopState::default()),
            writer.clone(),
            Arc::new(LineQueue::new(2, 64)),
            GroupCleanup::new(0),
        );
        (writer, sink)
    }

    #[test]
    fn finishing_writer_keeps_the_real_stop_reason() {
        let (writer, sink) = queues(8, 2);
        writer.finish();
        let error = enqueue_or_stop(&writer, &sink, b"x".to_vec()).expect_err("finishing writer refuses");
        assert!(matches!(error, ClientError::WriterClosed), "{error:?}");
        assert!(!sink.is_stopped(), "a normal finish must not become BacklogFull");
    }

    #[test]
    fn full_writer_is_a_controlled_backlog_close() {
        let (writer, sink) = queues(1, 1);
        writer.enqueue(b"a".to_vec()).unwrap();
        let error = enqueue_or_stop(&writer, &sink, b"b".to_vec()).expect_err("full writer refuses");
        assert!(matches!(error, ClientError::WriterFull), "{error:?}");
        assert!(sink.is_stopped());
    }
}
