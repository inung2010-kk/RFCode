use std::fmt;
use std::io;

/// Errors raised while creating or writing to the client. Message text never includes a prompt,
/// key, engine path from the environment, or raw wire bytes (GUARD3 F7).
#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    InvalidHelper(String),
    WrongGeneration,
    WriterClosed,
    WriterFull,
    TimerClosed,
    Encode(String),
    NotSpawned,
    /// The folder of a workspace command is not this engine's start folder, or the start folder is
    /// not valid UTF-8 (G4-B: the engine is never moved to another root).
    FolderMismatch,
    /// Codex has no in-app sign-in (C1 r8: the user runs `codex login` in Terminal). A Codex
    /// login or login cancel is refused here and never written to the engine.
    NoCodexSignIn,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "engine I/O failed: {error}"),
            Self::InvalidHelper(reason) => write!(f, "engine helper is invalid: {reason}"),
            Self::WrongGeneration => f.write_str("command belongs to another engine generation"),
            Self::WriterClosed => f.write_str("engine writer is closed"),
            Self::WriterFull => f.write_str("engine writer queue is full"),
            Self::TimerClosed => f.write_str("engine request timer is closed"),
            Self::Encode(reason) => write!(f, "could not encode a JSON-RPC message: {reason}"),
            Self::NotSpawned => f.write_str("engine client is not running"),
            Self::FolderMismatch => f.write_str("workspace folder is not this engine's start folder"),
            Self::NoCodexSignIn => f.write_str("Codex has no in-app sign-in"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
