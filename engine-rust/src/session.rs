//! G2 minimal session profile (ARCH G2-E §2): one session per process, created from the engine's
//! own canonical current_dir, with no provider, Keychain, account or network access.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{json, Value};

use crate::io::{AsyncHandler, Engine, HandlerError};

/// UTF-8 bytes allowed for the wire cwd.
pub const MAX_CWD_BYTES: usize = 4096;

struct Inner {
    startup: PathBuf,
    current: Option<String>,
    busy: bool,
    turn: u64,
}

/// The one session slot. `Rc<RefCell<_>>` matches the single-threaded LocalSet.
pub struct Sessions {
    inner: RefCell<Inner>,
}

impl Sessions {
    /// Capture the engine's canonical startup directory. Failure leaves an empty startup path, so
    /// every session/new is refused rather than guessing a cwd.
    pub fn new() -> Rc<Self> {
        let startup = std::env::current_dir().and_then(fs::canonicalize).unwrap_or_default();
        Rc::new(Self { inner: RefCell::new(Inner { startup, current: None, busy: false, turn: 0 }) })
    }

    #[cfg(test)]
    fn with_startup(startup: PathBuf) -> Rc<Self> {
        Rc::new(Self {
            inner: RefCell::new(Inner {
                startup: fs::canonicalize(startup).unwrap(),
                current: None,
                busy: false,
                turn: 0,
            }),
        })
    }

    fn new_session(&self, params: Option<Value>) -> Result<Value, HandlerError> {
        let mut inner = self.inner.borrow_mut();
        if inner.current.is_some() {
            return Err(HandlerError::ServerBusy);
        }
        valid_cwd(params, &inner.startup)?;
        let id = session_id()?;
        inner.current = Some(id.clone());
        Ok(json!({"sessionId": id}))
    }

    /// Reserve the single prompt slot for this session. The guard releases it on every exit path.
    pub fn begin_prompt(self: &Rc<Self>, session_id: &str) -> Result<TurnGuard, HandlerError> {
        let mut inner = self.inner.borrow_mut();
        if inner.current.as_deref() != Some(session_id) {
            return Err(HandlerError::InvalidParams);
        }
        if inner.busy {
            return Err(HandlerError::ServerBusy);
        }
        inner.busy = true;
        inner.turn = inner.turn.saturating_add(1);
        Ok(TurnGuard { sessions: self.clone(), turn: inner.turn })
    }
}

/// Holds the one prompt slot until the prompt task ends, however it ends.
pub struct TurnGuard {
    sessions: Rc<Sessions>,
    turn: u64,
}

impl TurnGuard {
    pub fn turn(&self) -> u64 {
        self.turn
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        let mut inner = self.sessions.inner.borrow_mut();
        if inner.busy && inner.turn == self.turn {
            inner.busy = false;
        }
    }
}

/// Register `session/new`. `session/prompt` is registered by `connection::register_with_sessions`,
/// which uses the same `Sessions` value for the busy guard.
pub fn register(engine: &mut Engine, sessions: Rc<Sessions>) {
    let handler: AsyncHandler = Rc::new(move |params, _ctx| {
        let sessions = sessions.clone();
        Box::pin(async move { sessions.new_session(params) })
    });
    engine.register("session/new", handler);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(1);

    struct Dir(PathBuf);

    impl Dir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "rf-engine-g2-session-{label}-{}-{}",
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

    #[test]
    fn accepts_the_startup_directory_and_unicode_inside_it() {
        let dir = Dir::new("ok");
        let sub = dir.0.join("한글 폴더");
        fs::create_dir(&sub).unwrap();
        let sessions = Sessions::with_startup(dir.0.clone());
        // Startup is the parent, so the subdirectory is not accepted; the exact startup is.
        assert!(sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).is_ok());
        assert!(sessions.new_session(Some(json!({"cwd": sub.to_string_lossy()}))).is_err());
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
        // A failed request did not consume the one session slot.
        assert!(sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_startup_directory_is_canonicalized() {
        use std::os::unix::fs::symlink;
        let dir = Dir::new("link");
        let other = Dir::new("link-other");
        let link = dir.0.parent().unwrap().join(format!("rf-g2-link-{}", std::process::id()));
        let _ = fs::remove_file(&link);
        symlink(&dir.0, &link).unwrap();
        let sessions = Sessions::with_startup(dir.0.clone());
        assert!(sessions.new_session(Some(json!({"cwd": link.to_string_lossy()}))).is_ok());
        let other_link = dir.0.parent().unwrap().join(format!("rf-g2-link-other-{}", std::process::id()));
        let _ = fs::remove_file(&other_link);
        symlink(&other.0, &other_link).unwrap();
        let sessions = Sessions::with_startup(dir.0.clone());
        assert!(sessions.new_session(Some(json!({"cwd": other_link.to_string_lossy()}))).is_err());
        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&other_link);
    }

    #[test]
    fn one_session_and_one_prompt_slot() {
        let dir = Dir::new("slots");
        let sessions = Sessions::with_startup(dir.0.clone());
        let created = sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).unwrap();
        let id = created["sessionId"].as_str().unwrap().to_owned();
        assert!(id.starts_with("s_") && id.len() == 34);
        assert_eq!(
            sessions.new_session(Some(json!({"cwd": dir.0.to_string_lossy()}))).unwrap_err(),
            HandlerError::ServerBusy
        );
        assert!(matches!(sessions.begin_prompt("unknown"), Err(HandlerError::InvalidParams)));
        let guard = sessions.begin_prompt(&id).unwrap();
        assert!(matches!(sessions.begin_prompt(&id), Err(HandlerError::ServerBusy)));
        drop(guard);
        assert!(sessions.begin_prompt(&id).is_ok());
    }
}
