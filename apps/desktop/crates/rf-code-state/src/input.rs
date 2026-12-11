use crate::approval::{ApprovalRequest, Decision};
use crate::connection::ConnectionStatus;
use crate::conversation::StoredMeta;
use crate::ids::{ConvId, Generation, OpId, RequestId};
use crate::state::Message;

/// Everything that can change the state. UI inputs carry no generation; engine inputs always do,
/// and are ignored when it is not the current one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// Start the first engine. Ignored once one was started.
    StartEngine,
    /// Start a new engine run after a failure. Only from `Failed`.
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
    /// The saved conversations found at launch (titles and times only), any order.
    Restored(Vec<StoredMeta>),
    /// The messages of a saved conversation; `None` when its file could not be read.
    Loaded {
        id: ConvId,
        messages: Option<Vec<Message>>,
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
    /// Any window close path (close button, Cmd+W, Quit). Refuses, cancels, shuts down; final.
    WindowClosing,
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
