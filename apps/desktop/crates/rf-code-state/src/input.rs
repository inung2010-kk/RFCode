use crate::approval::{ApprovalRequest, Decision};
use crate::codex::{CodexEvent, CodexFields, CodexKey, ConsentTuple};
use crate::connection::{AttemptId, ConnectTarget, ConnectionStatus, KindCapability, KindInfo, Provider};
use crate::conversation::StoredMeta;
use crate::folder::{Folder, WorkspaceError, WorkspaceInfo};
use crate::ids::{ConvId, Generation, OpId, RequestId};
use crate::state::Message;

/// Everything that can change the state. UI inputs carry no generation; engine inputs always do,
/// and are ignored when it is not the current one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// ⌘O chose this folder and the app worker validated it (G4-B). Starts the engine in it, or
    /// switches: approvals refused, turns cancelled, saves flushed, the old engine confirmed gone,
    /// then a new engine with this folder as its cwd. The same bound folder is only checked again.
    OpenFolder {
        folder: Folder,
        now_ms: u64,
    },
    /// The file thread reached [`crate::Command::FlushSaves`]: every save queued before it ran.
    /// `ok` is false only when the file thread could not answer. The switch goes on once every
    /// save in flight was answered by [`Input::ConversationSaved`] and none failed (G4B-H1).
    SavesFlushed {
        ok: bool,
    },
    /// The answer to one [`crate::Command::SaveConversation`]: written (`ok`) or not. A failed
    /// save marks the conversation changed again and stops a folder switch waiting for it.
    ConversationSaved {
        id: ConvId,
        ok: bool,
    },
    /// The worker finished `ShutdownEngine` for this generation: its process group is gone.
    EngineShutDown {
        generation: Generation,
    },
    /// Check the open folder again (app reactivation): `_rf/workspace/refresh`.
    RefreshFolder,
    /// "Continue this conversation in this folder": bind the active conversation, which has no
    /// folder yet (saved before folders), to the open one. Earlier messages stay not carried.
    ContinueHere,
    /// Start a new engine run after a failure, in the same folder. Only from `Failed`, and not
    /// when the folder itself was lost (that needs a new choice).
    RestartEngine,
    /// The active conversation's draft.
    SetDraft(String),
    /// Send the active conversation's draft as a prompt, at this wall-clock time.
    Submit {
        now_ms: u64,
    },
    /// ⌘N: a new, empty conversation becomes active (the active one is reused while still blank).
    NewConversation {
        now_ms: u64,
    },
    /// Show this conversation. One not loaded yet asks for its messages first.
    SelectConversation(ConvId),
    /// G5 native controller: validated title, persisted by the existing save command.
    RenameConversation {
        id: ConvId,
        title: String,
        now_ms: u64,
    },
    /// The saved conversations found at launch (titles and times only), any order.
    Restored(Vec<StoredMeta>),
    /// The messages of a saved conversation; `None` when its file could not be read. `workspace`
    /// is the folder it was saved with (`None` for v1 files and conversations without one).
    Loaded {
        id: ConvId,
        messages: Option<Vec<Message>>,
        workspace: Option<Folder>,
    },
    /// Delete one conversation (the user confirmed). Its turn stops and its session closes.
    DeleteConversation {
        id: ConvId,
        now_ms: u64,
    },
    /// Settings › Delete all conversations (confirmed).
    DeleteAllConversations {
        now_ms: u64,
    },
    /// Stop Response in the active conversation: refuse a waiting approval and ask the engine to
    /// cancel the turn.
    StopTurn,
    /// The user answered the approval with this id. An answer for any other id does nothing.
    ResolveApproval {
        request_id: RequestId,
        decision: Decision,
    },
    /// G4-C2: the user chose `index` of the engine's menu on the Codex card (for a
    /// `requestUserInput` form, index 0 is Submit). `fields` only for a form.
    ResolveCodex {
        key: CodexKey,
        index: usize,
        fields: Option<CodexFields>,
    },
    /// G4-C2: the Codex card was closed without a choice (close button, Escape): the engine
    /// declines.
    DismissCodex {
        key: CodexKey,
    },
    /// G4-C2: "Open link" was clicked and the app opened the page of this URL question.
    CodexUrlOpened {
        key: CodexKey,
    },
    /// G4-C2: Continue (`true`) or Withdraw (`false`) on the Codex consent screen.
    CodexConsent(bool),
    /// Any window close path (close button, Cmd+W, Quit). Refuses, cancels, shuts down; final.
    WindowClosing,
    /// Settings opened (G4-C): ask the engine for its connections and capabilities once. No
    /// polling.
    CheckConnections,
    /// "Sign in to Claude Code" / "Sign in with Codex CLI": `_rf/login {kind}` (no `localId`).
    SignIn(Provider),
    /// Cancel the current sign-in attempt only (Cancel button, Settings closed). Not a sign-out,
    /// and for Codex it does not undo a sign-in the CLI already saved.
    CancelSignIn,
    /// "Check connection" for Codex: `_rf/codex/status {}` (r3 §3.3). Not a connection.
    CheckCodex,
    /// "Check connection" (Claude Code): `_rf/setConnection`.
    Connect(ConnectTarget),
    /// Make no connection active (`_rf/disconnect`). Never a CLI logout; credentials stay.
    Disconnect(Provider),
    Engine {
        generation: Generation,
        event: EngineEvent,
    },
}

