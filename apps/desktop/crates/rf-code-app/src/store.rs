//! Conversation files (G4-A §1-2). One JSON file per conversation in
//! `~/Library/Application Support/RF Code/conversations/`: folder 0700, files 0600, each write to a
//! new temporary file, then fsync and an atomic rename, then fsync of the folder.
//!
//! Only text and times are written: the user's questions, the answers, the turn-end notices and
//! the title. No session id, engine id, error text, connection detail, token, key or working
//! folder ever reaches a file.
//!
//! Launch reads titles and times only: the first [`META_PEEK`] bytes of each file, up to its
//! `"messages"` key (written last). A conversation's messages are read when it is opened. A file
//! that cannot be read is skipped and counted, never changed or deleted. Over a cap (200 files,
//! 50 MB, 5 MB a file) the write is refused and the user is told; nothing is deleted on its own.
//!
//! [`Store`] is plain blocking file code with no GPUI in it; [`StoreWorker`] runs it on its own
//! thread so the window never waits on the disk.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rf_code_state::{ConvId, Conversation, Message, Notice, StopReason, StoredMeta, TITLE_MAX_CHARS};
use serde_json::{Value, json};

/// Most conversation files kept.
pub const COUNT_MAX: usize = 200;
/// Most bytes in all conversation files together.
pub const TOTAL_MAX: u64 = 50 * 1024 * 1024;
/// Largest conversation file written or read.
pub const FILE_MAX: u64 = 5 * 1024 * 1024;
/// Bytes read from each file at launch for its title and times.
pub const META_PEEK: usize = 4096;
const VERSION: u64 = 1;
/// App settings, next to the conversation folder.
const SETTINGS_FILE: &str = "settings.json";
const SETTINGS_MAX: u64 = 4096;
const MESSAGES_KEY: &[u8] = b",\"messages\":";

/// Which cap a write would pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    Count,
    Total,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// Not written: it would pass this cap.
    Full(Cap),
    /// The disk refused (message for the user; never contains conversation text).
    Io(String),
}

/// Files and bytes on disk now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub count: usize,
    pub bytes: u64,
}

impl Usage {
    /// The caps already reached (a new conversation cannot be saved past them).
    pub fn full(&self) -> Option<Cap> {
        if self.count >= COUNT_MAX {
            Some(Cap::Count)
        } else if self.bytes >= TOTAL_MAX {
            Some(Cap::Total)
        } else {
            None
        }
    }
}

/// What launch found.
#[derive(Debug, Default)]
pub struct Listing {
    pub metas: Vec<StoredMeta>,
    /// Files that are not readable conversations (skipped, left as they are).
    pub unreadable: usize,
    pub usage: Usage,
}

