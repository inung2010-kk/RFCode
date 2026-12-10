use std::collections::HashSet;

use crate::approval::{ApprovalRequest, Decision, PermissionOutcome, choose_outcome};
use crate::connection::ConnectionStatus;
use crate::ids::{Generation, OpId, RequestId};
use crate::input::{EngineEvent, EngineStop, Input, ReplyBody, ReplyError, StopReason};

/// What the client must do. Every command names the engine generation it is for; the client
/// drops a command whose generation is not its live connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start the engine child for this generation (the client owns path, env and limits).
    SpawnEngine {
        generation: Generation,
    },
    Initialize {
        generation: Generation,
        op: OpId,
    },
    NewSession {
        generation: Generation,
        op: OpId,
    },
    /// `session/prompt` with the user's text exactly as typed.
    Prompt {
        generation: Generation,
        op: OpId,
        session_id: String,
        text: String,
    },
    /// `session/cancel` notification.
    CancelTurn {
        generation: Generation,
        session_id: String,
    },
    /// The single answer to the engine's `session/request_permission` with this id.
    RespondPermission {
        generation: Generation,
        request_id: RequestId,
        outcome: PermissionOutcome,
    },
    /// Close stdin, wait, then kill (client policy).
    ShutdownEngine {
        generation: Generation,
    },
}

/// Where the app is with its engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnginePhase {
    /// No engine was started yet.
    Idle,
    /// `initialize` sent.
    Starting { op: OpId },
    /// `session/new` sent.
    OpeningSession { op: OpId },
    /// A session exists and no turn runs.
    Ready,
    /// A prompt is running. The only phase that can hold an approval.
    Streaming(Turn),
    /// The engine run failed; only `RestartEngine` or `WindowClosing` move on.
    Failed(Failure),
    /// Window closing: shutdown asked, waiting for the engine to stop.
    Closing,
    /// Final.
    Closed,
}

/// One running prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub op: OpId,
    /// Counts turns in this window, from 1.
    pub number: u64,
    /// Stop was asked; chunks and approvals are refused until the prompt reply comes.
    pub cancelling: bool,
    /// The approval shown to the user, if any. At most one.
    pub pending: Option<ApprovalRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Handshake {
        step: HandshakeStep,
        error: ReplyError,
    },
    /// A reply of the wrong kind for the request (client or engine bug).
    UnexpectedReply,
    /// The engine reused a request id that is pending or already answered.
    DuplicateRequestId,
    Stopped(EngineStop),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandshakeStep {
    Initialize,
    NewSession,
}

/// Transcript entries. Notices are kinds, not text: the view words them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    User { turn: u64, text: String },
    Agent { turn: u64, text: String },
    Notice(Notice),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    TurnCancelled,
    /// The turn ended for a reason other than end of turn or cancel.
    TurnStopped(StopReason),
    TurnFailed(ReplyError),
    EngineFailed(Failure),
}