/// What the engine client reports. The client maps wire messages onto these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineEvent {
    /// The reply to a request the state asked for (`op`).
    Reply { op: OpId, result: Result<ReplyBody, ReplyError> },
    /// `session/update` `agent_message_chunk` text.
    AgentChunk { session_id: String, text: String },
    /// `session/request_permission`.
    PermissionRequested(ApprovalRequest),
    /// `_rf/connection` status.
    Connection(ConnectionStatus),
    /// `_rf/codex/login/ended` or `_rf/claude/login/ended`. `ok` is a sign-in, never a ready
    /// connection.
    LoginEnded { provider: Provider, attempt: AttemptId, ok: bool, code: Option<String> },
    /// r3 §3.1/§5.3-9: the engine sent a deprecated `_rf/chatgpt/*` notification. The one
    /// expected handling: connection features off for this engine (protocol incompatible).
    ConnectionIncompatible,
    /// G4-C2: a Codex server request or notification the engine passed on.
    Codex(CodexEvent),
    /// The connection ended (child exit, framing failure, full backlog, write error). No further
    /// writes are possible on this generation.
    Stopped(EngineStop),
}

/// A successful reply, typed by the client from the request it sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyBody {
    Initialized,
    SessionCreated {
        session_id: String,
    },
    PromptFinished {
        stop_reason: StopReason,
    },
    /// `_rf/session/close` answered.
    SessionClosed,
    /// `_rf/session/list`.
    Sessions(Vec<SessionInfo>),
    /// `_rf/workspace/open` or `_rf/workspace/refresh` answered (G4-B).
    WorkspaceOpened(WorkspaceInfo),
    /// `_rf/listConnections` (G4-C).
    Connections {
        kinds: Vec<KindInfo>,
        active: ConnectionStatus,
    },
    /// `_rf/connection/capabilities` v2.
    Capabilities(Vec<KindCapability>),
    /// `_rf/connection/capabilities` answered a version this app does not speak (v1 or unknown):
    /// connection features off, no fallback (r3 §3.1).
    CapabilitiesIncompatible,
    /// `_rf/codex/status`: only `true/chatgpt` or `false/none` reach the state (r3 §3.3-5).
    CodexStatus {
        signed_in: bool,
    },
    /// `_rf/setConnection` or `_rf/disconnect`: the Status after it.
    ConnectionChanged(ConnectionStatus),
    /// `_rf/login` accepted this attempt.
    LoginStarted {
        attempt: AttemptId,
    },
    /// `_rf/codex/login/cancel` or `_rf/claude/login/cancel` answered `{}`.
    LoginCancelled,
    /// G4-C2: `_rf/codex/consent/get` or `/set`: the engine's tuple and whether it is accepted.
    CodexConsent {
        tuple: ConsentTuple,
        accepted: bool,
    },
    /// G4-C2: `_rf/codex/respond` or `/dismiss` answered `{key, delivery: "queued"}`.
    CodexDelivery {
        key: CodexKey,
    },
}

/// One engine session as `_rf/session/list` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub session_id: String,
    /// Unix epoch ms.
    pub created_ms: u64,
    pub activity: SessionActivity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionActivity {
    Idle,
    Running,
    AwaitingPermission,
}

/// JSON-RPC error codes the engine uses for sessions (FORGE2 G4 wire, `data.code` alongside).
pub mod error_code {
    /// `session_limit`: the engine holds its maximum number of sessions (32).
    pub const SESSION_LIMIT: i64 = -32003;
    /// `session_not_found` (with "Invalid params").
    pub const SESSION_NOT_FOUND: i64 = -32602;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    Cancelled,
    MaxTokens,
    Refusal,
    Other(String),
}

/// A failed reply (RFEngineKit `ConnectionError` for one request).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyError {
    /// JSON-RPC `error` from the engine.
    Remote {
        code: i64,
        message: String,
    },
    Timeout,
    /// The connection closed before the reply.
    Closed,
    /// A workspace error the engine named in `error.data.code` (G4-B §5).
    Workspace(WorkspaceError),
    /// A connection request was refused (G4-C §3.1): the JSON-RPC code and `error.data.code` when
    /// it was a code token. The engine's message is not kept.
    Connection {
        code: i64,
        data: Option<String>,
    },
}

/// Why a connection ended (RFEngineKit `ConnectionError` closing reasons).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineStop {
    /// The child exited; `None` when it ended by a signal.
    Exited {
        code: Option<i32>,
    },
    /// A line was not valid UTF-8 / JSON-RPC (fail-closed).
    ProtocolViolation,
    /// A line passed the 8 MiB cap.
    LineTooLong,
    /// A bounded queue overflowed.
    BacklogFull,
    WriteFailed,
    /// The client killed it (shutdown timeout).
    Killed,
    /// The child could not be started (missing or invalid helper, spawn error). Reported by the
    /// app's worker bridge, never by a running client (G2-A).
    SpawnFailed,
}
