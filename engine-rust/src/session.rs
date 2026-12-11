//! G4-A multi-session profile (ADR 0007): up to 32 in-memory sessions per process, all rooted at
//! the engine's canonical startup directory. Each session has its own turn slot, cancel channel and
//! permission waiter. Nothing is written to disk and no provider, Keychain or network is opened by
//! session creation.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::watch;

use crate::io::{AsyncHandler, Ctx, Engine, HandlerError, SessionControl};

/// UTF-8 bytes allowed for the wire cwd.
pub const MAX_CWD_BYTES: usize = 4096;
/// G4-A: process-wide session cap.
pub const MAX_SESSIONS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Running,
    AwaitingPermission,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::AwaitingPermission => "awaiting_permission",
        }
    }
}

struct SessionRecord {
    id: String,
    created_ms: i64,
    state: State,
    turn: u64,
    cancel: Option<watch::Sender<bool>>,
}

struct Inner {
    startup: PathBuf,
    sessions: Vec<SessionRecord>,
}

/// The in-memory session table. `Rc<RefCell<_>>` matches the single-threaded LocalSet.
pub struct Sessions {
    inner: RefCell<Inner>,
}

impl Sessions {
    /// Capture the engine's canonical startup directory. Failure leaves an empty startup path, so
    /// every session/new is refused rather than guessing a cwd.
    pub fn new() -> Rc<Self> {
        let startup = std::env::current_dir().and_then(fs::canonicalize).unwrap_or_default();
        Rc::new(Self { inner: RefCell::new(Inner { startup, sessions: Vec::new() }) })
    }

    #[cfg(test)]
    fn with_startup(startup: PathBuf) -> Rc<Self> {
        Rc::new(Self {
            inner: RefCell::new(Inner { startup: fs::canonicalize(startup).unwrap(), sessions: Vec::new() }),
        })
    }

    fn new_session(&self, params: Option<Value>) -> Result<Value, HandlerError> {
        let mut inner = self.inner.borrow_mut();
        valid_cwd(params, &inner.startup)?;
        if inner.sessions.len() >= MAX_SESSIONS {
            return Err(HandlerError::SessionLimit);
        }
        let mut id = session_id()?;
        for _ in 0..8 {
            if !inner.sessions.iter().any(|session| session.id == id) {
                break;
            }
            id = session_id()?;
        }
        if inner.sessions.iter().any(|session| session.id == id) {
            return Err(HandlerError::Internal);
        }
        inner.sessions.push(SessionRecord {
            id: id.clone(),
            created_ms: now_ms(),
            state: State::Idle,
            turn: 0,
            cancel: None,
        });
        Ok(json!({"sessionId": id}))
    }

    /// Reserve this session's one prompt slot. The guard releases it on every exit path.
    pub fn begin_prompt(self: &Rc<Self>, session_id: &str) -> Result<TurnGuard, HandlerError> {
        let mut inner = self.inner.borrow_mut();
        let Some(record) = inner.sessions.iter_mut().find(|session| session.id == session_id) else {
            return Err(HandlerError::SessionNotFound);
        };
        if record.state != State::Idle {
            return Err(HandlerError::ServerBusy);
        }
        record.turn = record.turn.saturating_add(1);
        record.state = State::Running;
        let (fire, cancel) = watch::channel(false);
        record.cancel = Some(fire);
        Ok(TurnGuard { sessions: self.clone(), id: session_id.to_owned(), turn: record.turn, cancel })
    }

    fn list(&self) -> Value {
        let inner = self.inner.borrow();
        let sessions: Vec<Value> = inner
            .sessions
            .iter()
            .map(|session| {
                json!({
                    "sessionId": session.id,
                    "createdAt": session.created_ms,
                    "state": session.state.name()
                })
            })
            .collect();
        json!({"sessions": sessions})
    }

