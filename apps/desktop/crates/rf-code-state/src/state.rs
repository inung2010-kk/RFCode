use std::collections::HashSet;

use crate::approval::{ApprovalRequest, Decision, PermissionOutcome, choose_outcome};
use crate::connection::ConnectionStatus;
use crate::conversation::{Conversation, Session, StoredMeta, title_of};
use crate::ids::{ConvId, Generation, OpId, RequestId};
use crate::input::{EngineEvent, EngineStop, Input, ReplyBody, ReplyError, StopReason, error_code};

/// Sessions the app keeps open at once; the engine refuses more (`session_limit`). Past this the
/// least recently used idle session is closed (its conversation stays, marked as not carried).
pub const SESSION_CAP: usize = 32;

/// What to do. Engine commands name the generation they are for; the client drops a command whose
/// generation is not its live connection. The last four are for the app (files), never the engine.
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
    /// `_rf/session/close`. The engine answers a running prompt `cancelled` and drops its waiting
    /// approval itself.
    CloseSession {
        generation: Generation,
        op: OpId,
        session_id: String,
    },
    /// `_rf/session/list` (diagnostics; the state does not need it).
    ListSessions {
        generation: Generation,
        op: OpId,
    },
    /// Close stdin, wait, then kill (client policy).
    ShutdownEngine {
        generation: Generation,
    },
    /// App: write this conversation's file (turn end, quit).
    SaveConversation(ConvId),
    /// App: read this conversation's messages and answer with [`Input::Loaded`].
    LoadConversation(ConvId),
    /// App: delete this conversation's file.
    DeleteStored(ConvId),
    /// App: delete every conversation file.
    DeleteAllStored,
}

impl Command {
    /// The engine generation an engine command is for; `None` for app commands.
    pub fn generation(&self) -> Option<Generation> {
        match self {
            Command::SpawnEngine { generation }
            | Command::Initialize { generation, .. }
            | Command::NewSession { generation, .. }
            | Command::Prompt { generation, .. }
            | Command::CancelTurn { generation, .. }
            | Command::RespondPermission { generation, .. }
            | Command::CloseSession { generation, .. }
            | Command::ListSessions { generation, .. }
            | Command::ShutdownEngine { generation } => Some(*generation),
            Command::SaveConversation(_)
            | Command::LoadConversation(_)
            | Command::DeleteStored(_)
            | Command::DeleteAllStored => None,
        }
    }
}

/// Where the app is with its engine (one process for all conversations).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnginePhase {
    /// No engine was started yet.
    Idle,
    /// `initialize` sent.
    Starting { op: OpId },
    /// Initialized: conversations open sessions and run turns.
    Ready,
    /// The engine run failed; only `RestartEngine` or `WindowClosing` move on.
    Failed(Failure),
    /// Window closing: shutdown asked, waiting for the engine to stop.
    Closing,
    /// Final.
    Closed,
}

/// One running prompt in a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub op: OpId,
    /// Counts turns in this window across conversations, from 1.
    pub number: u64,
    /// Stop was asked; chunks and approvals are refused until the prompt reply comes.
    pub cancelling: bool,
    /// The approval shown to the user, if any. At most one per turn.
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

/// Transcript entries. Notices are kinds, not text: the view words them. Messages restored from a
/// file have turn 0 (no turn of this window).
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
    /// A failed request in a saved conversation (its error text is not saved).
    RequestFailed,
    /// The next prompt starts a new session: the earlier messages are not sent to the AI again.
    ContextNotCarried,
    /// No session could be opened: the engine holds its maximum.
    SessionLimit,
    /// `session/new` failed for this conversation (other sessions work).
    SessionFailed(ReplyError),
    /// The conversation's file could not be read.
    Unreadable,
}

/// The whole app state. Change it only through [`AppState::reduce`].
#[derive(Debug)]
pub struct AppState {
    generation: Generation,
    /// The current generation's connection can still take writes.
    live: bool,
    next_op: u64,
    turns: u64,
    /// Ordering tick for "least recently used".
    tick: u64,
    /// Smallest id a new conversation may take.
    next_id: u64,
    phase: EnginePhase,
    /// Newest first (by `updated_ms`).
    conversations: Vec<Conversation>,
    active: ConvId,
    /// `session/new` sent for a conversation that was deleted before the reply: close the
    /// session when it arrives.
    orphans: HashSet<OpId>,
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
    /// One blank conversation created at time 0 (tests).
    pub fn new() -> Self {
        Self::at(0)
    }

