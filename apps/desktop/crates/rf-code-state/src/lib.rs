//! Pure state for the RF Code desktop app (ADR 0007 §3.3).
//!
//! The UI and the engine client feed [`Input`]s into [`AppState::reduce`], which updates the state
//! and returns the [`Command`]s the client must carry out, in order. Nothing here touches I/O, time,
//! threads or GPUI, so every rule is proven by plain unit tests.
//!
//! The input enum is this crate's own: `rf-engine-client` (G1-B) maps wire messages onto it. This
//! crate never sees JSON-RPC ids, raw lines or process handles.
//!
//! What the state guarantees (GUARD3 G0 F2·F5, ADR 0007 §3.3, RFEngineKit `JSONRPCConnection`):
//! - An approval exists only inside a running, not-cancelling turn; it lives in [`Turn`], so it is
//!   dropped with the turn by construction.
//! - Each engine request id is answered at most once per engine generation; a repeated id is
//!   refused at once and never shown.
//! - Allow is sent only as the engine's own `allow_once` option id. Nothing else is ever chosen as
//!   an allow: no default, no `allow_always`, no invented id.
//! - An unanswered approval that goes away (turn ended, turn error, stop, window closing) is
//!   answered with a refusal while the connection still exists.
//! - The approval request is kept exactly as the client gave it (`raw_params`, options, target,
//!   hash); the reducer never rebuilds it.
//! - Inputs from an older engine generation change nothing.
//!
//! G4-A: the app holds many conversations. Each has its own engine session and turn; replies are
//! matched by operation, chunks and approvals by session id, so a conversation never receives
//! another one's text or approval. Saving, loading and deleting files are commands for the app;
//! the state never touches the disk or the clock (times arrive in inputs).
//!
//! G4-B: one open folder and one engine at a time. The engine starts only after a folder was
//! chosen; its cwd is that folder and nothing is sent before `_rf/workspace/open` matched the app's
//! snapshot. A conversation keeps the folder it was asked in; elsewhere it can be read, not sent.
//! A folder switch refuses, cancels, saves, waits for the old engine to be gone, then starts the
//! new one; inputs of the old generation are stale.

mod approval;
mod codex;
mod connection;
mod conversation;
mod folder;
mod ids;
mod input;
mod state;

pub use approval::{ApprovalRequest, Decision, OptionKind, PermissionOption, PermissionOutcome, choose_outcome};
pub use codex::{
    ANSWER_TIMEOUT_MS, CONSENT_SHA256, CONSENT_TEXT, CONSENT_VERSION, CONTRACT_SHA256, CodexAsk, CodexChoice,
    CodexConsent, CodexEvent, CodexEventKind, CodexItem, CodexItemKind, CodexNote, CodexRequest, CodexResponse,
    CommandAsk, CommandDecision, CommandKind, ConsentTuple, Contradiction, EXACT_CLI_VERSION, ExecAmendment, FileAsk,
    FileDecision, McpAction, McpAsk, McpMeta, McpMode, NOTE_MAX_BYTES, NetworkAmendment, PENDING_MAX, PermissionsAsk,
    STALL_ABORT_MS, STALL_NOTICE_MS, TRUNCATED, Unsupported, clip, is_sha256_hex, url_host,
};
pub use connection::{
    AttemptId, CODEX_CODES, COMMON_CODES, Capabilities, CodexAuth, ConnectTarget, ConnectionAction, ConnectionBlock,
    ConnectionFailure, ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, ExecutionPolicy,
    KindCapability, KindInfo, LABEL_MAX_BYTES, Provider, is_code_token, is_known_code, is_label,
};
pub use conversation::{Conversation, Session, StoredMeta, TITLE_MAX_CHARS, title_of};
pub use folder::{
    ActiveFolder, BIRTH_NSEC_MAX, Folder, FolderIdentity, FolderRunId, FolderStatus, PATH_MAX_BYTES, SendBlock,
    WorkspaceError, WorkspaceInfo,
};
pub use ids::{ConvId, Generation, OpId, RequestId};
pub use input::{
    EngineEvent, EngineStop, Input, ReplyBody, ReplyError, SessionActivity, SessionInfo, StopReason, error_code,
};
pub use state::{
    AppState, CodexPending, CodexRefusal, CodexTurn, Command, EnginePhase, Failure, HandshakeStep, Message, Notice,
    SESSION_CAP, Turn,
};
