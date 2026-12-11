//! G4-B folders on the app side (ARCH G4-B §2, §4): the saved folder schema, the recent-folders
//! list and the check of a chosen folder.
//!
//! Nothing here is proof of permission. A chosen folder is checked by `rf-path-policy` on a
//! background thread (never the UI thread); the engine's `_rf/workspace/open` answer is final. A
//! recent entry is only a name to show: clicking it opens the same folder chooser, and only the
//! folder the user picks there is used.

use std::path::{Path, PathBuf};

use rf_code_state::{Folder, FolderIdentity, WorkspaceError};
use serde_json::Value;

/// The recent-folders file in the data root.
pub const RECENT_FILE: &str = "recent-folders.json";
/// Most recent folders kept.
pub const RECENT_MAX: usize = 10;
/// Largest recent-folders file written or read.
pub const RECENT_BYTES: u64 = 65_536;
const RECENT_VERSION: u64 = 1;
const FOLDER_VERSION: u64 = 1;

/// `{"version":1,"path":…,"identity":{"dev":…,"ino":…,"birthSec":…,"birthNsec":…}}`, keys in this
/// order (serde_json's map would sort them).
pub fn folder_json(folder: &Folder) -> String {
    format!(
        "{{\"version\":{FOLDER_VERSION},\"path\":{},\"identity\":{}}}",
        Value::from(folder.path.as_str()),
        identity_json(&folder.identity)
    )
}

fn identity_json(identity: &FolderIdentity) -> String {
    format!(
        "{{\"dev\":{},\"ino\":{},\"birthSec\":{},\"birthNsec\":{}}}",
        Value::from(identity.dev.as_str()),
        Value::from(identity.ino.as_str()),
        Value::from(identity.birth_sec.as_str()),
        identity.birth_nsec
    )
}

/// Exactly the saved folder schema: these keys and no others, version 1, a valid folder.
pub fn folder_of(value: &Value) -> Option<Folder> {
    let object = value.as_object()?;
    if object.len() != 3 || object.get("version")?.as_u64()? != FOLDER_VERSION {
        return None;
    }
    let folder =
        Folder { path: object.get("path")?.as_str()?.to_owned(), identity: identity_of(object.get("identity")?)? };
    folder.is_valid().then_some(folder)
}

fn identity_of(value: &Value) -> Option<FolderIdentity> {
    let object = value.as_object()?;
    if object.len() != 4 {
        return None;
    }
    let text = |key: &str| object.get(key)?.as_str().map(str::to_owned);
    let identity = FolderIdentity {
        dev: text("dev")?,
        ino: text("ino")?,
        birth_sec: text("birthSec")?,
        birth_nsec: u32::try_from(object.get("birthNsec")?.as_u64()?).ok()?,
    };
    identity.is_valid().then_some(identity)
}

/// One recent folder: where it was and when it was last opened. Not a permission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentFolder {
    pub folder: Folder,
    pub last_opened_ms: u64,
}

/// The recent folders, most recently opened first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentFolders {
    entries: Vec<RecentFolder>,
}

impl RecentFolders {
    pub fn entries(&self) -> &[RecentFolder] {
        &self.entries
    }

    /// Parse the file bytes. A broken file is an empty list (it is left on disk as it is until the
    /// next verified open writes a new one); broken entries are skipped. No folder is looked at.
    pub fn decode(bytes: &[u8]) -> Self {
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else { return Self::default() };
        if value.get("version").and_then(Value::as_u64) != Some(RECENT_VERSION) {
            return Self::default();
        }
        let Some(items) = value.get("folders").and_then(Value::as_array) else { return Self::default() };
        let mut list = Self::default();
        for item in items {
            let entry = (|| {
                let object = item.as_object()?;
                if object.len() != 3 {
                    return None;
                }
                let folder = Folder {
                    path: object.get("path")?.as_str()?.to_owned(),
                    identity: identity_of(object.get("identity")?)?,
                };
                folder.is_valid().then_some(())?;
                Some(RecentFolder { folder, last_opened_ms: object.get("lastOpenedMs")?.as_u64()? })
            })();
            if let Some(entry) = entry
                && !list.entries.iter().any(|e| same(&e.folder, &entry.folder))
            {
                list.entries.push(entry);
            }
        }
        list.entries.sort_by_key(|e| std::cmp::Reverse(e.last_opened_ms));
        list.entries.truncate(RECENT_MAX);
        list
    }