    fn close(&self, session_id: &str) -> Result<(), HandlerError> {
        let mut inner = self.inner.borrow_mut();
        let Some(index) = inner.sessions.iter().position(|session| session.id == session_id) else {
            return Err(HandlerError::SessionNotFound);
        };
        let record = inner.sessions.remove(index);
        if let Some(cancel) = record.cancel {
            let _ = cancel.send(true);
        }
        Ok(())
    }
}

impl SessionControl for Sessions {
    fn cancel(&self, session: &str) {
        let inner = self.inner.borrow();
        if let Some(record) = inner.sessions.iter().find(|record| record.id == session) {
            if let Some(cancel) = &record.cancel {
                let _ = cancel.send(true);
            }
        }
    }

    fn cancel_all(&self) {
        let inner = self.inner.borrow();
        for record in &inner.sessions {
            if let Some(cancel) = &record.cancel {
                let _ = cancel.send(true);
            }
        }
    }
}

/// Holds one session's prompt slot until the prompt task ends, however it ends.
pub struct TurnGuard {
    sessions: Rc<Sessions>,
    id: String,
    turn: u64,
    cancel: watch::Receiver<bool>,
}

impl TurnGuard {
    pub fn turn(&self) -> u64 {
        self.turn
    }

    pub fn cancel_receiver(&self) -> watch::Receiver<bool> {
        self.cancel.clone()
    }

    pub fn awaiting_permission(&self) {
        self.set_state(State::AwaitingPermission);
    }

    pub fn running(&self) {
        self.set_state(State::Running);
    }

    fn set_state(&self, state: State) {
        let mut inner = self.sessions.inner.borrow_mut();
        if let Some(record) = inner.sessions.iter_mut().find(|record| record.id == self.id && record.turn == self.turn)
        {
            record.state = state;
        }
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        let mut inner = self.sessions.inner.borrow_mut();
        if let Some(record) = inner.sessions.iter_mut().find(|record| record.id == self.id && record.turn == self.turn)
        {
            record.state = State::Idle;
            record.cancel = None;
        }
    }
}

/// Register the G4-A session methods. `session/prompt` is registered by
/// `connection::register_with_sessions`, which uses the same `Sessions` value for its turn guard.
pub fn register(engine: &mut Engine, sessions: Rc<Sessions>) {
    engine.attach_session_control(sessions.clone());

    let create = sessions.clone();
    let new_handler: AsyncHandler = Rc::new(move |params, _ctx| {
        let sessions = create.clone();
        Box::pin(async move { sessions.new_session(params) })
    });
    engine.register("session/new", new_handler);

    let list = sessions.clone();
    let list_handler: AsyncHandler = Rc::new(move |params, _ctx| {
        let sessions = list.clone();
        Box::pin(async move {
            empty_params(params)?;
            Ok(sessions.list())
        })
    });
    engine.register("_rf/session/list", list_handler);

    let close = sessions;
    let close_handler: AsyncHandler = Rc::new(move |params, ctx: Ctx| {
        let sessions = close.clone();
        Box::pin(async move {
            let id = parse_session_id(params)?;
            sessions.close(&id)?;
            ctx.cancel_session_permissions(&id);
            Ok(json!({}))
        })
    });
    engine.register("_rf/session/close", close_handler);
}

/// `_rf/session/list` takes no parameters: absent, or exactly `{}`.
fn empty_params(params: Option<Value>) -> Result<(), HandlerError> {
    match params {
        None => Ok(()),
        Some(Value::Object(map)) if map.is_empty() => Ok(()),
        _ => Err(HandlerError::InvalidParams),
    }
}

fn parse_session_id(params: Option<Value>) -> Result<String, HandlerError> {
    let params = params.ok_or(HandlerError::InvalidParams)?;
    let object = params.as_object().ok_or(HandlerError::InvalidParams)?;
    if object.len() != 1 {
        return Err(HandlerError::InvalidParams);
    }
    let session = object.get("sessionId").and_then(Value::as_str).ok_or(HandlerError::InvalidParams)?;
    if session.is_empty() || session.len() > 128 || session.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(HandlerError::InvalidParams);
    }
    Ok(session.to_owned())
}

