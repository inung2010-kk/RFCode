use std::collections::HashSet;

mod codex;
mod connect;

pub use codex::{CodexPending, CodexTurn};
pub(crate) use connect::Conn;

use crate::approval::{ApprovalRequest, Decision, PermissionOutcome, choose_outcome};
use crate::codex::{CloseReason, CodexFields, CodexKey, CodexNote, ConsentTuple};
use crate::connection::{AttemptId, ConnectTarget, ConnectionStatus, Provider};
use crate::conversation::{Conversation, Session, StoredMeta, title_of};
use crate::folder::{ActiveFolder, Folder, FolderRunId, FolderStatus, SendBlock, WorkspaceError, WorkspaceInfo};
use crate::ids::{ConvId, Generation, OpId, RequestId};
use crate::input::{EngineEvent, EngineStop, Input, ReplyBody, ReplyError, StopReason, error_code};

/// Sessions the app keeps open at once; the engine refuses more (`session_limit`). Past this the
/// least recently used idle session is closed (its conversation stays, marked as not carried).
pub const SESSION_CAP: usize = 32;

/// What to do. Engine commands name the generation they are for; the client drops a command whose
/// generation is not its live connection. The last four are for the app (files), never the engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start the engine child for this generation with `cwd` (the open folder, G4-B) as its
    /// working directory. The client owns path, env and limits.
    SpawnEngine {
        generation: Generation,
        run: FolderRunId,
        cwd: String,
    },
    Initialize {
        generation: Generation,
        op: OpId,
    },
    /// `_rf/workspace/open {cwd, expectedIdentity}`: the engine binds the folder it started in,
    /// only if it is still this one. Nothing else is sent to the engine before it matched.
    OpenWorkspace {
        generation: Generation,
        op: OpId,
        folder: Folder,
    },
    /// `_rf/workspace/refresh {}`: check the bound folder again.
    RefreshWorkspace {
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
    /// `_rf/listConnections {}` (G4-C).
    ListConnections {
        generation: Generation,
        op: OpId,
    },
    /// `_rf/connection/capabilities {}`.
    ConnectionCapabilities {
        generation: Generation,
        op: OpId,
    },
    /// `_rf/setConnection`.
    SetConnection {
        generation: Generation,
        op: OpId,
        target: ConnectTarget,
    },
    /// `_rf/login {kind}` (r3 §3.1: never a `localId`). Claude Code only: RF Code never signs the
    /// Codex CLI in (C1 r8), and the client refuses a Codex one before writing anything.
    Login {
        generation: Generation,
        op: OpId,
        provider: Provider,
    },
    /// `_rf/claude/login/cancel {attemptId}` (C1 r8: Codex has no sign-in to cancel; the client
    /// refuses a Codex one before writing anything).
    CancelLogin {
        generation: Generation,
        op: OpId,
        provider: Provider,
        attempt: AttemptId,
    },
    /// `_rf/codex/status {}` (r3 §3.3).
    CodexStatus {
        generation: Generation,
        op: OpId,
    },
    /// `_rf/disconnect {kind}`.
    Disconnect {
        generation: Generation,
        op: OpId,
        provider: Provider,
    },
    /// G4-C2: `_rf/codex/respond {key, index, fields?}`: the user's choice; the engine builds
    /// the answer. Answered with [`ReplyBody::CodexDelivery`].
    CodexRespond {
        generation: Generation,
        op: OpId,
        key: CodexKey,
        index: usize,
        fields: Option<CodexFields>,
    },
    /// G4-C2: `_rf/codex/dismiss {key}`: the card was closed; the engine declines.
    CodexDismiss {
        generation: Generation,
        op: OpId,
        key: CodexKey,
    },
    /// G4-C2: `_rf/codex/consent/get {}`.
    CodexConsentGet {
        generation: Generation,
        op: OpId,
    },
    /// G4-C2: `_rf/codex/consent/set {tuple, accepted}`.
    CodexConsentSet {
        generation: Generation,
        op: OpId,
        tuple: ConsentTuple,
        accepted: bool,
    },
    /// App: write this conversation's file (turn end, quit) and answer with
    /// [`Input::ConversationSaved`].
    SaveConversation(ConvId),
    /// App: read this conversation's messages and answer with [`Input::Loaded`].
    LoadConversation(ConvId),
    /// App: delete this conversation's file.
    DeleteStored(ConvId),
    /// App: delete every conversation file.
    DeleteAllStored,
    /// App: answer [`Input::SavesFlushed`] once every save queued before this one is done.
    FlushSaves,
}