    /// A verified open: this folder goes first. One entry per identity; an entry with the same
    /// path but another identity is the old folder that path no longer names, and goes too. Past
    /// [`RECENT_MAX`] the least recently opened entry leaves the list (only the list entry: no
    /// conversation or folder is touched).
    pub fn touch(&mut self, folder: &Folder, now_ms: u64) {
        self.entries.retain(|e| !same(&e.folder, folder));
        self.entries.insert(0, RecentFolder { folder: folder.clone(), last_opened_ms: now_ms });
        self.entries.truncate(RECENT_MAX);
    }

    /// The user removed it from the list.
    pub fn remove(&mut self, folder: &Folder) {
        self.entries.retain(|e| e.folder != *folder);
    }

    /// The file bytes, at most [`RECENT_BYTES`]: the oldest entries are left out until it fits.
    pub fn encode(&self) -> Vec<u8> {
        let mut count = self.entries.len();
        loop {
            let items: Vec<String> = self.entries[..count]
                .iter()
                .map(|e| {
                    format!(
                        "{{\"path\":{},\"identity\":{},\"lastOpenedMs\":{}}}",
                        Value::from(e.folder.path.as_str()),
                        identity_json(&e.folder.identity),
                        e.last_opened_ms
                    )
                })
                .collect();
            let bytes = format!("{{\"version\":{RECENT_VERSION},\"folders\":[{}]}}\n", items.join(",")).into_bytes();
            if bytes.len() as u64 <= RECENT_BYTES || count == 0 {
                return bytes;
            }
            count -= 1;
        }
    }
}

/// Same identity, or same path: one list entry for either.
fn same(a: &Folder, b: &Folder) -> bool {
    a.identity == b.identity || a.path == b.path
}

/// Check a folder the user chose (blocking file-system calls: run it off the UI thread). The
/// result is the canonical path and identity the engine must find again.
/// The chooser's answer: exactly one folder, else none (G4B-L3). It is opened with
/// `multiple: false`; more than one path is refused rather than picking one.
pub fn single_path(mut paths: Vec<PathBuf>) -> Option<PathBuf> {
    if paths.len() == 1 { paths.pop() } else { None }
}

pub fn validate(path: &Path, home: &Path) -> Result<Folder, WorkspaceError> {
    let selected = rf_path_policy::validate_selection(path, home).map_err(error_of)?;
    let path = selected.path().to_str().ok_or(WorkspaceError::PathInvalid)?.to_owned();
    let id = selected.identity();
    let folder = Folder {
        path,
        identity: FolderIdentity {
            dev: id.dev.clone(),
            ino: id.ino.clone(),
            birth_sec: id.birth_sec.clone(),
            birth_nsec: id.birth_nsec,
        },
    };
    // The policy and the state agree on the form; a disagreement is refused, never widened.
    if folder.is_valid() { Ok(folder) } else { Err(WorkspaceError::PathInvalid) }
}

/// The policy's refusal as the state's error (the same codes; anything unknown is unavailable).
fn error_of(error: rf_path_policy::PathError) -> WorkspaceError {
    WorkspaceError::ALL.into_iter().find(|e| e.code() == error.code()).unwrap_or(WorkspaceError::Unavailable)
}

