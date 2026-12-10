use crate::approval::{ApprovalRequest, Decision};
use crate::connection::ConnectionStatus;
use crate::ids::{Generation, OpId, RequestId};

/// Everything that can change the state. UI inputs carry no generation; engine inputs always do,
/// and are ignored when it is not the current one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// Start the first engine. Ignored once one was started.
    StartEngine,
    /// Start a new engine run after a failure. Only from `Failed`.
    RestartEngine,
    SetDraft(String),
    /// Send the draft as a prompt.
    Submit,
    /// Stop Response: refuse a waiting approval and ask the engine to cancel the turn.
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
    SessionCreated { session_id: String },
    PromptFinished { stop_reason: StopReason },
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