/// The conversation folder.
#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    /// Bytes of each conversation file on disk, by id (all of them, readable or not).
    sizes: HashMap<u64, u64>,
    scanned: bool,
    temp_seq: u64,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, sizes: HashMap::new(), scanned: false, temp_seq: 0 }
    }

    /// `~/Library/Application Support/RF Code`: conversations and settings live under it.
    pub fn data_root() -> Option<PathBuf> {
        let home = std::env::home_dir().filter(|h| h.is_absolute())?;
        Some(home.join("Library/Application Support/RF Code"))
    }

    /// The conversation folder under a data root.
    pub fn in_root(root: &Path) -> Self {
        Self::new(root.join("conversations"))
    }

    pub fn usage(&self) -> Usage {
        Usage { count: self.sizes.len(), bytes: self.sizes.values().fold(0, |sum, size| sum.saturating_add(*size)) }
    }

    /// Titles and times of every readable conversation file. A missing folder is an empty list.
    pub fn list(&mut self) -> Listing {
        let mut listing = Listing::default();
        self.sizes.clear();
        self.scanned = true;
        let Ok(entries) = fs::read_dir(&self.dir) else { return listing };
        for entry in entries.flatten() {
            let Some(id) = file_id(&entry.file_name()) else { continue };
            // Not followed: a link or folder with a conversation name is not ours to read.
            let Ok(meta) = fs::symlink_metadata(entry.path()) else { continue };
            if !meta.is_file() {
                listing.unreadable += 1;
                continue;
            }
            self.sizes.insert(id, meta.len());
            match read_meta(&entry.path(), id) {
                Some(stored) => listing.metas.push(stored),
                None => listing.unreadable += 1,
            }
        }
        listing.usage = self.usage();
        listing
    }

    /// The messages of one conversation; `None` when its file is missing, too large or not a
    /// conversation file.
    pub fn load(&self, id: ConvId) -> Option<Vec<Message>> {
        let bytes = read_bounded(&self.path(id.0), FILE_MAX)?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        header_of(&value, id.0)?;
        value.get("messages")?.as_array()?.iter().map(message_of).collect::<Option<Vec<_>>>()
    }

    /// Write one conversation file (bytes from [`encode`]), unless that passes a cap.
    pub fn save(&mut self, id: ConvId, bytes: &[u8]) -> Result<Usage, SaveError> {
        if !self.scanned {
            self.list();
        }
        let new = bytes.len() as u64;
        if new > FILE_MAX {
            return Err(SaveError::Full(Cap::File));
        }
        let old = self.sizes.get(&id.0).copied();
        if old.is_none() && self.sizes.len() >= COUNT_MAX {
            return Err(SaveError::Full(Cap::Count));
        }
        let others: u64 = self.usage().bytes.saturating_sub(old.unwrap_or(0));
        if others.saturating_add(new) > TOTAL_MAX {
            return Err(SaveError::Full(Cap::Total));
        }
        self.write_atomic(id.0, bytes).map_err(|e| SaveError::Io(io_text(&e)))?;
        self.sizes.insert(id.0, new);
        Ok(self.usage())
    }

    pub fn delete(&mut self, id: ConvId) -> Result<Usage, String> {
        match fs::remove_file(self.path(id.0)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_text(&e)),
        }
        self.sizes.remove(&id.0);
        Ok(self.usage())
    }

    /// Delete every conversation file and left-over temporary file of ours; nothing else in the
    /// folder is touched.
    pub fn delete_all(&mut self) -> Result<Usage, String> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.sizes.clear();
                return Ok(self.usage());
            }
            Err(e) => return Err(io_text(&e)),
        };
        let mut failed = None;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if file_id(&name).is_none() && !is_temp(&name) {
                continue;
            }
            if fs::symlink_metadata(entry.path()).is_ok_and(|m| !m.is_file() && !m.file_type().is_symlink()) {
                continue;
            }
            if let Err(e) = fs::remove_file(entry.path()) {
                failed.get_or_insert(io_text(&e));
            } else if let Some(id) = file_id(&name) {
                self.sizes.remove(&id);
            }
        }
        failed.map_or(Ok(self.usage()), Err)
    }

    fn path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn ensure_dir(&self) -> io::Result<()> {
        if let Some(parent) = self.dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.create(&self.dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = fs::symlink_metadata(&self.dir)?;
        if !meta.is_dir() {
            return Err(io::Error::other("the conversation folder is not a folder"));
        }
        #[cfg(unix)]
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    fn write_atomic(&mut self, id: u64, bytes: &[u8]) -> io::Result<()> {
        self.ensure_dir()?;
        self.temp_seq += 1;
        let temp = format!(".{id}.{}.{}.tmp", std::process::id(), self.temp_seq);
        write_file(&self.dir, &format!("{id}.json"), &temp, bytes)
    }

    /// Write the settings file (bytes from [`Settings::encode`]) next to the conversation folder.
    pub fn save_settings(&mut self, bytes: &[u8]) -> io::Result<()> {
        let root = self.dir.parent().ok_or_else(|| io::Error::other("no data folder"))?.to_path_buf();
        fs::create_dir_all(&root)?;
        self.temp_seq += 1;
        let temp = format!(".settings.{}.{}.tmp", std::process::id(), self.temp_seq);
        write_file(&root, SETTINGS_FILE, &temp, bytes)
    }
}

/// New temporary file (0600, never an existing one) → write → fsync → rename over `name` → fsync
/// of the folder. The temporary file is removed if any step fails.
fn write_file(dir: &Path, name: &str, temp: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = dir.join(temp);
    let written = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, dir.join(name))?;
        // The rename itself is durable once the folder is synced.
        File::open(dir)?.sync_all()
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// App settings (G4-A: the translucent-window choice only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub translucent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { translucent: true }
    }
}