/// The whole app state. Change it only through [`AppState::reduce`].
#[derive(Debug)]
pub struct AppState {
    generation: Generation,
    /// The current generation's connection can still take writes.
    live: bool,
    next_op: u64,
    turns: u64,
    phase: EnginePhase,
    session_id: Option<String>,
    draft: String,
    messages: Vec<Message>,
    /// Engine request ids answered in this generation.
    answered: HashSet<RequestId>,
    connection: Option<ConnectionStatus>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            generation: Generation(0),
            live: false,
            next_op: 1,
            turns: 0,
            phase: EnginePhase::Idle,
            session_id: None,
            draft: String::new(),
            messages: Vec::new(),
            answered: HashSet::new(),
            connection: None,
        }
    }

    pub fn phase(&self) -> &EnginePhase {
        &self.phase
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn connection(&self) -> Option<&ConnectionStatus> {
        self.connection.as_ref()
    }

    /// The approval to show, exactly as the engine sent it.
    pub fn pending_approval(&self) -> Option<&ApprovalRequest> {
        match &self.phase {
            EnginePhase::Streaming(turn) => turn.pending.as_ref(),
            _ => None,
        }
    }

    pub fn is_answered(&self, id: &RequestId) -> bool {
        self.answered.contains(id)
    }

    /// RFEngineKit `canSend`: a session is ready, no turn runs, and the draft is not blank.
    pub fn can_send(&self) -> bool {
        matches!(self.phase, EnginePhase::Ready) && self.session_id.is_some() && !self.draft.trim().is_empty()
    }

    /// Apply one input and return the commands to run, in order.
    pub fn reduce(&mut self, input: Input) -> Vec<Command> {
        let mut out = Vec::new();
        match input {
            Input::StartEngine => {
                if matches!(self.phase, EnginePhase::Idle) && self.generation == Generation(0) {
                    self.start_generation(&mut out);
                }
            }
            Input::RestartEngine => {
                if matches!(self.phase, EnginePhase::Failed(_)) {
                    if self.live {
                        out.push(Command::ShutdownEngine { generation: self.generation });
                    }
                    self.start_generation(&mut out);
                }
            }
            Input::SetDraft(text) => {
                if !matches!(self.phase, EnginePhase::Closing | EnginePhase::Closed) {
                    self.draft = text;
                }
            }
            Input::Submit => self.submit(&mut out),
            Input::StopTurn => self.stop_turn(&mut out),
            Input::ResolveApproval { request_id, decision } => self.resolve(&request_id, decision, &mut out),
            Input::WindowClosing => self.window_closing(&mut out),
            Input::Engine { generation, event } => {
                if generation == self.generation && generation != Generation(0) {
                    self.engine(event, &mut out);
                }
            }
        }
        out
    }

    fn alloc_op(&mut self) -> OpId {
        let op = OpId(self.next_op);
        self.next_op += 1;
        op
    }

    fn start_generation(&mut self, out: &mut Vec<Command>) {
        self.generation = Generation(self.generation.0 + 1);
        self.live = true;
        self.session_id = None;
        self.answered.clear();
        self.connection = None;
        let op = self.alloc_op();
        out.push(Command::SpawnEngine { generation: self.generation });
        out.push(Command::Initialize { generation: self.generation, op });
        self.phase = EnginePhase::Starting { op };
    }

    fn submit(&mut self, out: &mut Vec<Command>) {
        if !self.can_send() || !self.live {
            return;
        }
        let Some(session_id) = self.session_id.clone() else { return };
        let text = std::mem::take(&mut self.draft);
        let op = self.alloc_op();
        self.turns += 1;
        self.messages.push(Message::User { turn: self.turns, text: text.clone() });
        out.push(Command::Prompt { generation: self.generation, op, session_id, text });
        self.phase = EnginePhase::Streaming(Turn { op, number: self.turns, cancelling: false, pending: None });
    }

    fn stop_turn(&mut self, out: &mut Vec<Command>) {
        let active = matches!(&self.phase, EnginePhase::Streaming(turn) if !turn.cancelling);
        if !active {
            return;
        }
        self.refuse_pending(out);
        if let (true, Some(session_id)) = (self.live, self.session_id.clone()) {
            out.push(Command::CancelTurn { generation: self.generation, session_id });
        }
        if let EnginePhase::Streaming(turn) = &mut self.phase {
            turn.cancelling = true;
        }
    }

    fn resolve(&mut self, request_id: &RequestId, decision: Decision, out: &mut Vec<Command>) {
        let EnginePhase::Streaming(turn) = &self.phase else { return };
        let Some(pending) = turn.pending.as_ref() else { return };
        if turn.cancelling || &pending.request_id != request_id || !self.live {
            return;
        }
        // No allow_once option: an allow cannot be expressed, so nothing is sent and the
        // approval stays until it is denied or the turn ends.
        let Some(outcome) = choose_outcome(&pending.options, decision) else { return };
        if let Some(pending) = self.take_pending() {
            self.answer(pending.request_id, outcome, out);
        }
    }

    fn window_closing(&mut self, out: &mut Vec<Command>) {
        if matches!(self.phase, EnginePhase::Closing | EnginePhase::Closed) {
            return;
        }
        self.refuse_pending(out);
        let cancel = matches!(&self.phase, EnginePhase::Streaming(turn) if !turn.cancelling);
        if self.live {
            if let (true, Some(session_id)) = (cancel, self.session_id.clone()) {
                out.push(Command::CancelTurn { generation: self.generation, session_id });
            }
            out.push(Command::ShutdownEngine { generation: self.generation });
            self.phase = EnginePhase::Closing;
        } else {
            self.phase = EnginePhase::Closed;
        }
    }

    fn engine(&mut self, event: EngineEvent, out: &mut Vec<Command>) {
        match event {
            EngineEvent::Reply { op, result } => self.reply(op, result, out),
            EngineEvent::AgentChunk { session_id, text } => self.chunk(&session_id, text),
            EngineEvent::PermissionRequested(request) => self.permission(request, out),
            EngineEvent::Connection(status) => {
                if self.connection.as_ref().is_none_or(|seen| status.seq > seen.seq) {
                    self.connection = Some(status);
                }
            }
            EngineEvent::Stopped(stop) => {
                // Contract with `rf-engine-client` (G1-H3): the client closes stdin and finishes
                // the child process group before delivering `Stopped`, so this generation cannot
                // take writes and no `Command::ShutdownEngine` is needed on this path.
                self.live = false;
                match self.phase {
                    EnginePhase::Closing | EnginePhase::Closed => self.phase = EnginePhase::Closed,
                    _ => self.fail(Failure::Stopped(stop), out),
                }
            }
        }
    }

    fn reply(&mut self, op: OpId, result: Result<ReplyBody, ReplyError>, out: &mut Vec<Command>) {
        match &self.phase {
            EnginePhase::Starting { op: expected } if *expected == op => match result {
                Ok(ReplyBody::Initialized) => {
                    let op = self.alloc_op();
                    out.push(Command::NewSession { generation: self.generation, op });
                    self.phase = EnginePhase::OpeningSession { op };
                }
                Ok(_) => self.fail(Failure::UnexpectedReply, out),
                Err(error) => self.fail(Failure::Handshake { step: HandshakeStep::Initialize, error }, out),
            },
            EnginePhase::OpeningSession { op: expected } if *expected == op => match result {
                Ok(ReplyBody::SessionCreated { session_id }) => {
                    self.session_id = Some(session_id);
                    self.phase = EnginePhase::Ready;
                }
                Ok(_) => self.fail(Failure::UnexpectedReply, out),
                Err(error) => self.fail(Failure::Handshake { step: HandshakeStep::NewSession, error }, out),
            },
            EnginePhase::Streaming(turn) if turn.op == op => match result {
                Ok(ReplyBody::PromptFinished { stop_reason }) => {
                    let notice = match stop_reason {
                        StopReason::EndTurn => None,
                        StopReason::Cancelled => Some(Notice::TurnCancelled),
                        other => Some(Notice::TurnStopped(other)),
                    };
                    self.end_turn(notice, out);
                }
                Ok(_) => self.fail(Failure::UnexpectedReply, out),
                Err(error) => self.end_turn(Some(Notice::TurnFailed(error)), out),
            },
            // A reply for nothing this state waits on (late, or another phase): ignored.
            _ => {}
        }
    }

    /// The prompt ended (finished or error response): an approval still waiting is refused and
    /// dropped, so it can never be allowed after its turn (GUARD3 F2).
    fn end_turn(&mut self, notice: Option<Notice>, out: &mut Vec<Command>) {
        self.refuse_pending(out);
        self.phase = EnginePhase::Ready;
        if let Some(notice) = notice {
            self.messages.push(Message::Notice(notice));
        }
    }

    fn chunk(&mut self, session_id: &str, text: String) {
        let EnginePhase::Streaming(turn) = &self.phase else { return };
        if turn.cancelling || self.session_id.as_deref() != Some(session_id) {
            return;
        }
        let number = turn.number;
        match self.messages.last_mut() {
            Some(Message::Agent { turn, text: so_far }) if *turn == number => so_far.push_str(&text),
            _ => self.messages.push(Message::Agent { turn: number, text }),
        }
    }

    fn permission(&mut self, request: ApprovalRequest, out: &mut Vec<Command>) {
        let pending_id = self.pending_approval().map(|p| p.request_id.clone());
        let duplicate = self.answered.contains(&request.request_id) || pending_id.as_ref() == Some(&request.request_id);
        if duplicate {
            // A reused id is never shown and never answered a second time. The connection broke
            // the protocol, so the run fails closed (RFEngineKit: protocol errors close).
            self.fail(Failure::DuplicateRequestId, out);
            return;
        }
        let accept = self.live
            && match &self.phase {
                EnginePhase::Streaming(turn) => {
                    !turn.cancelling
                        && turn.pending.is_none()
                        && self.session_id.as_deref() == Some(request.session_id.as_str())
                }
                _ => false,
            };
        if accept {
            if let EnginePhase::Streaming(turn) = &mut self.phase {
                turn.pending = Some(request);
            }
        } else {
            self.refuse(request, out);
        }
    }

    /// Fail the run once: refuse a waiting approval while writes still work, shut down, record.
    /// A later failure keeps the first cause; closing is never turned back into a failure.
    fn fail(&mut self, failure: Failure, out: &mut Vec<Command>) {
        if matches!(self.phase, EnginePhase::Failed(_) | EnginePhase::Closing | EnginePhase::Closed) {
            return;
        }
        self.refuse_pending(out);
        if self.live {
            out.push(Command::ShutdownEngine { generation: self.generation });
        }
        self.messages.push(Message::Notice(Notice::EngineFailed(failure.clone())));
        self.phase = EnginePhase::Failed(failure);
    }

    fn take_pending(&mut self) -> Option<ApprovalRequest> {
        match &mut self.phase {
            EnginePhase::Streaming(turn) => turn.pending.take(),
            _ => None,
        }
    }

    fn refuse_pending(&mut self, out: &mut Vec<Command>) {
        if let Some(pending) = self.take_pending() {
            self.refuse(pending, out);
        }
    }

    /// Refuse with the engine's `reject_once` option, else `cancelled`. Without a live connection
    /// there is nobody to answer: the request is dropped.
    fn refuse(&mut self, request: ApprovalRequest, out: &mut Vec<Command>) {
        let outcome = choose_outcome(&request.options, Decision::Deny).unwrap_or(PermissionOutcome::Cancelled);
        self.answer(request.request_id, outcome, out);
    }

    fn answer(&mut self, request_id: RequestId, outcome: PermissionOutcome, out: &mut Vec<Command>) {
        if !self.live || !self.answered.insert(request_id.clone()) {
            return;
        }
        out.push(Command::RespondPermission { generation: self.generation, request_id, outcome });
    }
}
