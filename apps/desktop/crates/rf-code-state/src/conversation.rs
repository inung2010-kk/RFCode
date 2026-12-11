use crate::folder::Folder;
use crate::ids::{ConvId, OpId};
use crate::state::{Message, Turn};

/// Longest title kept, in chars; the view adds the ellipsis by grapheme.
pub const TITLE_MAX_CHARS: usize = 120;

/// A conversation's engine session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    /// None in this engine run (never opened, closed to make room, or the engine restarted).
    None,
    /// `session/new` sent.
    Opening {
        op: OpId,
    },
    Open(String),
}

/// One conversation: its transcript, draft, and (while the engine runs) its session and turn.
#[derive(Clone, Debug)]
pub struct Conversation {
    pub(crate) id: ConvId,
    pub(crate) created_ms: u64,
    pub(crate) updated_ms: u64,
    pub(crate) title: Option<String>,
    pub(crate) session: Session,
    pub(crate) turn: Option<Turn>,
    pub(crate) draft: String,
    pub(crate) messages: Vec<Message>,
    /// The messages are in memory. A conversation restored from disk has only its title and times
    /// until it is opened.
    pub(crate) loaded: bool,
    /// Its saved file could not be read: shown, never sent to nor saved over.
    pub(crate) unreadable: bool,
    /// Earlier messages exist that the next session never saw (restored, or its session closed):
    /// the next prompt shows that once.
    pub(crate) carried: bool,
    /// Changed since it was last handed out for saving.
    pub(crate) dirty: bool,
    /// Last time it was the active conversation (an ordering tick, not a clock).
    pub(crate) used: u64,
    /// The folder it belongs to (G4-B): set when it is created with a folder open or at its first
    /// question, then kept. Saved with it; `None` for conversations saved before folders.
    pub(crate) workspace: Option<Folder>,
}

impl Conversation {
    pub(crate) fn new(id: ConvId, now_ms: u64) -> Self {
        Self {
            id,
            created_ms: now_ms,
            updated_ms: now_ms,
            title: None,
            session: Session::None,
            turn: None,
            draft: String::new(),
            messages: Vec::new(),
            loaded: true,
            unreadable: false,
            carried: false,
            dirty: false,
            used: 0,
            workspace: None,
        }
    }

    pub(crate) fn restored(meta: StoredMeta) -> Self {
        Self {
            created_ms: meta.created_ms,
            updated_ms: meta.updated_ms,
            title: Some(meta.title),
            loaded: false,
            carried: true,
            ..Self::new(meta.id, meta.created_ms)
        }
    }

    pub fn id(&self) -> ConvId {
        self.id
    }

    pub fn created_ms(&self) -> u64 {
        self.created_ms
    }

    /// When the user last sent a message in it (or when it was created).
    pub fn updated_ms(&self) -> u64 {
        self.updated_ms
    }

    /// The start of its first question; `None` until one was sent.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn session_id(&self) -> Option<&str> {
        match &self.session {
            Session::Open(id) => Some(id),
            _ => None,
        }
    }

    pub fn turn(&self) -> Option<&Turn> {
        self.turn.as_ref()
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The folder it belongs to, if any.
    pub fn workspace(&self) -> Option<&Folder> {
        self.workspace.as_ref()
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn is_unreadable(&self) -> bool {
        self.unreadable
    }

    /// Nothing was asked in it yet (a new conversation).
    pub fn is_blank(&self) -> bool {
        self.loaded && self.messages.is_empty() && self.title.is_none()
    }

    /// Something worth a file: at least one question.
    pub(crate) fn has_question(&self) -> bool {
        self.messages.iter().any(|m| matches!(m, Message::User { .. }))
    }
}

/// A saved conversation as the list first sees it: title and times only (its messages are read
/// when it is opened).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMeta {
    pub id: ConvId,
    pub title: String,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// The title for a first question: its first non-blank line, at most [`TITLE_MAX_CHARS`] chars.
pub fn title_of(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(TITLE_MAX_CHARS).collect())
}