impl Settings {
    /// The saved settings under a data root; defaults when there is no file or it cannot be read.
    /// One small read before the window opens.
    pub fn read(root: &Path) -> Self {
        let Some(bytes) = read_bounded(&root.join(SETTINGS_FILE), SETTINGS_MAX) else { return Self::default() };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else { return Self::default() };
        Self { translucent: value.get("translucent").and_then(Value::as_bool).unwrap_or(true) }
    }

    pub fn encode(&self) -> Vec<u8> {
        format!("{{\"version\":{VERSION},\"translucent\":{}}}\n", self.translucent).into_bytes()
    }
}

/// The file bytes for a conversation: header first, `"messages"` last, so launch reads only the
/// start. Errors in the transcript are stored as their kind, never their text.
pub fn encode(conversation: &Conversation) -> Vec<u8> {
    let title = conversation.title().unwrap_or_default();
    let messages: Vec<Value> = conversation.messages().iter().filter_map(stored_message).collect();
    // Hand-ordered top level (serde_json's map sorts keys); each value is serde_json-encoded.
    let mut out = format!(
        "{{\"version\":{VERSION},\"id\":{},\"title\":{},\"created_ms\":{},\"updated_ms\":{},\"messages\":",
        conversation.id().0,
        Value::from(title),
        conversation.created_ms(),
        conversation.updated_ms(),
    )
    .into_bytes();
    // A Vec of Values always encodes.
    out.extend(serde_json::to_vec(&messages).unwrap_or_else(|_| b"[]".to_vec()));
    out.push(b'}');
    out
}

fn stored_message(message: &Message) -> Option<Value> {
    Some(match message {
        Message::User { text, .. } => json!({"role": "user", "text": text}),
        Message::Agent { text, .. } => json!({"role": "agent", "text": text}),
        Message::Notice(notice) => json!({"notice": notice_kind(notice)?}),
    })
}

/// Notices that describe the conversation are kept; ones about this run of the app are not.
fn notice_kind(notice: &Notice) -> Option<&'static str> {
    Some(match notice {
        Notice::TurnCancelled => "cancelled",
        Notice::TurnStopped(StopReason::MaxTokens) => "stopped_max_tokens",
        Notice::TurnStopped(StopReason::Refusal) => "stopped_refusal",
        Notice::TurnStopped(_) => "stopped_other",
        Notice::TurnFailed(_) | Notice::RequestFailed => "failed",
        Notice::ContextNotCarried => "not_carried",
        Notice::EngineFailed(_) | Notice::SessionLimit | Notice::SessionFailed(_) | Notice::Unreadable => {
            return None;
        }
    })
}

fn message_of(value: &Value) -> Option<Message> {
    if let Some(kind) = value.get("notice") {
        let notice = match kind.as_str()? {
            "cancelled" => Notice::TurnCancelled,
            "stopped_max_tokens" => Notice::TurnStopped(StopReason::MaxTokens),
            "stopped_refusal" => Notice::TurnStopped(StopReason::Refusal),
            "stopped_other" => Notice::TurnStopped(StopReason::EndTurn),
            "failed" => Notice::RequestFailed,
            "not_carried" => Notice::ContextNotCarried,
            _ => return None,
        };
        return Some(Message::Notice(notice));
    }
    let text = value.get("text")?.as_str()?.to_owned();
    match value.get("role")?.as_str()? {
        "user" => Some(Message::User { turn: 0, text }),
        "agent" => Some(Message::Agent { turn: 0, text }),
        _ => None,
    }
}

/// `{id}.json` with a decimal id.
fn file_id(name: &std::ffi::OsStr) -> Option<u64> {
    let digits = name.to_str()?.strip_suffix(".json")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }
    digits.parse().ok()
}

fn is_temp(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with('.') && n.ends_with(".tmp"))
}

fn read_meta(path: &Path, id: u64) -> Option<StoredMeta> {
    let mut file = open_regular(path)?;
    let mut head = Vec::with_capacity(META_PEEK);
    Read::take(&mut file, META_PEEK as u64).read_to_end(&mut head).ok()?;
    if let Some(at) = head.windows(MESSAGES_KEY.len()).position(|w| w == MESSAGES_KEY) {
        let mut prefix = head[..at].to_vec();
        prefix.push(b'}');
        if let Some(meta) = serde_json::from_slice::<Value>(&prefix).ok().and_then(|v| header_of(&v, id)) {
            return Some(meta);
        }
    }
    // Not our layout (edited by hand, or a long header): read it whole, within the file cap.
    let bytes = read_bounded(path, FILE_MAX)?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.get("messages")?.as_array()?;
    header_of(&value, id)
}

