//! G4-B workspace binding (ARCH g4b §2·§5). One engine process binds one selected folder, and the
//! startup directory handle is the final authority. `open`/`refresh` never change to a different
//! root; the app starts a new engine for that. Preview and `.git/HEAD` reads live in
//! `rf-path-policy`; this module only owns the wire and the per-process binding.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

#[cfg(feature = "test-provider")]
use rf_path_policy::PathPreview;
use rf_path_policy::{
    bind_startup, capture_startup, validate_selection, Identity, PathError, StartupRoot, WorkspaceRoot,
};
use serde_json::{json, Value};

use crate::io::{AsyncHandler, Engine, HandlerError, SessionControl};
use crate::session::Sessions;

/// The one folder binding of this engine. `startup` is captured before any request is read.
pub struct WorkspaceState {
    startup: Result<StartupRoot, PathError>,
    home: Option<PathBuf>,
    bound: RefCell<Option<WorkspaceRoot>>,
}

impl WorkspaceState {
    pub fn new() -> Rc<Self> {
        let startup = capture_startup();
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from);
        Rc::new(Self { startup, home, bound: RefCell::new(None) })
    }

    fn open(&self, params: Option<Value>) -> Result<Value, HandlerError> {
        let (cwd, expected) = parse_open(params)?;
        let startup = self.startup.as_ref().map_err(|error| map_path(*error))?;
        startup.revalidate().map_err(map_path)?;
        let home = self.home.as_ref().ok_or(HandlerError::WorkspaceUnavailable)?;
        let selected = validate_selection(std::path::Path::new(&cwd), home).map_err(map_path)?;
        if selected.path() != startup.path()
            || selected.identity() != startup.identity()
            || &expected != startup.identity()
        {
            return Err(HandlerError::Path("workspace_changed"));
        }
        if let Some(root) = self.bound.borrow().as_ref() {
            if root.path() != selected.path() {
                return Err(HandlerError::Path("workspace_changed"));
            }
            root.revalidate().map_err(map_path)?;
            return self.result(root);
        }
        let root = bind_startup(&selected).map_err(map_path)?;
        let result = self.result(&root)?;
        *self.bound.borrow_mut() = Some(root);
        Ok(result)
    }

    fn refresh(&self, params: Option<Value>) -> Result<Value, HandlerError> {
        empty_params(params)?;
        let bound = self.bound.borrow();
        let root = bound.as_ref().ok_or(HandlerError::Path("workspace_not_bound"))?;
        root.revalidate().map_err(map_path)?;
        self.result(root)
    }

    fn result(&self, root: &WorkspaceRoot) -> Result<Value, HandlerError> {
        let path = root.path().to_str().ok_or(HandlerError::Path("path_invalid"))?;
        let branch = root.branch().map_err(map_path)?;
        Ok(json!({
            "workspace": {
                "path": path,
                "identity": identity_json(root.identity()),
                "branch": match branch { Some(branch) => Value::String(branch), None => Value::Null }
            },
            "simulationOnly": true
        }))
    }

    /// G4-C1 r8 F-M5: C1 Check needs a current bound project. This runs before any status slot or
    /// runner side effect. A bound but stale root is refused with the workspace code.
    pub(crate) fn status_guard(&self) -> Result<(), HandlerError> {
        let bound = self.bound.borrow();
        let root = bound.as_ref().ok_or(HandlerError::Connection("codex_project_required"))?;
        root.revalidate().map_err(map_path)?;
        Ok(())
    }

    /// G4B-H2 (contract §2): revalidate a bound root before a prompt turn starts. An engine with
    /// no binding keeps its existing behaviour; only a bound root is checked.
    pub(crate) fn revalidate_if_bound(&self) -> Result<(), HandlerError> {
        let bound = self.bound.borrow();
        match bound.as_ref() {
            Some(root) => root.revalidate().map_err(map_path),
            None => Ok(()),
        }
    }

    /// G4-B synthetic scenario: preview through the bound root only.
    #[cfg(feature = "test-provider")]
    pub(crate) fn preview(&self, relative: &str) -> Result<PathPreview, PathError> {
        let bound = self.bound.borrow();
        let root = bound.as_ref().ok_or(PathError::NotBound)?;
        root.preview(relative)
    }
}