impl Command {
    /// The engine generation an engine command is for; `None` for app commands.
    pub fn generation(&self) -> Option<Generation> {
        match self {
            Command::SpawnEngine { generation, .. }
            | Command::Initialize { generation, .. }
            | Command::OpenWorkspace { generation, .. }
            | Command::RefreshWorkspace { generation, .. }
            | Command::NewSession { generation, .. }
            | Command::Prompt { generation, .. }
            | Command::CancelTurn { generation, .. }
            | Command::RespondPermission { generation, .. }
            | Command::CloseSession { generation, .. }
            | Command::ListSessions { generation, .. }
            | Command::ShutdownEngine { generation }
            | Command::ListConnections { generation, .. }
            | Command::ConnectionCapabilities { generation, .. }
            | Command::SetConnection { generation, .. }
            | Command::Login { generation, .. }
            | Command::CancelLogin { generation, .. }
            | Command::CodexStatus { generation, .. }
            | Command::Disconnect { generation, .. }
            | Command::CodexRespond { generation, .. }
            | Command::CodexDismiss { generation, .. }
            | Command::CodexConsentGet { generation, .. }
            | Command::CodexConsentSet { generation, .. } => Some(*generation),
            Command::SaveConversation(_)
            | Command::LoadConversation(_)
            | Command::DeleteStored(_)
            | Command::DeleteAllStored
            | Command::FlushSaves => None,
        }
    }
}

/// Where the app is with its engine (one process for all conversations).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnginePhase {
    /// No engine: no folder was chosen yet (the first screen starts nothing).
    Idle,
    /// `initialize` sent.
    Starting { op: OpId },
    /// `_rf/workspace/open` sent: the folder is not usable until it matched.
    Binding { op: OpId },
    /// Initialized and the folder bound: conversations open sessions and run turns.
    Ready,
    /// A folder switch: the old engine was told to stop; the new one starts once it is gone.
    Switching,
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
    /// G4-C2: a turn of the Codex connection (its questions and silence watchdog).
    pub codex: Option<CodexTurn>,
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
    /// The folder could not be bound or failed a check (G4-B): choose it again.
    Workspace(WorkspaceError),
    /// The engine speaks a connection protocol this app does not (r3 §3.1, G4C1R1-M8): its turns,
    /// approvals and child were stopped. The Incompatible notice stays for this run.
    Incompatible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandshakeStep {
    Initialize,
    /// `_rf/workspace/open` or `_rf/workspace/refresh` failed without a workspace code.
    OpenWorkspace,
    NewSession,
}