fn header_of(value: &Value, id: u64) -> Option<StoredMeta> {
    if value.get("version")?.as_u64()? != VERSION || value.get("id")?.as_u64()? != id {
        return None;
    }
    let title: String = value.get("title")?.as_str()?.chars().take(TITLE_MAX_CHARS).collect();
    Some(StoredMeta {
        id: ConvId(id),
        title,
        created_ms: value.get("created_ms")?.as_u64()?,
        updated_ms: value.get("updated_ms")?.as_u64()?,
    })
}

/// `open(2)` flag that refuses a symbolic link as the last path part (Darwin `<fcntl.h>`).
/// Written here because `libc` is not a dependency of this crate.
#[cfg(any(target_os = "macos", target_os = "ios"))]
const O_NOFOLLOW: i32 = 0x0100;

/// Open `path` for reading only if it is a regular file and not a symbolic link.
/// The link check happens twice: on the path before opening (`lstat`), and on the open file,
/// which must be the same file (device and inode), so a link swapped in between is refused too.
/// On Apple systems the open itself also refuses a link (`O_NOFOLLOW`).
fn open_regular(path: &Path) -> Option<File> {
    let before = fs::symlink_metadata(path).ok()?;
    if !before.file_type().is_file() {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    options.custom_flags(O_NOFOLLOW);
    let file = options.open(path).ok()?;
    let after = file.metadata().ok()?;
    if !after.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return None;
        }
    }
    Some(file)
}

