//! G4-B: the one open folder (ARCH G4-B §1-§5).
//!
//! A folder is its canonical UTF-8 path plus the identity the app worker read from it. The state
//! never touches the disk: the app validates a chosen folder, the engine binds it, and the state
//! only compares what both report. Nothing here is proof of permission; the engine decides.

/// `(dev, ino, birthSec, birthNsec)` of a folder (§2). The first three are canonical decimal
/// strings of non-negative integers, kept as text so no width is lost; `birth_nsec` is 0..1e9.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FolderIdentity {
    pub dev: String,
    pub ino: String,
    pub birth_sec: String,
    pub birth_nsec: u32,
}

/// Largest `birthNsec`.
pub const BIRTH_NSEC_MAX: u32 = 999_999_999;
/// Longest folder path in bytes (§2: 1..4096 B).
pub const PATH_MAX_BYTES: usize = 4096;

impl FolderIdentity {
    /// Canonical decimal: digits only, no sign, no leading zero (except `0` itself), ≤ 20 digits
    /// (u64). The wire and the files accept nothing else.
    pub fn is_decimal(text: &str) -> bool {
        !text.is_empty()
            && text.len() <= 20
            && text.bytes().all(|b| b.is_ascii_digit())
            && (text == "0" || !text.starts_with('0'))
            && text.parse::<u64>().is_ok()
    }

    pub fn is_valid(&self) -> bool {
        Self::is_decimal(&self.dev)
            && Self::is_decimal(&self.ino)
            && Self::is_decimal(&self.birth_sec)
            && self.birth_nsec <= BIRTH_NSEC_MAX
    }
}

/// A folder the user chose: canonical absolute path and identity. Equal only when both match.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Folder {
    pub path: String,
    pub identity: FolderIdentity,
}

impl Folder {
    /// Absolute, 1..4096 bytes, no NUL or control characters, valid identity. The path text is
    /// otherwise kept exactly as given (no lossy conversion, no normalisation).
    pub fn is_valid(&self) -> bool {
        self.path.starts_with('/')
            && !self.path.is_empty()
            && self.path.len() <= PATH_MAX_BYTES
            && !self.path.chars().any(char::is_control)
            && self.identity.is_valid()
    }

    /// The last path component, for the folder chip ("/" has none).
    pub fn name(&self) -> Option<&str> {
        self.path.rsplit('/').find(|part| !part.is_empty())
    }
}

/// What `_rf/workspace/open` and `_rf/workspace/refresh` return: the bound root and its branch.
/// The branch is a hint for the chip only; it is never saved nor part of any binding (§3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceInfo {
    pub folder: Folder,
    pub branch: Option<String>,
}

/// One open of one folder. Every folder switch takes the next value; together with the engine
/// [`crate::Generation`] it keys everything the run produced (§5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FolderRunId(pub u64);

/// The `error.data.code` values of the workspace methods (§5). Unknown codes stay
/// [`crate::ReplyError::Remote`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkspaceError {
    Forbidden,
    Missing,
    Changed,
    NotBound,
    PathInvalid,
    PathOutside,
    PathSymlink,
    PathHardlink,
    PathProtected,
    PathRace,
    /// `-32603`: access denied, identity or local file system not provable, other I/O.
    Unavailable,
}

impl WorkspaceError {
    pub const ALL: [WorkspaceError; 11] = [
        Self::Forbidden,
        Self::Missing,
        Self::Changed,
        Self::NotBound,
        Self::PathInvalid,
        Self::PathOutside,
        Self::PathSymlink,
        Self::PathHardlink,
        Self::PathProtected,
        Self::PathRace,
        Self::Unavailable,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Forbidden => "workspace_forbidden",
            Self::Missing => "workspace_missing",
            Self::Changed => "workspace_changed",
            Self::NotBound => "workspace_not_bound",
            Self::PathInvalid => "path_invalid",
            Self::PathOutside => "path_outside",
            Self::PathSymlink => "path_symlink",
            Self::PathHardlink => "path_hardlink",
            Self::PathProtected => "path_protected",
            Self::PathRace => "path_race",
            Self::Unavailable => "workspace_unavailable",
        }
    }

    /// About the open folder itself, not one path inside it: after it the folder is not the
    /// chosen one any more (G4B-H2). `path_*` codes only fail the one action.
    pub fn is_root(self) -> bool {
        matches!(self, Self::Forbidden | Self::Missing | Self::Changed | Self::NotBound | Self::Unavailable)
    }

    /// The JSON-RPC code this `data.code` must come with: `-32603` for `workspace_unavailable`,
    /// `-32602` for the rest.
    pub fn rpc_code(self) -> i64 {
        match self {
            Self::Unavailable => -32603,
            _ => -32602,
        }
    }

    /// Only the exact (code, data.code) pairs of §5.
    pub fn from_wire(rpc_code: i64, data_code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.code() == data_code && e.rpc_code() == rpc_code)
    }
}

/// Where the open folder is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderStatus {
    /// The engine is starting in it; not usable yet.
    Binding,
    /// The engine bound it and it matched the app's snapshot.
    Bound,
    /// It failed a bind or a check: moved, replaced, deleted, refused. Only a new ⌘O choice
    /// continues (§2); nothing falls back to another folder.
    Lost(WorkspaceError),
}

/// The folder the app works in now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveFolder {
    pub run: FolderRunId,
    pub folder: Folder,
    /// As the engine reported it; `None` hides the branch chip.
    pub branch: Option<String>,
    pub status: FolderStatus,
}

/// Why the active conversation cannot send now (folder rules only; the engine phase is separate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendBlock {
    /// No folder is open (first screen).
    NoFolder,
    /// The conversation belongs to another folder, or its folder is not open.
    ChooseFolder,
    /// The open folder (or this conversation's folder) is no longer the one that was chosen.
    FolderChanged,
    /// A conversation saved before folders (or without one): it may continue here only after
    /// "Continue this conversation in this folder".
    NeedsBinding,
    /// The open folder is being checked again.
    Checking,
}
