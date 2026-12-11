//! Engine child transport for RF Code.
//!
//! One `EngineClient` owns one engine run: one child, one stdout reader, one writer, one parser and
//! one timer. The UI only sees the bounded typed event receiver; commands are the state crate's
//! [`rf_code_state::Command`] values. No GPUI type, no async runtime and no credential API appears
//! here (ADR 0007 §3.3).

mod client;
mod codex;
mod connection;
mod error;
mod event;
mod framing;
mod jsonrpc;
mod limits;
mod pending;
mod process;
mod timer;
mod writer;

pub use client::{EngineClient, ShutdownReport};
pub use error::ClientError;
pub use event::{ActivitySnapshot, EventReceiver, input_bytes};
pub use framing::{FrameError, LineFramer, LineQueue, QueueError, QueueStats};
pub use jsonrpc::{Incoming, JsonRpcError, WireId};
pub use limits::EngineLimits;
pub use process::{EngineConfig, bundled_helper_path};
pub use writer::{WriteQueue, WriteStats};

pub use rf_code_state::{
    ApprovalRequest, Command, Decision, EngineEvent, EnginePhase, EngineStop, Generation, Input, OpId, OptionKind,
    PermissionOption, PermissionOutcome, ReplyBody, ReplyError, RequestId, StopReason,
};