/// The whole file, if it is a regular file of at most `max` bytes (never through a link).
fn read_bounded(path: &Path, max: u64) -> Option<Vec<u8>> {
    let file = open_regular(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// The OS error kind only: paths and conversation text stay out of messages.
fn io_text(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "permission denied".into(),
        io::ErrorKind::StorageFull => "the disk is full".into(),
        io::ErrorKind::ReadOnlyFilesystem => "the disk is read-only".into(),
        other => format!("{other}"),
    }
}

// ── worker ───────────────────────────────────────────────────────────────────────────────────

/// A file job and where its answer goes.
pub enum Job {
    List(Sender<Listing>),
    Load(ConvId, Sender<Option<Vec<Message>>>),
    Save(ConvId, Vec<u8>, Sender<Result<Usage, SaveError>>),
    Delete(ConvId, Sender<Result<Usage, String>>),
    DeleteAll(Sender<Result<Usage, String>>),
    /// Settings bytes; a failure only means the choice is not kept for the next launch.
    SaveSettings(Vec<u8>),
}

/// One thread that does every file job in order, so a later save of a conversation always lands
/// after an earlier one. The thread sleeps in `recv` while there is nothing to do.
pub struct StoreWorker {
    jobs: Option<Sender<Job>>,
    done: Arc<Done>,
}

/// Set when the file thread has done its last job; any number of waiters, each with a limit.
#[derive(Default)]
pub struct Done {
    finished: Mutex<bool>,
    changed: Condvar,
}

impl Done {
    fn set(&self) {
        *self.finished.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    /// Wait up to `limit`; true when the thread finished.
    pub fn wait(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let mut finished = self.finished.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*finished {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            finished = match self.changed.wait_timeout(finished, left) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }
}

/// Sets [`Done`] when the thread ends, also by a panic in a job.
struct SetOnDrop(Arc<Done>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.set();
    }
}

impl StoreWorker {
    pub fn start(store: Store) -> io::Result<Self> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let done = Arc::new(Done::default());
        let finished = SetOnDrop(Arc::clone(&done));
        std::thread::Builder::new().name("rf-store".into()).spawn(move || {
            let _finished = finished;
            let mut store = store;
            while let Ok(job) = inbox.recv() {
                match job {
                    Job::List(reply) => drop(reply.send(store.list())),
                    Job::Load(id, reply) => drop(reply.send(store.load(id))),
                    Job::Save(id, bytes, reply) => drop(reply.send(store.save(id, &bytes))),
                    Job::Delete(id, reply) => drop(reply.send(store.delete(id))),
                    Job::DeleteAll(reply) => drop(reply.send(store.delete_all())),
                    Job::SaveSettings(bytes) => drop(store.save_settings(&bytes)),
                }
            }
        })?;
        Ok(Self { jobs: Some(jobs), done })
    }

    /// Queue a job built around its reply sender; the receiver gets the answer.
    pub fn request<T>(&self, job: impl FnOnce(Sender<T>) -> Job) -> Receiver<T> {
        let (reply, answer) = mpsc::channel();
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job(reply));
        }
        answer
    }

    /// Queue a job that has no answer.
    pub fn send(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }

    /// No more jobs: wait up to `limit` for the queued ones (the quit path's saves) to finish.
    pub fn finish(&mut self, limit: Duration) -> bool {
        self.close().wait(limit)
    }

    /// No more jobs; the queued ones still run. The returned handle waits for them (from any
    /// thread), and a later [`Self::finish`] waits too.
    pub fn close(&mut self) -> Arc<Done> {
        self.jobs.take();
        Arc::clone(&self.done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_code_state::{AppState, Input};

    /// A fresh folder under the system temp dir, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("rf-store-{tag}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn store(&self) -> Store {
            Store::new(self.0.join("conversations"))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A conversation with one question and answer, through the reducer.
    fn conversation(id: u64, question: &str, answer: &str) -> Conversation {
        use rf_code_state::{EngineEvent, ReplyBody};
        let mut state = AppState::at(id);
        let start = state.reduce(Input::StartEngine);
        let generation = state.generation();
        let op = |commands: &[rf_code_state::Command]| {
            commands
                .iter()
                .find_map(|c| match c {
                    rf_code_state::Command::Initialize { op, .. }
                    | rf_code_state::Command::NewSession { op, .. }
                    | rf_code_state::Command::Prompt { op, .. } => Some(*op),
                    _ => None,
                })
                .unwrap()
        };
        let reply = |state: &mut AppState, op, result| {
            state.reduce(Input::Engine { generation, event: EngineEvent::Reply { op, result } })
        };
        let open = reply(&mut state, op(&start), Ok(ReplyBody::Initialized));
        reply(&mut state, op(&open), Ok(ReplyBody::SessionCreated { session_id: "secret-session".into() }));
        state.reduce(Input::SetDraft(question.into()));
        let prompt = state.reduce(Input::Submit { now_ms: id + 5 });
        state.reduce(Input::Engine {
            generation,
            event: EngineEvent::AgentChunk { session_id: "secret-session".into(), text: answer.into() },
        });
        let error = rf_code_state::ReplyError::Remote { code: -1, message: "token sk-should-not-leak".into() };
        reply(&mut state, op(&prompt), Err(error));
        state.active().clone()
    }

    #[test]
    fn g4a_round_trip_keeps_text_and_times_only() {
        let dir = TempDir::new("round");
        let mut store = dir.store();
        let c = conversation(1_765_400_000_000, "How do I \"quote\"?\n두 번째 줄", "Like `this` ✓");
        let bytes = encode(&c);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("secret-session") && !text.contains("sk-should-not-leak"), "{text}");
        assert!(!text.contains(&std::env::temp_dir().to_string_lossy().to_string()));
        store.save(c.id(), &bytes).unwrap();

        let listing = dir.store().list();
        assert_eq!(listing.unreadable, 0);
        assert_eq!(
            listing.metas,
            vec![StoredMeta {
                id: c.id(),
                title: "How do I \"quote\"?".into(),
                created_ms: c.created_ms(),
                updated_ms: c.updated_ms()
            }]
        );
        assert_eq!(listing.usage, Usage { count: 1, bytes: bytes.len() as u64 });
        assert_eq!(
            store.load(c.id()).unwrap(),
            vec![
                Message::User { turn: 0, text: "How do I \"quote\"?\n두 번째 줄".into() },
                Message::Agent { turn: 0, text: "Like `this` ✓".into() },
                Message::Notice(Notice::RequestFailed),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn g4a_folder_0700_file_0600_and_no_temp_left() {
        let dir = TempDir::new("modes");
        let mut store = dir.store();
        let c = conversation(7, "q", "a");
        store.save(c.id(), &encode(&c)).unwrap();
        store.save(c.id(), &encode(&c)).unwrap();
        let folder = dir.0.join("conversations");
        assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(folder.join("7.json")).unwrap().permissions().mode() & 0o777, 0o600);
        let names: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("7.json")]);
    }

    #[cfg(unix)]
    #[test]
    fn g4a_load_refuses_symlink_file() {
        let dir = TempDir::new("link");
        let mut store = dir.store();
        // A valid conversation file outside the folder, and a link to it inside.
        let c = conversation(42, "outside", "file");
        let outside = dir.0.join("outside.json");
        fs::write(&outside, encode(&c)).unwrap();
        store.save(ConvId(1), &encode(&conversation(1, "q", "a"))).unwrap();
        let link = dir.0.join("conversations").join("42.json");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(read_bounded(&outside, FILE_MAX).is_some(), "the target itself is readable");

        assert_eq!(store.load(ConvId(42)), None);
        assert_eq!(read_bounded(&link, FILE_MAX), None);
        assert_eq!(read_meta(&link, 42), None);
        let listing = dir.store().list();
        assert!(listing.metas.iter().all(|m| m.id != ConvId(42)), "{:?}", listing.metas);

        // Settings: a linked settings file is read as defaults.
        let settings_target = dir.0.join("elsewhere.json");
        fs::write(&settings_target, b"{\"version\":1,\"translucent\":false}").unwrap();
        std::os::unix::fs::symlink(&settings_target, dir.0.join(SETTINGS_FILE)).unwrap();
        assert!(Settings::read(&dir.0).translucent, "a link is not followed");
        assert!(fs::metadata(&outside).is_ok() && fs::symlink_metadata(&link).is_ok(), "nothing removed");
    }

    #[test]
    fn g4a_launch_reads_only_the_header() {
        let dir = TempDir::new("peek");
        let mut store = dir.store();
        let long = "x".repeat(3 * 1024 * 1024);
        let c = conversation(9, "short title", &long);
        store.save(c.id(), &encode(&c)).unwrap();
        // The header parses from the first bytes even though the file is megabytes long: break
        // the tail and the listing still has the title, while opening it says unreadable.
        let path = dir.0.join("conversations/9.json");
        let mut bytes = fs::read(&path).unwrap();
        let n = bytes.len();
        bytes.truncate(n - 10);
        fs::write(&path, bytes).unwrap();
        let listing = dir.store().list();
        assert_eq!(listing.metas.len(), 1);
        assert_eq!(listing.metas[0].title, "short title");
        assert_eq!(dir.store().load(ConvId(9)), None);
    }

    #[test]
    fn g4a_corrupt_files_are_skipped_counted_and_kept() {
        let dir = TempDir::new("corrupt");
        let mut store = dir.store();
        let c = conversation(11, "good", "a");
        store.save(c.id(), &encode(&c)).unwrap();
        let folder = dir.0.join("conversations");
        fs::write(folder.join("12.json"), b"{not json").unwrap();
        fs::write(
            folder.join("13.json"),
            br#"{"version":1,"id":99,"title":"wrong id","created_ms":1,"updated_ms":1,"messages":[]}"#,
        )
        .unwrap();
        fs::write(
            folder.join("14.json"),
            br#"{"version":2,"id":14,"title":"future","created_ms":1,"updated_ms":1,"messages":[]}"#,
        )
        .unwrap();
        fs::write(folder.join("notes.txt"), b"not ours").unwrap();
        fs::write(folder.join("015.json"), b"{}").unwrap();
        let listing = dir.store().list();
        assert_eq!(listing.metas.iter().map(|m| m.id).collect::<Vec<_>>(), vec![ConvId(11)]);
        assert_eq!(listing.unreadable, 3);
        assert!(folder.join("12.json").exists() && folder.join("notes.txt").exists(), "never deleted");
        assert_eq!(listing.usage.count, 4, "unreadable files still use space");
    }

    #[test]
    fn g4a_hand_ordered_file_still_lists() {
        let dir = TempDir::new("order");
        let folder = dir.0.join("conversations");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("5.json"),
            br#"{"messages":[{"role":"user","text":"q"}],"updated_ms":6,"created_ms":5,"title":"t","id":5,"version":1}"#,
        )
        .unwrap();
        let mut store = dir.store();
        assert_eq!(store.list().metas.len(), 1);
        assert_eq!(store.load(ConvId(5)).unwrap(), vec![Message::User { turn: 0, text: "q".into() }]);
    }

    #[test]
    fn g4a_caps_refuse_the_write_and_delete_nothing() {
        let dir = TempDir::new("caps");
        let mut store = dir.store();
        let c = conversation(1, "q", "a");
        let bytes = encode(&c);
        for id in 1..=COUNT_MAX as u64 {
            store.save(ConvId(id), &bytes).unwrap();
        }
        assert_eq!(store.save(ConvId(999), &bytes), Err(SaveError::Full(Cap::Count)));
        // An existing conversation still saves at the count cap.
        assert!(store.save(ConvId(5), &bytes).is_ok());
        assert_eq!(store.usage().count, COUNT_MAX);
        assert_eq!(store.usage().full(), Some(Cap::Count));

        let too_big = vec![b' '; FILE_MAX as usize + 1];
        assert_eq!(store.save(ConvId(5), &too_big), Err(SaveError::Full(Cap::File)));

        let dir = TempDir::new("total");
        let mut store = dir.store();
        let big = vec![b' '; FILE_MAX as usize];
        for id in 1..=10 {
            store.save(ConvId(id), &big).unwrap();
        }
        assert_eq!(store.save(ConvId(11), &bytes), Err(SaveError::Full(Cap::Total)));
        assert_eq!(dir.store().list().usage.count, 10);
    }

    #[test]
    fn g4a1_sizes_saturate_instead_of_overflowing() {
        let dir = TempDir::new("saturate");
        let mut store = dir.store();
        store.scanned = true;
        store.sizes.insert(1, u64::MAX);
        store.sizes.insert(2, u64::MAX);
        assert_eq!(store.usage().bytes, u64::MAX);
        assert_eq!(store.save(ConvId(3), b"{}"), Err(SaveError::Full(Cap::Total)));
    }

    #[test]
    fn g4a_delete_one_and_all_touch_only_conversation_files() {
        let dir = TempDir::new("delete");
        let mut store = dir.store();
        let c = conversation(1, "q", "a");
        for id in 1..=3 {
            store.save(ConvId(id), &encode(&c)).unwrap();
        }
        let folder = dir.0.join("conversations");
        fs::write(folder.join("readme.txt"), b"keep").unwrap();
        fs::write(folder.join(".4.1.1.tmp"), b"partial").unwrap();
        assert_eq!(store.delete(ConvId(2)).unwrap().count, 2);
        assert_eq!(store.delete(ConvId(2)).unwrap().count, 2, "deleting twice is fine");
        assert_eq!(store.delete_all().unwrap(), Usage::default());
        let names: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("readme.txt")]);
    }

    #[test]
    fn g4a_missing_folder_is_an_empty_list() {
        let dir = TempDir::new("missing");
        let listing = dir.store().list();
        assert!(listing.metas.is_empty());
        assert_eq!(listing.unreadable, 0);
        assert!(!dir.0.join("conversations").exists(), "listing never creates the folder");
    }

    #[test]
    fn g4a_worker_keeps_order_and_finishes() {
        let dir = TempDir::new("worker");
        let mut worker = StoreWorker::start(dir.store()).unwrap();
        let c = conversation(3, "first", "a");
        let d = conversation(3, "second", "b");
        let first = worker.request(|r| Job::Save(c.id(), encode(&c), r));
        let second = worker.request(|r| Job::Save(d.id(), encode(&d), r));
        let listing = worker.request(Job::List);
        assert!(first.recv().unwrap().is_ok() && second.recv().unwrap().is_ok());
        assert_eq!(listing.recv().unwrap().metas[0].title, "second");
        assert!(worker.finish(Duration::from_secs(2)));
    }

    #[test]
    fn g4a_settings_round_trip_next_to_conversations() {
        let dir = TempDir::new("settings");
        assert_eq!(Settings::read(&dir.0), Settings::default(), "no file: translucent on");
        let mut store = dir.store();
        store.save_settings(&Settings { translucent: false }.encode()).unwrap();
        assert_eq!(Settings::read(&dir.0), Settings { translucent: false });
        let path = dir.0.join(SETTINGS_FILE);
        #[cfg(unix)]
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&path, b"{not json").unwrap();
        assert_eq!(Settings::read(&dir.0), Settings::default(), "a broken file is the default");
        assert!(!dir.0.join("conversations").exists(), "settings never create the conversation folder");
    }
}