/// What the window says when a folder cannot be used (English UI). Never contains the path.
pub fn refusal_text(error: WorkspaceError) -> &'static str {
    match error {
        WorkspaceError::Forbidden => "This folder can't be opened. System, home and private folders are not allowed.",
        WorkspaceError::PathProtected => "This folder can't be opened. Its path contains a protected folder.",
        WorkspaceError::Missing => "This folder no longer exists.",
        WorkspaceError::PathInvalid | WorkspaceError::PathOutside => {
            "This folder can't be opened. Its path is not supported."
        }
        WorkspaceError::PathSymlink
        | WorkspaceError::PathHardlink
        | WorkspaceError::PathRace
        | WorkspaceError::Changed => "The folder changed while it was being opened. Choose it again.",
        WorkspaceError::NotBound => "The folder is not open yet. Choose it again.",
        WorkspaceError::Unavailable => "This folder can't be checked. It may be on a network disk or not readable.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g4b1_chooser_answer_must_be_exactly_one_folder() {
        assert_eq!(single_path(vec![PathBuf::from("/Users/example/A")]), Some(PathBuf::from("/Users/example/A")));
        assert_eq!(single_path(Vec::new()), None);
        assert_eq!(single_path(vec![PathBuf::from("/Users/example/A"), PathBuf::from("/Users/example/B")]), None);
    }

    fn folder(path: &str, ino: &str) -> Folder {
        Folder {
            path: path.into(),
            identity: FolderIdentity {
                dev: "1".into(),
                ino: ino.into(),
                birth_sec: "1700000000".into(),
                birth_nsec: 7,
            },
        }
    }

    #[test]
    fn g4b_folder_json_is_the_contract_schema() {
        let f = folder("/Users/example/Projects/App", "42");
        let text = folder_json(&f);
        assert_eq!(
            text,
            r#"{"version":1,"path":"/Users/example/Projects/App","identity":{"dev":"1","ino":"42","birthSec":"1700000000","birthNsec":7}}"#
        );
        assert_eq!(folder_of(&serde_json::from_str(&text).unwrap()), Some(f));
        let quoted = folder("/Users/a/\"q\" 한글 dir", "9");
        assert_eq!(folder_of(&serde_json::from_str(&folder_json(&quoted)).unwrap()), Some(quoted));
    }

    #[test]
    fn g4b_folder_schema_is_strict() {
        let bad = [
            r#"{"version":2,"path":"/a","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0}}"#,
            r#"{"version":1,"path":"a","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0}}"#,
            r#"{"version":1,"path":"/a","identity":{"dev":1,"ino":"2","birthSec":"3","birthNsec":0}}"#,
            r#"{"version":1,"path":"/a","identity":{"dev":"01","ino":"2","birthSec":"3","birthNsec":0}}"#,
            r#"{"version":1,"path":"/a","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":1000000000}}"#,
            r#"{"version":1,"path":"/a","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0,"x":1}}"#,
            r#"{"version":1,"path":"/a","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0},"branch":"main"}"#,
            r#"{"version":1,"path":"/a\u0007","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0}}"#,
            r#"{"version":1,"path":"/a","identity":{"dev":"1","ino":"2","birthSec":"-3","birthNsec":0}}"#,
            r#"null"#,
        ];
        for text in bad {
            assert_eq!(folder_of(&serde_json::from_str(text).unwrap()), None, "{text}");
        }
    }

    #[test]
    fn g4b_recent_touch_dedupes_and_keeps_ten() {
        let mut list = RecentFolders::default();
        for n in 0..12u64 {
            list.touch(&folder(&format!("/p/{n}"), &n.to_string()), n);
        }
        assert_eq!(list.entries().len(), RECENT_MAX);
        assert_eq!(list.entries()[0].folder.path, "/p/11");
        assert_eq!(list.entries()[9].folder.path, "/p/2", "the least recently opened left");
        // Same identity, renamed folder: one entry, the new path first.
        list.touch(&folder("/p/renamed", "5"), 100);
        assert_eq!(list.entries()[0].folder.path, "/p/renamed");
        assert_eq!(list.entries().iter().filter(|e| e.folder.identity.ino == "5").count(), 1);
        // Same path, new identity (deleted and made again): the old entry goes.
        list.touch(&folder("/p/7", "777"), 101);
        assert_eq!(list.entries().iter().filter(|e| e.folder.path == "/p/7").count(), 1);
        assert_eq!(list.entries()[0].folder.identity.ino, "777");
        let gone = list.entries()[3].folder.clone();
        list.remove(&gone);
        assert!(list.entries().iter().all(|e| e.folder != gone));
    }

    #[test]
    fn g4b_recent_round_trip_and_bounds() {
        let mut list = RecentFolders::default();
        list.touch(&folder("/Users/a/one", "1"), 10);
        list.touch(&folder("/Users/a/two", "2"), 20);
        let bytes = list.encode();
        assert_eq!(RecentFolders::decode(&bytes), list);
        // Ten long paths whose JSON escaping doubles them do not fit 64 KiB: the oldest are left out.
        let mut big = RecentFolders::default();
        for n in 0..10u64 {
            let path = format!("/{}{n}", "\"".repeat(4000));
            big.touch(&folder(&path, &n.to_string()), n);
        }
        let bytes = big.encode();
        assert!(bytes.len() as u64 <= RECENT_BYTES, "{}", bytes.len());
        let back = RecentFolders::decode(&bytes);
        assert!(back.entries().len() < 10 && !back.entries().is_empty());
        assert_eq!(back.entries()[0], big.entries()[0], "the newest stays");
    }

    #[test]
    fn g4b_recent_decode_skips_what_it_cannot_use() {
        assert_eq!(RecentFolders::decode(b"{not json"), RecentFolders::default());
        assert_eq!(RecentFolders::decode(br#"{"version":2,"folders":[]}"#), RecentFolders::default());
        let text = br#"{"version":1,"folders":[
            {"path":"/ok","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0},"lastOpenedMs":5},
            {"path":"relative","identity":{"dev":"1","ino":"3","birthSec":"3","birthNsec":0},"lastOpenedMs":6},
            {"path":"/dup","identity":{"dev":"1","ino":"2","birthSec":"3","birthNsec":0},"lastOpenedMs":4},
            {"path":"/newer","identity":{"dev":"1","ino":"9","birthSec":"3","birthNsec":0},"lastOpenedMs":9},
            {"path":"/extra","identity":{"dev":"1","ino":"8","birthSec":"3","birthNsec":0},"lastOpenedMs":9,"token":"x"}
        ]}"#;
        let list = RecentFolders::decode(text);
        let paths: Vec<_> = list.entries().iter().map(|e| e.folder.path.as_str()).collect();
        assert_eq!(paths, vec!["/newer", "/ok"]);
    }

    #[test]
    fn g4b_policy_errors_map_one_to_one() {
        use rf_path_policy::PathError as P;
        let all = [
            P::Forbidden,
            P::Missing,
            P::Changed,
            P::NotBound,
            P::Invalid,
            P::Outside,
            P::Symlink,
            P::Hardlink,
            P::Protected,
            P::Race,
            P::Unavailable,
        ];
        for error in all {
            assert_eq!(error_of(error).code(), error.code());
        }
    }

    #[test]
    fn g4b_validate_refuses_temp_home_and_files_and_accepts_a_project() {
        let home = std::env::home_dir().expect("home");
        assert_eq!(validate(Path::new("/"), &home), Err(WorkspaceError::Forbidden));
        assert_eq!(validate(&home, &home), Err(WorkspaceError::Forbidden));
        assert_eq!(validate(&std::env::temp_dir(), &home), Err(WorkspaceError::Forbidden));
        assert_eq!(validate(Path::new("relative"), &home), Err(WorkspaceError::PathInvalid));
        // A plain folder outside every refused place: this crate's own source folder.
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let folder = validate(&src, &home).expect("a project folder");
        assert!(folder.path.ends_with("/rf-code-app/src") && folder.is_valid());
        assert_eq!(validate(&src.join("main.rs"), &home), Err(WorkspaceError::PathInvalid), "a file");
        // The same folder through another spelling is the same identity.
        let again = validate(&src.join("..").join("src"), &home).expect("again");
        assert_eq!(again, folder);
    }
}
