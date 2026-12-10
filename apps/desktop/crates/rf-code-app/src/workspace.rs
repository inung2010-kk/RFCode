//! What the window may say about the engine's working folder (ATLAS 2026-12-11 decision).
//!
//! G3 has no folder picker: the engine runs in the app's temp folder. While it does, nothing about
//! the folder is shown (no folder chip, no branch chip, sidebar label "RF Code"), so the temp
//! folder's name never reaches the screen. With a real folder (G4), the folder name and the git
//! branch from `.git/HEAD` are shown, read-only.

use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workspace {
    /// Folder name for the sidebar label and folder chip; `None` while the cwd is the temp folder.
    pub folder: Option<String>,
    /// Current branch, when the folder is a git work tree on a branch.
    pub branch: Option<String>,
}

impl Workspace {
    /// `cwd` is the engine's working folder, `temp` the app's temp folder.
    pub fn detect(cwd: &Path, temp: &Path) -> Self {
        let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => a == b,
        };
        if same(cwd, temp) {
            return Self::default();
        }
        let folder = cwd.file_name().map(|n| n.to_string_lossy().into_owned());
        let branch = std::fs::read_to_string(cwd.join(".git").join("HEAD")).ok().and_then(|head| branch_of(&head));
        Self { folder, branch }
    }
}

/// The branch named by a `.git/HEAD` file; `None` for a detached head.
fn branch_of(head: &str) -> Option<String> {
    let name = head.trim().strip_prefix("ref: refs/heads/")?;
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_temp_folder_shows_nothing() {
        let temp = std::env::temp_dir();
        assert_eq!(Workspace::detect(&temp, &temp), Workspace::default());
    }

    #[test]
    fn head_names_a_branch_or_nothing() {
        assert_eq!(branch_of("ref: refs/heads/main\n").as_deref(), Some("main"));
        assert_eq!(branch_of("ref: refs/heads/swift3/g3\n").as_deref(), Some("swift3/g3"));
        assert_eq!(branch_of("88deeb5c0ffee\n"), None, "detached head");
        assert_eq!(branch_of("ref: refs/heads/\n"), None);
    }
}