/// A folder switch in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Switch {
    target: Folder,
    now_ms: u64,
    stage: SwitchStage,
    /// A save that finished while this switch waited failed (G4B-H1): the switch stops.
    failed: bool,
    /// [`Input::SavesFlushed`] arrived; the switch still waits for every save in flight.
    flushed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchStage {
    /// Turns stopped, saves queued, waiting for [`Input::SavesFlushed`].
    Saving,
    /// `ShutdownEngine` sent, waiting for [`Input::EngineShutDown`].
    Stopping,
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
    /// G4-C2: a Codex item or event (not saved).
    Codex(CodexNote),
    /// G4-C2: the engine closed a question the user did not answer (60 seconds, unsupported, a
    /// limit, the answer could not be written). `message` is the engine's own text (not saved).
    CodexClosed {
        kind: String,
        reason: CloseReason,
        message: Option<String>,
    },
    /// G4-C2: the engine could not deliver its answer to this question (not saved).
    CodexUndelivered {
        kind: String,
    },
    /// G4-C2: a question from a subtask the engine does not know; it was declined (not saved).
    CodexUnknownSubtask {
        method: String,
        thread_id: Option<String>,
    },
    /// G4-C2: the engine refused the user's choice (`codex_invalid_choice`, `codex_stale`, …).
    CodexAnswerFailed {
        code: Option<String>,
    },
    /// G4-C2: an `error` event of the engine (not saved).
    CodexError {
        code: String,
    },
    /// G4-C2: the engine stopped the turn after 20 minutes without activity (not saved).
    CodexSubtaskWaiting,
    /// G4-C2: Codex output of a turn RF Code could not match to a conversation was not shown
    /// (not saved).
    CodexUnrouted,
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
    /// G4-C: the engine's connection snapshot and the app's connection work, for this
    /// generation only.
    conn: Conn,
    /// The one open folder (G4-B); `None` on the first screen.
    folder: Option<ActiveFolder>,
    next_run: u64,
    switch: Option<Switch>,
    /// `_rf/workspace/refresh` in flight: Send waits for it.
    checking: Option<OpId>,
    /// The last folder switch stopped because a save failed.
    switch_aborted: bool,
    /// `SaveConversation` sent and not answered yet by [`Input::ConversationSaved`], one entry
    /// per save. A folder switch waits until it is empty (G4B-H1).
    saving: Vec<ConvId>,
    /// G4-C2: the engine's Codex generations, their conversations and closed questions.
    codex: codex::CodexBook,
    /// Contract v1.1 §6: the expected Codex schema digest ([`crate::SCHEMA_SHA256`], none yet).
    codex_schema: Option<String>,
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

    /// A state that expects `schema` as the Codex schema digest of the consent tuple (contract
    /// v1.1 §6). For the build that pins the CEO gate's digest, and for synthetic tests; the
    /// default build has none, so no Codex consent is current.
    pub fn with_codex_schema(schema: &str) -> Self {
        let mut state = Self::new();
        state.codex_schema = Some(schema.to_owned());
        state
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
            conn: Conn::default(),
            folder: None,
            next_run: 0,
            switch: None,
            checking: None,
            switch_aborted: false,
            saving: Vec::new(),
            codex: codex::CodexBook::default(),
            codex_schema: crate::codex::SCHEMA_SHA256.map(str::to_owned),
        }
    }

    /// The open folder, its branch and whether it is still the one chosen.
    pub fn folder(&self) -> Option<&ActiveFolder> {
        self.folder.as_ref()
    }

    /// A folder switch is under way (saving or waiting for the old engine).
    pub fn switching(&self) -> bool {
        self.switch.is_some()
    }

    /// The last folder switch was stopped because a conversation could not be saved.
    pub fn switch_aborted(&self) -> bool {
        self.switch_aborted
    }

    /// A turn runs or an approval waits in some conversation: a folder switch must ask first
    /// ("Stop active sessions and open this folder?").
    pub fn busy(&self) -> bool {
        self.conversations.iter().any(|c| c.turn.is_some())
    }

    /// Why the active conversation may not send in this folder now (`None`: the folder allows it).
    pub fn send_block(&self) -> Option<SendBlock> {
        let block = self.folder_block(self.active());
        if block.is_none() && self.checking.is_some() {
            return Some(SendBlock::Checking);
        }
        block
    }

    /// The folder rules for one conversation: it belongs to the open, bound folder, or has no
    /// folder and no question yet (it binds at its first question).
    fn folder_block(&self, c: &Conversation) -> Option<SendBlock> {
        let Some(open) = &self.folder else { return Some(SendBlock::NoFolder) };
        if matches!(open.status, FolderStatus::Lost(_)) {
            return Some(SendBlock::FolderChanged);
        }
        if !c.loaded {
            return None;
        }
        match &c.workspace {
            Some(own) if *own == open.folder => None,
            Some(own) if own.path == open.folder.path => Some(SendBlock::FolderChanged),
            Some(_) => Some(SendBlock::ChooseFolder),
            None if c.has_question() => Some(SendBlock::NeedsBinding),
            None => None,
        }
    }

    /// The folder a conversation made now belongs to.
    fn open_folder_for_new(&self) -> Option<Folder> {
        self.folder.as_ref().filter(|f| !matches!(f.status, FolderStatus::Lost(_))).map(|f| f.folder.clone())
    }

    pub fn phase(&self) -> &EnginePhase {
        &self.phase
    }

    /// The current generation's child may still run: no stop of it was confirmed yet.
    pub fn engine_running(&self) -> bool {
        self.live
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
        self.conn.status.as_ref()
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
            && self.switch.is_none()
            && self.send_block().is_none()
            && self.connection_block().is_none()
    }

    /// Apply one input and return the commands to run, in order.
    pub fn reduce(&mut self, input: Input) -> Vec<Command> {
        let mut out = Vec::new();
        match input {
            Input::OpenFolder { folder, now_ms } => self.open_folder(folder, now_ms, &mut out),
            Input::SavesFlushed { ok } => self.saves_flushed(ok, &mut out),
            Input::ConversationSaved { id, ok } => self.conversation_saved(id, ok, &mut out),
            Input::EngineShutDown { generation } => {
                if generation != self.generation {
                } else if self.switch.as_ref().is_some_and(|s| s.stage == SwitchStage::Stopping) {
                    // The old process group is gone: only now may the new engine start (§1).
                    self.live = false;
                    self.begin_folder(&mut out);
                } else if self.phase == EnginePhase::Failed(Failure::Incompatible) {
                    // G4C1R1-M8: the incompatible engine's child is confirmed gone.
                    self.live = false;
                }
            }
            Input::RefreshFolder => self.refresh(&mut out),
            Input::ContinueHere => self.continue_here(&mut out),
            Input::RestartEngine => {
                let restartable = self.folder.as_ref().is_some_and(|f| !matches!(f.status, FolderStatus::Lost(_)));
                if matches!(self.phase, EnginePhase::Failed(_)) && restartable && self.switch.is_none() {
                    if self.live {
                        out.push(Command::ShutdownEngine { generation: self.generation });
                    }
                    if let Some(f) = &mut self.folder {
                        f.status = FolderStatus::Binding;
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
            Input::RenameConversation { id, title, now_ms } => {
                if !self.closing()
                    && !title.is_empty()
                    && title.chars().count() <= crate::TITLE_MAX_CHARS
                    && !title.chars().any(char::is_control)
                    && let Some(c) = self.conv_mut(id)
                {
                    c.title = Some(title);
                    c.updated_ms = now_ms;
                    c.dirty = true;
                    out.push(Command::SaveConversation(id));
                }
            }
            Input::Restored(metas) => self.restored(metas),
            Input::Loaded { id, messages, workspace } => self.loaded(id, messages, workspace, &mut out),
            Input::DeleteConversation { id, now_ms } => self.delete(id, now_ms, &mut out),
            Input::DeleteAllConversations { now_ms } => self.delete_all(now_ms, &mut out),
            Input::StopTurn => {
                let active = self.active;
                self.stop_turn(active, &mut out);
            }
            Input::ResolveApproval { request_id, decision } => self.resolve(&request_id, decision, &mut out),
            Input::ResolveCodex { key, index, fields } => self.resolve_codex(&key, index, fields, &mut out),
            Input::DismissCodex { key } => self.dismiss_codex(&key, &mut out),
            Input::CodexUrlOpened { key } => self.codex_url_opened(&key),
            Input::CodexConsent(accept) => self.codex_consent_input(accept, &mut out),
            Input::WindowClosing => self.window_closing(&mut out),
            Input::CheckConnections => self.check_connections(&mut out),
            Input::SignIn(provider) => self.sign_in(provider, &mut out),
            Input::CancelSignIn => self.cancel_sign_in(&mut out),
            Input::CheckCodex => self.check_codex(&mut out),
            Input::Connect(target) => self.connect(target, &mut out),
            Input::Disconnect(provider) => self.disconnect(provider, &mut out),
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

    /// A new engine run in the open folder. Generations only grow, across folders too.
    fn start_generation(&mut self, out: &mut Vec<Command>) {
        let Some(folder) = &self.folder else { return };
        let (run, cwd) = (folder.run, folder.folder.path.clone());
        self.generation = Generation(self.generation.0 + 1);
        self.live = true;
        self.answered.clear();
        self.orphans.clear();
        self.codex = codex::CodexBook::default();
        // A new engine: nothing of the old one's connection counts (Send stays off until this
        // engine's own snapshot and capabilities arrived).
        self.conn = Conn::default();
        self.checking = None;
        for c in &mut self.conversations {
            drop_session(c);
        }
        let op = self.alloc_op();
        out.push(Command::SpawnEngine { generation: self.generation, run, cwd });
        out.push(Command::Initialize { generation: self.generation, op });
        self.phase = EnginePhase::Starting { op };
    }

    // ── folder (G4-B) ───────────────────────────────────────────────────────────────────────

    fn open_folder(&mut self, folder: Folder, now_ms: u64, out: &mut Vec<Command>) {
        if self.closing() || !folder.is_valid() {
            return;
        }
        if let Some(switch) = &mut self.switch {
            // A switch is under way: the newest choice is where it ends.
            switch.target = folder;
            switch.now_ms = now_ms;
            return;
        }
        self.switch_aborted = false;
        let same = self.folder.as_ref().is_some_and(|f| f.folder == folder && f.status == FolderStatus::Bound);
        if same && matches!(self.phase, EnginePhase::Ready) {
            // Chosen again: check it, nothing restarts (§2).
            self.refresh(out);
            return;
        }
        // 1. Refuse every waiting approval and stop every turn of the old folder. Nothing moves
        //    to the new folder: the turn ends here, its conversation keeps its folder. A sign-in
        //    of the old engine is cancelled first; its late end is ignored.
        self.end_sign_in(out);
        self.end_connection_checks();
        // 2. Save; the switch goes on only when every save went through.
        self.stop_all_turns(out);
        self.switch =
            Some(Switch { target: folder, now_ms, stage: SwitchStage::Saving, failed: false, flushed: false });
        out.push(Command::FlushSaves);
    }

    /// Switch steps 1-2 (and the incompatible stop): refuse every waiting approval, end every
    /// turn (a live engine is told to cancel it), note it in the conversation and save.
    fn stop_all_turns(&mut self, out: &mut Vec<Command>) {
        let ids: Vec<ConvId> = self.conversations.iter().map(|c| c.id).collect();
        for &id in &ids {
            self.refuse_pending(id, out);
        }
        let (live, generation) = (self.live, self.generation);
        for c in &mut self.conversations {
            let Some(turn) = c.turn.take() else { continue };
            if let (true, false, Some(session_id)) = (live, turn.cancelling, c.session_id()) {
                out.push(Command::CancelTurn { generation, session_id: session_id.to_owned() });
            }
            c.messages.push(Message::Notice(Notice::TurnCancelled));
            c.dirty = true;
        }
        for &id in &ids {
            self.save(id, out);
        }
    }

    /// Switch step 3 (and the incompatible stop): ask the worker to end this generation's child;
    /// its sessions end with it and late events of its generation are refused.
    fn stop_engine(&mut self, out: &mut Vec<Command>) {
        out.push(Command::ShutdownEngine { generation: self.generation });
        for c in &mut self.conversations {
            drop_session(c);
        }
        self.orphans.clear();
        self.checking = None;
    }

    /// G4C1R1-M8: an incompatible engine runs no provider work. The folder switch order: every
    /// turn and approval of every conversation ends (switch steps 1-2), then the child is asked
    /// to stop and its end confirmed by [`Input::EngineShutDown`] (step 3). Drafts and saved
    /// conversations stay. A switch already stopping it, a closing window or a stopped run has
    /// nothing left to stop.
    pub(super) fn stop_incompatible_run(&mut self, out: &mut Vec<Command>) {
        let stopping = self.switch.as_ref().is_some_and(|s| s.stage == SwitchStage::Stopping);
        if !self.live || stopping || self.closing() || matches!(self.phase, EnginePhase::Failed(_)) {
            return;
        }
        self.stop_all_turns(out);
        self.stop_engine(out);
        self.phase = EnginePhase::Failed(Failure::Incompatible);
    }

    /// The app's answer to one `SaveConversation` (G4B-H1). A failed save leaves the
    /// conversation changed, so the next save (and the next switch) writes it again; during a
    /// switch it stops the switch.
    fn conversation_saved(&mut self, id: ConvId, ok: bool, out: &mut Vec<Command>) {
        if let Some(at) = self.saving.iter().position(|&s| s == id) {
            self.saving.remove(at);
        }
        if !ok {
            if let Some(c) = self.conv_mut(id) {
                c.dirty = true;
            }
            if let Some(switch) = self.switch.as_mut().filter(|s| s.stage == SwitchStage::Saving) {
                switch.failed = true;
            }
        }
        self.switch_saved(out);
    }

    fn saves_flushed(&mut self, ok: bool, out: &mut Vec<Command>) {
        let Some(switch) = self.switch.as_mut().filter(|s| s.stage == SwitchStage::Saving) else { return };
        switch.flushed = true;
        switch.failed |= !ok;
        self.switch_saved(out);
    }

    /// Switch step 2 ends when the flush arrived and no save is in flight; only the saves
    /// answered during this switch decide whether it goes on.
    fn switch_saved(&mut self, out: &mut Vec<Command>) {
        let Some(switch) = self.switch.as_ref().filter(|s| s.stage == SwitchStage::Saving) else { return };
        if !switch.flushed || !self.saving.is_empty() {
            return;
        }
        let ok = !switch.failed;
        if !ok {
            // A save failed: warn and stay in the old folder (§2).
            self.switch = None;
            self.switch_aborted = true;
            let active = self.active;
            self.ensure_session(active, out);
            return;
        }
        if self.generation == Generation(0) {
            // No engine ever ran: start at once.
            self.begin_folder(out);
            return;
        }
        // 3. Stop the old engine and wait until the worker reports it gone. Its sessions end
        //    with it; late events of its generation are refused below.
        self.stop_engine(out);
        self.phase = EnginePhase::Switching;
        if let Some(switch) = &mut self.switch {
            switch.stage = SwitchStage::Stopping;
        }
    }

    /// 4. The new folder: a new run, then a new engine with it as cwd.
    fn begin_folder(&mut self, out: &mut Vec<Command>) {
        let Some(switch) = self.switch.take() else { return };
        self.next_run += 1;
        let target = switch.target;
        // Conversations with nothing in them follow the open folder.
        for c in &mut self.conversations {
            if c.is_blank() && c.draft.trim().is_empty() && c.turn.is_none() {
                c.workspace = Some(target.clone());
            }
        }
        self.folder = Some(ActiveFolder {
            run: FolderRunId(self.next_run),
            folder: target.clone(),
            branch: None,
            status: FolderStatus::Binding,
        });
        // A conversation of another folder stays there: the new folder gets a new conversation.
        let elsewhere = self.active().workspace.as_ref().is_some_and(|w| *w != target);
        if elsewhere {
            self.new_conversation(switch.now_ms, out);
        }
        self.start_generation(out);
    }

    /// `_rf/workspace/refresh` once (reactivation, resuming a conversation, choosing it again).
    fn refresh(&mut self, out: &mut Vec<Command>) {
        let bound = self.folder.as_ref().is_some_and(|f| f.status == FolderStatus::Bound);
        if !bound || !self.live || self.checking.is_some() || self.switch.is_some() {
            return;
        }
        if !matches!(self.phase, EnginePhase::Ready) {
            return;
        }
        let op = self.alloc_op();
        out.push(Command::RefreshWorkspace { generation: self.generation, op });
        self.checking = Some(op);
    }

    fn continue_here(&mut self, out: &mut Vec<Command>) {
        if self.folder_block(self.active()) != Some(SendBlock::NeedsBinding) || self.switch.is_some() {
            return;
        }
        let Some(folder) = self.open_folder_for_new() else { return };
        let active = self.active;
        let Some(c) = self.conv_mut(active) else { return };
        if c.unreadable || c.turn.is_some() {
            return;
        }
        // The first binding of a conversation saved without a folder; its earlier messages are
        // still not sent again (the notice comes with the next question).
        c.workspace = Some(folder);
        c.dirty = true;
        self.save(active, out);
        self.ensure_session(active, out);
    }

    /// The engine answered open/refresh: usable only when it is exactly the chosen folder.
    fn workspace_reply(&mut self, result: Result<ReplyBody, ReplyError>, out: &mut Vec<Command>) {
        match result {
            Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder, branch })) => {
                let matches = self.folder.as_ref().is_some_and(|f| f.folder == folder);
                if !matches {
                    self.lose(WorkspaceError::Changed, out);
                    return;
                }
                if let Some(f) = &mut self.folder {
                    f.status = FolderStatus::Bound;
                    f.branch = branch;
                }
                if !matches!(self.phase, EnginePhase::Ready) {
                    self.phase = EnginePhase::Ready;
                }
                let active = self.active;
                self.ensure_session(active, out);
                // G4-C bootstrap, once per engine: its connection snapshot and capabilities.
                self.bootstrap_connection(out);
            }
            Ok(_) => self.fail(Failure::UnexpectedReply, out),
            Err(ReplyError::Workspace(error)) => self.lose(error, out),
            Err(error) => self.fail(Failure::Handshake { step: HandshakeStep::OpenWorkspace, error }, out),
        }
    }

    /// The folder is not the chosen one any more: stop everything in it and ask for a new choice.
    fn lose(&mut self, error: WorkspaceError, out: &mut Vec<Command>) {
        if let Some(f) = &mut self.folder {
            f.status = FolderStatus::Lost(error);
            f.branch = None;
        }
        self.fail(Failure::Workspace(error), out);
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
        let here = self.open_folder_for_new();
        let reusable =
            |c: &Conversation| c.is_blank() && c.turn.is_none() && (c.workspace.is_none() || c.workspace == here);
        if let Some(blank) = self.conversations.iter().find(|c| reusable(c)).map(|c| c.id) {
            // One blank conversation is enough: ⌘N goes to it.
            self.activate(blank, out);
            return;
        }
        let id = ConvId(now_ms.max(self.next_id));
        self.next_id = id.0 + 1;
        let mut fresh = Conversation::new(id, now_ms);
        fresh.workspace = self.open_folder_for_new();
        self.conversations.insert(0, fresh);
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

    fn loaded(
        &mut self,
        id: ConvId,
        messages: Option<Vec<Message>>,
        workspace: Option<Folder>,
        out: &mut Vec<Command>,
    ) {
        let Some(c) = self.conv_mut(id) else { return };
        if c.loaded {
            return;
        }
        c.loaded = true;
        c.workspace = workspace.filter(Folder::is_valid);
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
            // Resuming a saved conversation of this folder checks the folder once more (§2).
            if self.conversation(id).is_some_and(|c| c.workspace.is_some() && self.folder_block(c).is_none()) {
                self.refresh(out);
            }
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
        // Its Codex cards just go: the engine owns their answers (turn end, 60 seconds).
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
        if self.switch.is_some() || self.folder_block(c).is_some() {
            // Not in this folder: readable, but no session here.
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
        let open = self.folder.as_ref().map(|f| f.folder.clone());
        let codex = self.new_codex_turn();
        let Some(c) = self.conv_mut(active) else { return };
        let Some(session_id) = c.session_id().map(str::to_owned) else { return };
        let text = std::mem::take(&mut c.draft);
        if c.workspace.is_none() {
            // The first question binds it to the open folder (can_send checked it is bound).
            c.workspace = open;
        }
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
        c.turn = Some(Turn { op, number, cancelling: false, pending: None, codex });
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
        self.codex_drop_unbound();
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
        // A folder switch ends here: nothing new starts. A sign-in is cancelled, not signed out.
        self.switch = None;
        self.end_sign_in(out);
        self.end_connection_checks();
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
                self.saving.push(id);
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
            EngineEvent::Connection(status) => self.accept_status(status),
            EngineEvent::LoginEnded { provider, attempt, ok, code } => {
                self.login_ended(provider, &attempt, ok, code, out)
            }
            EngineEvent::ConnectionIncompatible => self.connection_incompatible(out),
            EngineEvent::Codex(event) => self.codex_event(event, out),
            EngineEvent::Stopped(stop) => {
                // Contract with `rf-engine-client` (G1-H3): the client closes stdin and finishes
                // the child process group before delivering `Stopped`, so this generation cannot
                // take writes and no `Command::ShutdownEngine` is needed on this path.
                self.live = false;
                match self.phase {
                    EnginePhase::Closing | EnginePhase::Closed => self.phase = EnginePhase::Closed,
                    // Asked to stop for a folder switch: the worker's report starts the next.
                    EnginePhase::Switching => {}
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
                    // Nothing but the bind before the folder matched (§5).
                    let Some(folder) = self.folder.as_ref().map(|f| f.folder.clone()) else {
                        self.fail(Failure::UnexpectedReply, out);
                        return;
                    };
                    let op = self.alloc_op();
                    out.push(Command::OpenWorkspace { generation: self.generation, op, folder });
                    self.phase = EnginePhase::Binding { op };
                }
                Ok(_) => self.fail(Failure::UnexpectedReply, out),
                Err(error) => self.fail(Failure::Handshake { step: HandshakeStep::Initialize, error }, out),
            }
            return;
        }
        if let EnginePhase::Binding { op: expected } = self.phase
            && expected == op
        {
            self.workspace_reply(result, out);
            return;
        }
        if !matches!(self.phase, EnginePhase::Ready) {
            // Late replies after a failure or while closing: nothing waits on them.
            return;
        }
        if self.checking == Some(op) {
            self.checking = None;
            self.workspace_reply(result, out);
            return;
        }
        if let Some(kind) = self.conn.ops.remove(&op) {
            self.connection_reply(op, kind, result, out);
            return;
        }
        if let Some(key) = self.codex.ops.remove(&op) {
            self.codex_reply(key, result, out);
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
                Err(ReplyError::Workspace(error)) if error.is_root() => {
                    // G4B-H2: the engine checked the root before this Send and it is not the
                    // chosen folder any more. The folder is lost: everything in it stops and
                    // Send stays blocked until a new ⌘O choice.
                    self.lose(error, out);
                }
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
        self.codex_drop_unbound();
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
        // The run is over: its sign-in and connection work end with it (no ready from it).
        self.conn.end_run();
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
