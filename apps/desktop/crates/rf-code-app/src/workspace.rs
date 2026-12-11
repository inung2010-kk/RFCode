//! What the window may say about the open folder (contract G4-B §3.3).
//!
//! Everything comes from the reducer: the folder name from the folder the engine bound, the branch
//! only from the engine's `_rf/workspace/open|refresh` answer. The app never reads the folder
//! itself (no `.git/HEAD`). With no folder, or a folder that is no longer the chosen one, nothing
//! is shown: no chip, sidebar label "RF Code".

use rf_code_state::{AppState, FolderStatus};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workspace {
    /// Folder name for the sidebar label and folder chip.
    pub folder: Option<String>,
    /// Current branch, as the engine reported it.
    pub branch: Option<String>,
}

impl Workspace {
    pub fn of(state: &AppState) -> Self {
        let Some(open) = state.folder().filter(|f| !matches!(f.status, FolderStatus::Lost(_))) else {
            return Self::default();
        };
        let folder = open.folder.name().map(str::to_owned);
        let branch = open.branch.clone().filter(|b| !b.is_empty());
        Self { folder, branch }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_code_state::{
        Command, EngineEvent, Folder, FolderIdentity, Input, ReplyBody, WorkspaceError, WorkspaceInfo,
    };

    fn folder() -> Folder {
        Folder {
            path: "/Users/example/Projects/App".into(),
            identity: FolderIdentity { dev: "1".into(), ino: "2".into(), birth_sec: "3".into(), birth_nsec: 0 },
        }
    }

    fn op(commands: &[Command]) -> rf_code_state::OpId {
        commands
            .iter()
            .find_map(|c| match c {
                Command::Initialize { op, .. } | Command::OpenWorkspace { op, .. } => Some(*op),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn g4b_chips_follow_the_engine_only() {
        let mut state = AppState::at(1);
        assert_eq!(Workspace::of(&state), Workspace::default(), "no folder: nothing shown");
        state.reduce(Input::OpenFolder { folder: folder(), now_ms: 1 });
        let start = state.reduce(Input::SavesFlushed { ok: true });
        let generation = state.generation();
        let reply = |state: &mut AppState, op, result| {
            state.reduce(Input::Engine { generation, event: EngineEvent::Reply { op, result } })
        };
        let open = reply(&mut state, op(&start), Ok(ReplyBody::Initialized));
        assert_eq!(Workspace::of(&state).branch, None, "no branch before the engine answers");
        let info = WorkspaceInfo { folder: folder(), branch: Some("main".into()) };
        reply(&mut state, op(&open), Ok(ReplyBody::WorkspaceOpened(info)));
        assert_eq!(Workspace::of(&state), Workspace { folder: Some("App".into()), branch: Some("main".into()) });
        let refresh = state.reduce(Input::RefreshFolder);
        let check = refresh
            .iter()
            .find_map(|c| match c {
                Command::RefreshWorkspace { op, .. } => Some(*op),
                _ => None,
            })
            .unwrap();
        reply(&mut state, check, Err(rf_code_state::ReplyError::Workspace(WorkspaceError::Changed)));
        assert_eq!(Workspace::of(&state), Workspace::default(), "a changed folder shows nothing");
    }
}