    /// One blank conversation created now.
    pub fn at(now_ms: u64) -> Self {
        let first = Conversation::new(ConvId(now_ms), now_ms);
        Self {
            generation: Generation(0),
            live: false,
            next_op: 1,
            turns: 0,
            tick: 0,
            next_id: now_ms + 1,
            phase: EnginePhase::Idle,
            active: first.id,
            conversations: vec![first],
            orphans: HashSet::new(),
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

    /// Newest first.
    pub fn conversations(&self) -> &[Conversation] {
        &self.conversations
    }

    pub fn conversation(&self, id: ConvId) -> Option<&Conversation> {
        self.conversations.iter().find(|c| c.id == id)
    }

    pub fn active_id(&self) -> ConvId {
        self.active
    }

    pub fn active(&self) -> &Conversation {
        // There is always an active conversation: deleting it activates another or a new one.
        self.conversation(self.active).unwrap_or(&self.conversations[0])
    }

    /// The active conversation's session id.
    pub fn session_id(&self) -> Option<&str> {
        self.active().session_id()
    }

    pub fn draft(&self) -> &str {
        self.active().draft()
    }

    pub fn messages(&self) -> &[Message] {
        self.active().messages()
    }

    /// The active conversation's running turn.
    pub fn turn(&self) -> Option<&Turn> {
        self.active().turn()
    }

    pub fn connection(&self) -> Option<&ConnectionStatus> {
        self.connection.as_ref()
    }

    /// The active conversation's approval, exactly as the engine sent it.
    pub fn pending_approval(&self) -> Option<&ApprovalRequest> {
        self.turn().and_then(|t| t.pending.as_ref())
    }

    pub fn is_answered(&self, id: &RequestId) -> bool {
        self.answered.contains(id)
    }

    /// Sessions open or opening in this engine run.
    pub fn open_sessions(&self) -> usize {
        self.conversations.iter().filter(|c| !matches!(c.session, Session::None)).count()
    }

    /// RFEngineKit `canSend`, for the active conversation: the engine is ready, its session is
    /// open, no turn runs in it, and the draft is not blank.
    pub fn can_send(&self) -> bool {
        let c = self.active();
        matches!(self.phase, EnginePhase::Ready)
            && c.session_id().is_some()
            && c.turn.is_none()
            && c.loaded
            && !c.unreadable
            && !c.draft.trim().is_empty()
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
                if !self.closing() {
                    let active = self.active;
                    if let Some(c) = self.conv_mut(active) {
                        c.draft = text;
                    }
                }
            }
            Input::Submit { now_ms } => self.submit(now_ms, &mut out),
            Input::NewConversation { now_ms } => self.new_conversation(now_ms, &mut out),
            Input::SelectConversation(id) => self.select(id, &mut out),
            Input::Restored(metas) => self.restored(metas),
            Input::Loaded { id, messages } => self.loaded(id, messages, &mut out),
            Input::DeleteConversation { id, now_ms } => self.delete(id, now_ms, &mut out),
            Input::DeleteAllConversations { now_ms } => self.delete_all(now_ms, &mut out),
            Input::StopTurn => {
                let active = self.active;
                self.stop_turn(active, &mut out);
            }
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

    fn closing(&self) -> bool {
        matches!(self.phase, EnginePhase::Closing | EnginePhase::Closed)
    }

    fn alloc_op(&mut self) -> OpId {
        let op = OpId(self.next_op);
        self.next_op += 1;
        op
    }

    fn conv_mut(&mut self, id: ConvId) -> Option<&mut Conversation> {
        self.conversations.iter_mut().find(|c| c.id == id)
    }

    fn index_of(&self, id: ConvId) -> Option<usize> {
        self.conversations.iter().position(|c| c.id == id)
    }

    fn start_generation(&mut self, out: &mut Vec<Command>) {
        self.generation = Generation(self.generation.0 + 1);
        self.live = true;
        self.answered.clear();
        self.orphans.clear();
        self.connection = None;
        for c in &mut self.conversations {
            drop_session(c);
        }
        let op = self.alloc_op();
        out.push(Command::SpawnEngine { generation: self.generation });
        out.push(Command::Initialize { generation: self.generation, op });
        self.phase = EnginePhase::Starting { op };
    }

    // ── conversations ───────────────────────────────────────────────────────────────────────

    /// Make `id` active and, once its messages are in, give it a session.
    fn activate(&mut self, id: ConvId, out: &mut Vec<Command>) {
        self.active = id;
        self.tick += 1;
        let tick = self.tick;
        let Some(c) = self.conv_mut(id) else { return };
        c.used = tick;
        if c.loaded {
            self.ensure_session(id, out);
        } else {
            out.push(Command::LoadConversation(id));
        }
    }

    fn new_conversation(&mut self, now_ms: u64, out: &mut Vec<Command>) {
        if self.closing() {
            return;
        }
        if let Some(blank) = self.conversations.iter().find(|c| c.is_blank() && c.turn.is_none()).map(|c| c.id) {
            // One blank conversation is enough: ⌘N goes to it.
            self.activate(blank, out);
            return;
        }
        let id = ConvId(now_ms.max(self.next_id));
        self.next_id = id.0 + 1;
        self.conversations.insert(0, Conversation::new(id, now_ms));
        self.activate(id, out);
    }

    fn select(&mut self, id: ConvId, out: &mut Vec<Command>) {
        if self.closing() || self.index_of(id).is_none() || id == self.active {
            return;
        }
        self.activate(id, out);
    }

    fn restored(&mut self, metas: Vec<StoredMeta>) {
        for meta in &metas {
            self.next_id = self.next_id.max(meta.id.0 + 1);
        }
        for meta in metas {
            match self.index_of(meta.id) {
                None => self.conversations.push(Conversation::restored(meta)),
                // A blank conversation of this run took the id of a saved one (the clock went back
                // since that was made): the saved one wins and the blank one moves to a new id, so
                // the file is listed and never written over.
                Some(ix) if self.conversations[ix].is_blank() && self.conversations[ix].turn.is_none() => {
                    let id = ConvId(self.next_id);
                    self.next_id += 1;
                    if self.active == meta.id {
                        self.active = id;
                    }
                    self.conversations[ix].id = id;
                    self.conversations.push(Conversation::restored(meta));
                }
                // Already here with content: a conversation of this run that was saved before the
                // list came.
                Some(_) => {}
            }
        }
        self.sort();
    }

    fn loaded(&mut self, id: ConvId, messages: Option<Vec<Message>>, out: &mut Vec<Command>) {
        let Some(c) = self.conv_mut(id) else { return };
        if c.loaded {
            return;
        }
        c.loaded = true;
        match messages {
            Some(messages) => {
                c.carried = !messages.is_empty();
                c.messages = messages;
            }
            None => {
                c.unreadable = true;
                c.messages = vec![Message::Notice(Notice::Unreadable)];
            }
        }
        if id == self.active {
            self.ensure_session(id, out);
        }
    }

    fn delete(&mut self, id: ConvId, now_ms: u64, out: &mut Vec<Command>) {
        if self.closing() {
            return;
        }
        let Some(ix) = self.index_of(id) else { return };
        let mut gone = self.conversations.remove(ix);
        self.teardown(&mut gone, out);
        out.push(Command::DeleteStored(id));
        if id == self.active {
            // The next one down the list, else the one above, else a new blank one.
            let next = self.conversations.get(ix).or_else(|| ix.checked_sub(1).and_then(|i| self.conversations.get(i)));
            match next.map(|c| c.id) {
                Some(next) => self.activate(next, out),
                None => self.new_conversation(now_ms, out),
            }
        }
    }

    fn delete_all(&mut self, now_ms: u64, out: &mut Vec<Command>) {
        if self.closing() {
            return;
        }
        for mut gone in std::mem::take(&mut self.conversations) {
            self.teardown(&mut gone, out);
        }
        out.push(Command::DeleteAllStored);
        self.new_conversation(now_ms, out);
    }

    /// A conversation is going away: refuse its approval, stop its turn, close its session.
    fn teardown(&mut self, c: &mut Conversation, out: &mut Vec<Command>) {
        if let Some(pending) = c.turn.as_mut().and_then(|t| t.pending.take()) {
            self.refuse(pending, out);
        }
        match std::mem::replace(&mut c.session, Session::None) {
            Session::Open(session_id) if self.live => {
                // Closing the session ends its prompt (`cancelled`) in the engine.
                let op = self.alloc_op();
                out.push(Command::CloseSession { generation: self.generation, op, session_id });
            }
            Session::Opening { op } => {
                self.orphans.insert(op);
            }
            _ => {}
        }
        c.turn = None;
    }

    /// Newest first; stable, so equal times keep their order.
    fn sort(&mut self) {
        self.conversations.sort_by_key(|c| std::cmp::Reverse(c.updated_ms));
    }

    // ── sessions ────────────────────────────────────────────────────────────────────────────

    /// Open a session for `id` when the engine is ready and it has none, making room first.
    fn ensure_session(&mut self, id: ConvId, out: &mut Vec<Command>) {
        if !matches!(self.phase, EnginePhase::Ready) || !self.live {
            return;
        }
        let Some(c) = self.conversation(id) else { return };
        if !matches!(c.session, Session::None) || !c.loaded || c.unreadable {
            return;
        }
        if self.open_sessions() >= SESSION_CAP && !self.evict(id, out) {
            self.notice(id, Notice::SessionLimit);
            return;
        }
        let op = self.alloc_op();
        out.push(Command::NewSession { generation: self.generation, op });
        if let Some(c) = self.conv_mut(id) {
            c.session = Session::Opening { op };
        }
    }

    /// Close the least recently used idle session other than `keep`'s. False when every session
    /// is busy.
    fn evict(&mut self, keep: ConvId, out: &mut Vec<Command>) -> bool {
        let victim = self
            .conversations
            .iter()
            .filter(|c| c.id != keep && c.id != self.active && c.turn.is_none() && c.session_id().is_some())
            .min_by_key(|c| c.used)
            .map(|c| c.id);
        let Some(victim) = victim else { return false };
        let generation = self.generation;
        let op = self.alloc_op();
        let Some(c) = self.conv_mut(victim) else { return false };
        if let Session::Open(session_id) = std::mem::replace(&mut c.session, Session::None) {
            out.push(Command::CloseSession { generation, op, session_id });
        }
        c.carried |= !c.messages.is_empty();
        true
    }

    fn notice(&mut self, id: ConvId, notice: Notice) {
        if let Some(c) = self.conv_mut(id) {
            c.messages.push(Message::Notice(notice));
        }
    }

    // ── turns ───────────────────────────────────────────────────────────────────────────────

    fn submit(&mut self, now_ms: u64, out: &mut Vec<Command>) {
        if !self.can_send() || !self.live {
            return;
        }
        let op = self.alloc_op();
        self.turns += 1;
        let (generation, number, active) = (self.generation, self.turns, self.active);
        let Some(c) = self.conv_mut(active) else { return };
        let Some(session_id) = c.session_id().map(str::to_owned) else { return };
        let text = std::mem::take(&mut c.draft);
        if c.carried {
            // Said once, where it happens: this question starts without the earlier context.
            c.messages.push(Message::Notice(Notice::ContextNotCarried));
            c.carried = false;
        }
        if c.title.is_none() {
            c.title = title_of(&text);
        }
        c.messages.push(Message::User { turn: number, text: text.clone() });
        c.updated_ms = c.updated_ms.max(now_ms);
        c.dirty = true;
        c.turn = Some(Turn { op, number, cancelling: false, pending: None });
        out.push(Command::Prompt { generation, op, session_id, text });
        self.sort();
    }

    fn stop_turn(&mut self, id: ConvId, out: &mut Vec<Command>) {
        let active = self.conversation(id).and_then(|c| c.turn.as_ref()).is_some_and(|t| !t.cancelling);
        if !active {
            return;
        }
        self.refuse_pending(id, out);
        let (live, generation) = (self.live, self.generation);
        let Some(c) = self.conv_mut(id) else { return };
        if let (true, Some(session_id)) = (live, c.session_id()) {
            out.push(Command::CancelTurn { generation, session_id: session_id.to_owned() });
        }
        if let Some(turn) = &mut c.turn {
            turn.cancelling = true;
        }
    }

    fn resolve(&mut self, request_id: &RequestId, decision: Decision, out: &mut Vec<Command>) {
        if !self.live {
            return;
        }
        let Some(id) = self.pending_owner(request_id) else { return };
        let Some(turn) = self.conversation(id).and_then(|c| c.turn.as_ref()) else { return };
        let Some(pending) = turn.pending.as_ref() else { return };
        if turn.cancelling {
            return;
        }
        // No allow_once option: an allow cannot be expressed, so nothing is sent and the
        // approval stays until it is denied or the turn ends.
        let Some(outcome) = choose_outcome(&pending.options, decision) else { return };
        if let Some(pending) = self.take_pending(id) {
            self.answer(pending.request_id, outcome, out);
        }
    }

    /// The conversation whose turn shows the approval with this id.
    fn pending_owner(&self, request_id: &RequestId) -> Option<ConvId> {
        self.conversations
            .iter()
            .find(|c| c.turn.as_ref().and_then(|t| t.pending.as_ref()).is_some_and(|p| &p.request_id == request_id))
            .map(|c| c.id)
    }

    fn window_closing(&mut self, out: &mut Vec<Command>) {
        if self.closing() {
            return;
        }
        let ids: Vec<ConvId> = self.conversations.iter().map(|c| c.id).collect();
        for &id in &ids {
            self.refuse_pending(id, out);
        }
        if self.live {
            for c in &self.conversations {
                if let (Some(turn), Some(session_id)) = (&c.turn, c.session_id())
                    && !turn.cancelling
                {
                    out.push(Command::CancelTurn { generation: self.generation, session_id: session_id.to_owned() });
                }
            }
        }
        for &id in &ids {
            self.save(id, out);
        }
        if self.live {
            out.push(Command::ShutdownEngine { generation: self.generation });
            self.phase = EnginePhase::Closing;
        } else {
            self.phase = EnginePhase::Closed;
        }
    }

    /// Hand a changed conversation with a question in it to the app for saving.
    fn save(&mut self, id: ConvId, out: &mut Vec<Command>) {
        if let Some(c) = self.conv_mut(id)
            && c.dirty
        {
            c.dirty = false;
            if c.has_question() && !c.unreadable {
                out.push(Command::SaveConversation(id));
            }
        }
    }

    // ── engine events ───────────────────────────────────────────────────────────────────────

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
        if let EnginePhase::Starting { op: expected } = self.phase
            && expected == op
        {
            match result {
                Ok(ReplyBody::Initialized) => {
                    self.phase = EnginePhase::Ready;
                    let active = self.active;
                    self.ensure_session(active, out);
                }
                Ok(_) => self.fail(Failure::UnexpectedReply, out),
                Err(error) => self.fail(Failure::Handshake { step: HandshakeStep::Initialize, error }, out),
            }
            return;
        }
        if !matches!(self.phase, EnginePhase::Ready) {
            // Late replies after a failure or while closing: nothing waits on them.
            return;
        }
        if self.orphans.remove(&op) {
            // The conversation was deleted while its session opened: close what arrived.
            if let Ok(ReplyBody::SessionCreated { session_id }) = result
                && self.live
            {
                let op = self.alloc_op();
                out.push(Command::CloseSession { generation: self.generation, op, session_id });
            }
            return;
        }
        if let Some(id) = self.conversations.iter().find(|c| c.session == Session::Opening { op }).map(|c| c.id) {
            self.session_reply(id, result, out);
            return;
        }
        if let Some(id) = self.conversations.iter().find(|c| c.turn.as_ref().is_some_and(|t| t.op == op)).map(|c| c.id)
        {
            match result {
                Ok(ReplyBody::PromptFinished { stop_reason }) => {
                    let notice = match stop_reason {
                        StopReason::EndTurn => None,
                        StopReason::Cancelled => Some(Notice::TurnCancelled),
                        other => Some(Notice::TurnStopped(other)),
                    };
                    self.end_turn(id, notice, out);
                }
                Ok(_) => self.fail(Failure::UnexpectedReply, out),
                Err(error) => self.end_turn(id, Some(Notice::TurnFailed(error)), out),
            }
        }
        // Anything else (a close reply, a list, a late reply): ignored.
    }

    fn session_reply(&mut self, id: ConvId, result: Result<ReplyBody, ReplyError>, out: &mut Vec<Command>) {
        match result {
            Ok(ReplyBody::SessionCreated { session_id }) => {
                if let Some(c) = self.conv_mut(id) {
                    c.session = Session::Open(session_id);
                }
            }
            Ok(_) => self.fail(Failure::UnexpectedReply, out),
            Err(error) => {
                if let Some(c) = self.conv_mut(id) {
                    c.session = Session::None;
                }
                let others = self.open_sessions() > 0;
                if matches!(&error, ReplyError::Remote { code, .. } if *code == error_code::SESSION_LIMIT) {
                    // The engine is full (other clients or a lower cap): make room once and retry.
                    if self.evict(id, out) {
                        self.ensure_session(id, out);
                    } else {
                        self.notice(id, Notice::SessionLimit);
                    }
                } else if others {
                    self.notice(id, Notice::SessionFailed(error));
                } else {
                    // No session works at all: the engine run is not usable.
                    self.fail(Failure::Handshake { step: HandshakeStep::NewSession, error }, out);
                }
            }
        }
    }

    /// The prompt ended (finished or error response): an approval still waiting is refused and
    /// dropped, so it can never be allowed after its turn (GUARD3 F2). Then the conversation is
    /// saved.
    fn end_turn(&mut self, id: ConvId, notice: Option<Notice>, out: &mut Vec<Command>) {
        self.refuse_pending(id, out);
        if let Some(c) = self.conv_mut(id) {
            c.turn = None;
            if let Some(notice) = notice {
                c.messages.push(Message::Notice(notice));
            }
        }
        self.save(id, out);
        // A session slot may be free now: the shown conversation that hit the limit tries again.
        let active = self.active;
        if id != active && matches!(self.messages().last(), Some(Message::Notice(Notice::SessionLimit))) {
            self.ensure_session(active, out);
        }
    }

    fn chunk(&mut self, session_id: &str, text: String) {
        let Some(c) = self.conversations.iter_mut().find(|c| c.session_id() == Some(session_id)) else { return };
        let Some(turn) = c.turn.as_ref().filter(|t| !t.cancelling) else { return };
        let number = turn.number;
        match c.messages.last_mut() {
            Some(Message::Agent { turn, text: so_far }) if *turn == number => so_far.push_str(&text),
            _ => c.messages.push(Message::Agent { turn: number, text }),
        }
        c.dirty = true;
    }

    fn permission(&mut self, request: ApprovalRequest, out: &mut Vec<Command>) {
        let duplicate =
            self.answered.contains(&request.request_id) || self.pending_owner(&request.request_id).is_some();
        if duplicate {
            // A reused id is never shown and never answered a second time. The connection broke
            // the protocol, so the run fails closed (RFEngineKit: protocol errors close).
            self.fail(Failure::DuplicateRequestId, out);
            return;
        }
        let ready = self.live && matches!(self.phase, EnginePhase::Ready);
        let owner = self.conversations.iter_mut().find(|c| c.session_id() == Some(request.session_id.as_str()));
        match owner.and_then(|c| c.turn.as_mut()) {
            Some(turn) if ready && !turn.cancelling && turn.pending.is_none() => turn.pending = Some(request),
            _ => self.refuse(request, out),
        }
    }

    /// Fail the run once: refuse waiting approvals while writes still work, shut down, record. A
    /// later failure keeps the first cause; closing is never turned back into a failure. Running
    /// turns end and are saved; every session is gone with the engine.
    fn fail(&mut self, failure: Failure, out: &mut Vec<Command>) {
        if matches!(self.phase, EnginePhase::Failed(_) | EnginePhase::Closing | EnginePhase::Closed) {
            return;
        }
        let ids: Vec<ConvId> = self.conversations.iter().map(|c| c.id).collect();
        for &id in &ids {
            self.refuse_pending(id, out);
        }
        if self.live {
            out.push(Command::ShutdownEngine { generation: self.generation });
        }
        let active = self.active;
        for &id in &ids {
            let Some(c) = self.conv_mut(id) else { continue };
            let running = c.turn.take().is_some();
            drop_session(c);
            if running || id == active {
                c.messages.push(Message::Notice(Notice::EngineFailed(failure.clone())));
            }
            self.save(id, out);
        }
        self.phase = EnginePhase::Failed(failure);
    }

    fn take_pending(&mut self, id: ConvId) -> Option<ApprovalRequest> {
        self.conv_mut(id).and_then(|c| c.turn.as_mut()).and_then(|t| t.pending.take())
    }

    fn refuse_pending(&mut self, id: ConvId, out: &mut Vec<Command>) {
        if let Some(pending) = self.take_pending(id) {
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

/// The engine run that held this conversation's session is over.
fn drop_session(c: &mut Conversation) {
    c.session = Session::None;
    c.turn = None;
    c.carried |= !c.messages.is_empty();
}