fn valid_cwd(params: Option<Value>, startup: &Path) -> Result<PathBuf, HandlerError> {
    let params = params.ok_or(HandlerError::InvalidParams)?;
    let object = params.as_object().ok_or(HandlerError::InvalidParams)?;
    if object.len() != 1 {
        return Err(HandlerError::InvalidParams);
    }
    let cwd = object.get("cwd").and_then(Value::as_str).ok_or(HandlerError::InvalidParams)?;
    if cwd.is_empty()
        || cwd.len() > MAX_CWD_BYTES
        || cwd.chars().any(|c| c == '\0' || c.is_control())
        || !Path::new(cwd).is_absolute()
    {
        return Err(HandlerError::InvalidParams);
    }
    let canonical = fs::canonicalize(cwd).map_err(|_| HandlerError::InvalidParams)?;
    if !canonical.is_dir() || canonical != startup {
        return Err(HandlerError::InvalidParams);
    }
    Ok(canonical)
}

fn session_id() -> Result<String, HandlerError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| HandlerError::Internal)?;
    let mut out = String::with_capacity(34);
    out.push_str("s_");
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(1);

    struct Dir(PathBuf);

    impl Dir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "rf-engine-g4-session-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn create(sessions: &Rc<Sessions>, dir: &Dir) -> String {
        sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn state_of(list: &Value, id: &str) -> String {
        list["sessions"].as_array().unwrap().iter().find(|row| row["sessionId"] == id).unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn accepts_the_startup_directory_and_unicode_inside_it() {
        let dir = Dir::new("ok");
        let sub = dir.0.join("한글 폴더");
        fs::create_dir(&sub).unwrap();
        let sessions = Sessions::with_startup(dir.0.clone());
        let first = create(&sessions, &dir);
        // Startup is the parent, so the subdirectory is not accepted.
        assert!(sessions.new_session(Some(json!({"cwd": sub.to_string_lossy()}))).is_err());
        let second = create(&sessions, &dir);
        assert_ne!(first, second);
    }

    #[test]
    fn rejects_relative_control_oversize_missing_file_and_wrong_cwd() {
        let dir = Dir::new("bad");
        let file = dir.0.join("file");
        fs::write(&file, b"x").unwrap();
        let other = Dir::new("other");
        let sessions = Sessions::with_startup(dir.0.clone());
        let long = format!("/{}", "a".repeat(MAX_CWD_BYTES));
        for bad in [
            json!({"cwd": "relative/path"}),
            json!({"cwd": format!("{}/bad\u{0}", dir.0.display())}),
            json!({"cwd": format!("{}/bad\u{1}", dir.0.display())}),
            json!({"cwd": long}),
            json!({"cwd": dir.0.join("missing").to_string_lossy()}),
            json!({"cwd": file.to_string_lossy()}),
            json!({"cwd": other.0.to_string_lossy()}),
            json!({"cwd": dir.0.to_string_lossy(), "extra": 1}),
            json!({}),
        ] {
            assert!(sessions.new_session(Some(bad)).is_err());
        }
        // A failed request did not consume a slot.
        assert!(sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_startup_directory_is_canonicalized() {
        use std::os::unix::fs::symlink;
        let dir = Dir::new("link");
        let other = Dir::new("link-other");
        let link = dir.0.parent().unwrap().join(format!("rf-g4-link-{}", std::process::id()));
        let _ = fs::remove_file(&link);
        symlink(&dir.0, &link).unwrap();
        let sessions = Sessions::with_startup(dir.0.clone());
        assert!(sessions.new_session(Some(json!({"cwd": link.to_string_lossy()}))).is_ok());
        let other_link = dir.0.parent().unwrap().join(format!("rf-g4-link-other-{}", std::process::id()));
        let _ = fs::remove_file(&other_link);
        symlink(&other.0, &other_link).unwrap();
        let sessions = Sessions::with_startup(dir.0.clone());
        assert!(sessions.new_session(Some(json!({"cwd": other_link.to_string_lossy()}))).is_err());
        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&other_link);
    }

    #[test]
    fn multiple_sessions_have_independent_turns_and_states() {
        let dir = Dir::new("multi");
        let sessions = Sessions::with_startup(dir.0.clone());
        let a = create(&sessions, &dir);
        let b = create(&sessions, &dir);
        let listed = sessions.list();
        assert_eq!(listed["sessions"].as_array().unwrap().len(), 2);
        assert!(listed["sessions"][0]["createdAt"].as_i64().unwrap() > 1_600_000_000_000);
        assert_eq!(state_of(&listed, &a), "idle");
        assert_eq!(state_of(&listed, &b), "idle");

        let guard_a = sessions.begin_prompt(&a).unwrap();
        assert_eq!(state_of(&sessions.list(), &a), "running");
        assert_eq!(state_of(&sessions.list(), &b), "idle");
        assert!(matches!(sessions.begin_prompt(&a), Err(HandlerError::ServerBusy)));

        let guard_b = sessions.begin_prompt(&b).unwrap();
        guard_a.awaiting_permission();
        let listed = sessions.list();
        assert_eq!(state_of(&listed, &a), "awaiting_permission");
        assert_eq!(state_of(&listed, &b), "running");
        guard_a.running();
        drop(guard_a);
        assert_eq!(state_of(&sessions.list(), &a), "idle");
        drop(guard_b);
        assert_eq!(state_of(&sessions.list(), &b), "idle");
    }

    #[test]
    fn session_limit_is_thirty_two_and_close_frees_a_slot() {
        let dir = Dir::new("limit");
        let sessions = Sessions::with_startup(dir.0.clone());
        let mut ids = Vec::new();
        for _ in 0..MAX_SESSIONS {
            ids.push(create(&sessions, &dir));
        }
        assert_eq!(
            sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).unwrap_err(),
            HandlerError::SessionLimit
        );
        sessions.close(&ids[0]).unwrap();
        assert!(sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).is_ok());
    }

    #[test]
    fn close_cancels_the_turn_and_removes_the_session() {
        let dir = Dir::new("close");
        let sessions = Sessions::with_startup(dir.0.clone());
        let id = create(&sessions, &dir);
        let guard = sessions.begin_prompt(&id).unwrap();
        let cancel = guard.cancel_receiver();
        assert!(!*cancel.borrow());
        sessions.close(&id).unwrap();
        assert!(*cancel.borrow());
        assert!(sessions.list()["sessions"].as_array().unwrap().is_empty());
        drop(guard);
        assert_eq!(sessions.close(&id).unwrap_err(), HandlerError::SessionNotFound);
    }

    #[test]
    fn unknown_session_is_not_found() {
        let dir = Dir::new("unknown");
        let sessions = Sessions::with_startup(dir.0.clone());
        assert!(matches!(
            sessions.begin_prompt("s_00000000000000000000000000000000"),
            Err(HandlerError::SessionNotFound)
        ));
        assert!(matches!(sessions.close("s_00000000000000000000000000000000"), Err(HandlerError::SessionNotFound)));
    }

    #[test]
    fn session_control_cancels_only_the_named_session() {
        let dir = Dir::new("control");
        let sessions = Sessions::with_startup(dir.0.clone());
        let a = create(&sessions, &dir);
        let b = create(&sessions, &dir);
        let guard_a = sessions.begin_prompt(&a).unwrap();
        let guard_b = sessions.begin_prompt(&b).unwrap();
        let cancel_a = guard_a.cancel_receiver();
        let cancel_b = guard_b.cancel_receiver();
        SessionControl::cancel(&*sessions, &a);
        assert!(*cancel_a.borrow());
        assert!(!*cancel_b.borrow());
        SessionControl::cancel_all(&*sessions);
        assert!(*cancel_b.borrow());
    }
}