pub(crate) fn identity_json(identity: &Identity) -> Value {
    json!({
        "dev": identity.dev,
        "ino": identity.ino,
        "birthSec": identity.birth_sec,
        "birthNsec": identity.birth_nsec
    })
}

/// Register `_rf/workspace/open` and `_rf/workspace/refresh`. A root failure also cancels every
/// running turn and pending approval of this engine.
pub fn register(engine: &mut Engine, workspace: Rc<WorkspaceState>, sessions: Rc<Sessions>) {
    let open_state = workspace.clone();
    let open_sessions = sessions.clone();
    let open_handler: AsyncHandler = Rc::new(move |params, ctx| {
        let state = open_state.clone();
        let sessions = open_sessions.clone();
        Box::pin(async move {
            match state.open(params) {
                Ok(value) => Ok(value),
                Err(error) => {
                    if fatal(error) {
                        sessions.cancel_all();
                        ctx.cancel_all_permissions();
                    }
                    Err(error)
                }
            }
        })
    });
    engine.register("_rf/workspace/open", open_handler);

    let refresh_state = workspace;
    let refresh_sessions = sessions;
    let refresh_handler: AsyncHandler = Rc::new(move |params, ctx| {
        let state = refresh_state.clone();
        let sessions = refresh_sessions.clone();
        Box::pin(async move {
            match state.refresh(params) {
                Ok(value) => Ok(value),
                Err(error) => {
                    if fatal(error) {
                        sessions.cancel_all();
                        ctx.cancel_all_permissions();
                    }
                    Err(error)
                }
            }
        })
    });
    engine.register("_rf/workspace/refresh", refresh_handler);
}

fn fatal(error: HandlerError) -> bool {
    matches!(
        error,
        HandlerError::WorkspaceUnavailable
            | HandlerError::Path("workspace_changed" | "workspace_missing" | "workspace_forbidden")
    )
}

fn parse_open(params: Option<Value>) -> Result<(String, Identity), HandlerError> {
    let params = params.ok_or(HandlerError::InvalidParams)?;
    let object = params.as_object().ok_or(HandlerError::InvalidParams)?;
    if object.len() != 2 {
        return Err(HandlerError::InvalidParams);
    }
    let cwd = object.get("cwd").and_then(Value::as_str).ok_or(HandlerError::InvalidParams)?;
    if cwd.is_empty()
        || cwd.len() > rf_path_policy::MAX_PATH_BYTES
        || !std::path::Path::new(cwd).is_absolute()
        || cwd.chars().any(|c| c == '\0' || c.is_control())
    {
        return Err(HandlerError::InvalidParams);
    }
    let expected = object.get("expectedIdentity").and_then(Value::as_object).ok_or(HandlerError::InvalidParams)?;
    if expected.len() != 4 {
        return Err(HandlerError::InvalidParams);
    }
    let dev = decimal(expected.get("dev")).ok_or(HandlerError::InvalidParams)?;
    let ino = decimal(expected.get("ino")).ok_or(HandlerError::InvalidParams)?;
    let birth_sec = decimal(expected.get("birthSec")).ok_or(HandlerError::InvalidParams)?;
    let birth_nsec = expected
        .get("birthNsec")
        .and_then(Value::as_u64)
        .filter(|value| *value <= 999_999_999)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or(HandlerError::InvalidParams)?;
    Ok((cwd.to_owned(), Identity { dev, ino, birth_sec, birth_nsec }))
}

fn decimal(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    text.parse::<u64>().ok()?;
    Some(text.to_owned())
}

fn empty_params(params: Option<Value>) -> Result<(), HandlerError> {
    match params {
        Some(Value::Object(map)) if map.is_empty() => Ok(()),
        _ => Err(HandlerError::InvalidParams),
    }
}

pub(crate) fn map_path(error: PathError) -> HandlerError {
    if error.is_unavailable() {
        HandlerError::WorkspaceUnavailable
    } else {
        HandlerError::Path(error.code())
    }
}
