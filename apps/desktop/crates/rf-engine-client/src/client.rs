use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rf_code_state::{
    Command, EngineEvent, EngineStop, Generation, OpId, ReplyBody, ReplyError, SessionActivity, SessionInfo,
};
use serde_json::json;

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
                self.request(
                    "session/new",
                    json!({"cwd": self.cwd.to_string_lossy()}),
                    op,
                    PendingKind::NewSession,
                    Some(deadline),
                )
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
            Command::SaveConversation(_)
            | Command::LoadConversation(_)
            | Command::DeleteStored(_)
            | Command::DeleteAllStored => Err(ClientError::WrongGeneration),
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
                            let reply = reply_for(entry.kind, result);
                            if !deliver(&sink, &lines, EngineEvent::Reply { op: entry.op, result: reply }) {
                                return;
                            }
                        }
                    }
                    Incoming::Response { id: WireId::Str(_), .. } => {}
                    Incoming::Error { id: Some(WireId::Int(id)), code, message } => {
                        if let Some(entry) = u64::try_from(id).ok().and_then(|id| pending.remove(id))
                            && !deliver(
                                &sink,
                                &lines,
                                EngineEvent::Reply { op: entry.op, result: Err(ReplyError::Remote { code, message }) },
                            )
                        {
                            return;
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
                        if method == "_rf/connection"
                            && let Some(status) = jsonrpc::status_from_params(params.as_deref())
                            && !deliver(&sink, &lines, EngineEvent::Connection(status))
                        {
                            return;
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

fn reply_for(kind: PendingKind, result: serde_json::Value) -> Result<ReplyBody, ReplyError> {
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
        assert_eq!(reply_for(PendingKind::CloseSession, json!({})), Ok(ReplyBody::SessionClosed));
        assert!(reply_for(PendingKind::CloseSession, json!(null)).is_err());
        let list = json!({"sessions": [
            {"sessionId": "s_1", "createdAt": 1765400000000u64, "state": "idle"},
            {"sessionId": "s_2", "createdAt": 1765400000001u64, "state": "running"},
            {"sessionId": "s_3", "createdAt": 1765400000002u64, "state": "awaiting_permission"},
        ]});
        assert_eq!(
            reply_for(PendingKind::ListSessions, list),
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
        assert_eq!(reply_for(PendingKind::ListSessions, json!({"sessions": []})), Ok(ReplyBody::Sessions(vec![])));
        assert!(reply_for(PendingKind::ListSessions, json!({"sessions": [{"sessionId": 1}]})).is_err());
        assert!(reply_for(PendingKind::ListSessions, json!({})).is_err());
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
