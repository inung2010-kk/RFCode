//! Filesystem-level checks for the G4-B path policy. Fixtures live under the repo `target/`, not
//! the system temp directory, so the forbidden-temp rule is exercised on purpose and not bypassed.

use std::fs;
use std::fs::hard_link;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rf_path_policy::{
    bind_startup, capture_startup, validate_selection, PathError, WorkspaceRoot, MAX_BRANCH_BYTES,
    MAX_HEAD_BYTES, MAX_PATH_BYTES,
};

static NEXT: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    base: PathBuf,
    home: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        fs::create_dir_all(&target).unwrap();
        let base = fs::canonicalize(target)
            .unwrap()
            .join("path-policy-tests")
            .join(format!(
                "{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let home = base.join("home");
        let root = home.join("Projects/App");
        fs::create_dir_all(&root).unwrap();
        Self { base, home, root }
    }

    fn selected(&self) -> rf_path_policy::SelectedRoot {
        validate_selection(&self.root, &self.home).unwrap()
    }

    fn bound(&self) -> WorkspaceRoot {
        bind_startup(&self.selected()).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn selection_rejects_forbidden_home_temp_and_protected_components() {
    let fx = Fixture::new("selection");
    for forbidden in [
        Path::new("/"),
        Path::new("/System"),
        Path::new("/tmp"),
        fx.home.as_path(),
    ] {
        assert_eq!(
            validate_selection(forbidden, &fx.home).unwrap_err(),
            PathError::Forbidden,
            "{forbidden:?}"
        );
    }
    let library = fx.home.join("Library");
    fs::create_dir_all(&library).unwrap();
    assert_eq!(
        validate_selection(&library, &fx.home).unwrap_err(),
        PathError::Forbidden
    );
    // `/home/Library2` is a sibling, not `Library`: a string prefix check would wrongly reject it.
    let library2 = fx.home.join("Library2");
    fs::create_dir_all(&library2).unwrap();
    assert!(validate_selection(&library2, &fx.home).is_ok());

    let git = fx.home.join("Projects/.git");
    fs::create_dir_all(&git).unwrap();
    assert_eq!(
        validate_selection(&git, &fx.home).unwrap_err(),
        PathError::Protected
    );
    let env = fx.home.join("Projects/.env.local");
    fs::create_dir_all(&env).unwrap();
    assert_eq!(
        validate_selection(&env, &fx.home).unwrap_err(),
        PathError::Protected
    );

    let temp = std::env::temp_dir().join(format!(
        "rf-path-policy-temp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&temp).unwrap();
    assert_eq!(
        validate_selection(&temp, &fx.home).unwrap_err(),
        PathError::Forbidden
    );
    let _ = fs::remove_dir_all(&temp);

    let missing = fx.home.join("Projects/missing");
    assert_eq!(
        validate_selection(&missing, &fx.home).unwrap_err(),
        PathError::Missing
    );
    let file = fx.home.join("Projects/file");
    write(&file, b"x");
    assert_eq!(
        validate_selection(&file, &fx.home).unwrap_err(),
        PathError::Invalid
    );
    assert_eq!(
        validate_selection(Path::new("relative"), &fx.home).unwrap_err(),
        PathError::Invalid
    );
    let long = format!("/{}", "a".repeat(MAX_PATH_BYTES));
    assert_eq!(
        validate_selection(Path::new(&long), &fx.home).unwrap_err(),
        PathError::Invalid
    );

    let selected = fx.selected();
    assert_eq!(selected.path(), fs::canonicalize(&fx.root).unwrap());
    let id = selected.identity();
    assert!(id.dev.bytes().all(|b| b.is_ascii_digit()));
    assert!(id.ino.bytes().all(|b| b.is_ascii_digit()));
    assert!(id.birth_sec.bytes().all(|b| b.is_ascii_digit()));
    assert!(id.birth_nsec < 1_000_000_000);
}

#[test]
fn selection_rejects_case_variants_of_home_library_and_trash() {
    let fx = Fixture::new("case-variants");
    let library = fx.home.join("library");
    fs::create_dir_all(&library).unwrap();
    assert_eq!(
        validate_selection(&library, &fx.home).unwrap_err(),
        PathError::Forbidden
    );
    let trash = fx.home.join(".trash");
    fs::create_dir_all(&trash).unwrap();
    assert_eq!(
        validate_selection(&trash, &fx.home).unwrap_err(),
        PathError::Forbidden
    );
    // A sibling with the same prefix is not the protected folder.
    let sibling = fx.home.join("library2");
    fs::create_dir_all(&sibling).unwrap();
    assert!(validate_selection(&sibling, &fx.home).is_ok());
}

#[test]
fn home_directories_allow_korean_and_cjk_but_reject_library_variants() {
    let fx = Fixture::new("home-cjk");
    for dir in [
        "프로젝트",
        "프로젝트/RFCode",
        "작업실",
        "작업실/Winter",
        "개발폴더/RFCode",
        "테스트",
        "가나다라마바사",
        "日本語/app",
    ] {
        let path = fx.home.join(dir);
        fs::create_dir_all(&path).unwrap();
        assert!(validate_selection(&path, &fx.home).is_ok(), "{dir}");
    }

    // A fresh fixture per spelling also works on a case-sensitive volume.
    for name in ["Library", "library", "LIBRARY", "LiBrArY"] {
        let fx = Fixture::new("home-library");
        let path = fx.home.join(name);
        fs::create_dir_all(&path).unwrap();
        assert_eq!(
            validate_selection(&path, &fx.home).unwrap_err(),
            PathError::Forbidden,
            "{name}"
        );
    }
    let fx = Fixture::new("home-library-sub");
    let sub = fx.home.join("library/sub");
    fs::create_dir_all(&sub).unwrap();
    assert_eq!(
        validate_selection(&sub, &fx.home).unwrap_err(),
        PathError::Forbidden
    );

    for name in [".Trash", ".trash"] {
        let fx = Fixture::new("home-trash");
        let path = fx.home.join(name);
        fs::create_dir_all(&path).unwrap();
        assert_eq!(
            validate_selection(&path, &fx.home).unwrap_err(),
            PathError::Forbidden,
            "{name}"
        );
    }
    for name in [".Kube", ".ſsh"] {
        let fx = Fixture::new("home-alias");
        let path = fx.home.join(name);
        fs::create_dir_all(&path).unwrap();
        assert_eq!(
            validate_selection(&path, &fx.home).unwrap_err(),
            PathError::Forbidden,
            "{name}"
        );
    }
}

#[test]
fn selection_resolves_the_initial_symlink_but_rejects_a_forbidden_target() {
    let fx = Fixture::new("selection-link");
    let link = fx.home.join("Projects/link");
    symlink(&fx.root, &link).unwrap();
    assert_eq!(
        validate_selection(&link, &fx.home).unwrap().path(),
        fs::canonicalize(&fx.root).unwrap()
    );
    let bad = fx.home.join("Projects/bad");
    symlink("/System", &bad).unwrap();
    assert_eq!(
        validate_selection(&bad, &fx.home).unwrap_err(),
        PathError::Forbidden
    );
    let looped = fx.home.join("Projects/loop");
    symlink(&looped, &looped).unwrap();
    assert_eq!(
        validate_selection(&looped, &fx.home).unwrap_err(),
        PathError::Unavailable
    );
}

#[test]
fn bind_and_revalidate_detect_a_replaced_or_renamed_root() {
    let fx = Fixture::new("bind");
    let selected = fx.selected();
    let root = bind_startup(&selected).unwrap();
    root.revalidate().unwrap();
    assert_eq!(root.path(), selected.path());
    assert_eq!(root.identity(), selected.identity());

    let old = fx.home.join("Projects/App-old");
    fs::rename(&fx.root, &old).unwrap();
    fs::create_dir_all(&fx.root).unwrap();
    assert!(matches!(bind_startup(&selected), Err(PathError::Changed)));
    assert_eq!(root.revalidate().unwrap_err(), PathError::Changed);

    let fx2 = Fixture::new("bind-delete");
    let root2 = fx2.bound();
    fs::remove_dir_all(&fx2.root).unwrap();
    assert!(matches!(
        root2.revalidate(),
        Err(PathError::Changed | PathError::Unavailable)
    ));
}

#[test]
fn preview_accepts_regular_missing_and_unicode_without_reading_bytes() {
    let fx = Fixture::new("preview-ok");
    write(&fx.root.join("docs/a.txt"), b"hello");
    write(&fx.root.join("한글 파일.txt"), b"hello");
    let root = fx.bound();
    let preview = root.preview("docs/a.txt").unwrap();
    assert_eq!(preview.path(), fx.root.join("docs/a.txt"));
    assert!(preview.exists());
    assert!(preview.leaf_identity().is_some());
    assert_eq!(preview.root_identity(), root.identity());
    assert!(root.preview("한글 파일.txt").unwrap().exists());
    let missing = root.preview("docs/new.txt").unwrap();
    assert!(!missing.exists());
    assert!(missing.leaf_identity().is_none());
    assert_eq!(
        root.preview("missing/child").unwrap_err(),
        PathError::Missing
    );
    assert_eq!(root.preview("docs").unwrap_err(), PathError::Invalid);
    for outside in ["../x", "/etc/passwd", "a/../b", ".."] {
        assert_eq!(
            root.preview(outside).unwrap_err(),
            PathError::Outside,
            "{outside:?}"
        );
    }
    for bad in ["a//b", "a/./b", "a/", ".", "a/\0b"] {
        assert_eq!(
            root.preview(bad).unwrap_err(),
            PathError::Invalid,
            "{bad:?}"
        );
    }
    for protected in [
        ".git/config",
        "dir/.env.local",
        ".claude/settings.json",
        "x/.mcp.json",
    ] {
        assert_eq!(
            root.preview(protected).unwrap_err(),
            PathError::Protected,
            "{protected}"
        );
    }
}

#[test]
fn preview_rejects_symlink_hardlink_special_and_directory_leaves() {
    let fx = Fixture::new("preview-bad");
    write(&fx.root.join("real.txt"), b"hello");
    fs::create_dir_all(fx.root.join("docs")).unwrap();
    symlink("real.txt", fx.root.join("link.txt")).unwrap();
    hard_link(fx.root.join("real.txt"), fx.root.join("hard.txt")).unwrap();
    let fifo = fx.root.join("fifo");
    let status = std::process::Command::new("/usr/bin/mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    let root = fx.bound();
    assert_eq!(root.preview("link.txt").unwrap_err(), PathError::Symlink);
    assert_eq!(root.preview("hard.txt").unwrap_err(), PathError::Hardlink);
    assert_eq!(root.preview("fifo").unwrap_err(), PathError::Invalid);
    assert_eq!(root.preview("docs").unwrap_err(), PathError::Invalid);
}

#[test]
fn preview_rechecks_the_root_at_start_and_end() {
    let fx = Fixture::new("preview-race");
    write(&fx.root.join("a.txt"), b"x");
    let root = fx.bound();
    fs::rename(&fx.root, fx.home.join("Projects/App-old")).unwrap();
    assert_eq!(root.preview("a.txt").unwrap_err(), PathError::Changed);
}

#[test]
fn branch_reads_only_a_plain_bounded_head() {
    let fx = Fixture::new("branch");
    let root = fx.bound();
    assert_eq!(root.branch().unwrap(), None);
    fs::create_dir_all(fx.root.join(".git")).unwrap();
    write(&fx.root.join(".git/HEAD"), b"ref: refs/heads/main\n");
    assert_eq!(root.branch().unwrap().as_deref(), Some("main"));
    write(&fx.root.join(".git/HEAD"), b"ref: refs/heads/feature/x\r\n");
    assert_eq!(root.branch().unwrap().as_deref(), Some("feature/x"));
    write(
        &fx.root.join(".git/HEAD"),
        b"0123456789abcdef0123456789abcdef01234567\n",
    );
    assert_eq!(root.branch().unwrap(), None);
    write(&fx.root.join(".git/HEAD"), b"ref: refs/heads/a..b\n");
    assert_eq!(root.branch().unwrap(), None);
    write(&fx.root.join(".git/HEAD"), vec![b'r'; 4097].as_slice());
    assert_eq!(root.branch().unwrap(), None);

    let outside = fx.root.join("outside");
    write(&outside, b"ref: refs/heads/main\n");
    fs::remove_file(fx.root.join(".git/HEAD")).unwrap();
    symlink(&outside, fx.root.join(".git/HEAD")).unwrap();
    assert_eq!(root.branch().unwrap(), None);
    fs::remove_file(fx.root.join(".git/HEAD")).unwrap();
    hard_link(&outside, fx.root.join(".git/HEAD")).unwrap();
    assert_eq!(root.branch().unwrap(), None);
    fs::remove_file(fx.root.join(".git/HEAD")).unwrap();

    fs::remove_dir_all(fx.root.join(".git")).unwrap();
    write(&fx.root.join(".git"), b"gitdir: /elsewhere\n");
    assert_eq!(root.branch().unwrap(), None);
    fs::remove_file(fx.root.join(".git")).unwrap();
    let git_link = fx.root.join("git-link");
    fs::create_dir_all(&git_link).unwrap();
    write(&git_link.join("HEAD"), b"ref: refs/heads/main\n");
    symlink(&git_link, fx.root.join(".git")).unwrap();
    assert_eq!(root.branch().unwrap(), None);
}

#[test]
fn head_limits_are_exact_at_the_boundaries() {
    // A mutation that raises MAX_HEAD_BYTES no longer hides behind MAX_BRANCH_BYTES.
    assert_eq!(MAX_HEAD_BYTES, 4096);
    assert_eq!(MAX_BRANCH_BYTES, 256);
    let fx = Fixture::new("head-limits");
    let root = fx.bound();
    fs::create_dir_all(fx.root.join(".git")).unwrap();
    let max_branch = "b".repeat(MAX_BRANCH_BYTES);
    write(
        &fx.root.join(".git/HEAD"),
        format!("ref: refs/heads/{max_branch}\n").as_bytes(),
    );
    assert_eq!(root.branch().unwrap().as_deref(), Some(max_branch.as_str()));
    let too_long = format!("ref: refs/heads/{}c\n", "b".repeat(MAX_BRANCH_BYTES));
    write(&fx.root.join(".git/HEAD"), too_long.as_bytes());
    assert_eq!(root.branch().unwrap(), None);
    write(
        &fx.root.join(".git/HEAD"),
        vec![b'x'; MAX_HEAD_BYTES as usize].as_slice(),
    );
    assert_eq!(root.branch().unwrap(), None);
    write(
        &fx.root.join(".git/HEAD"),
        vec![b'x'; MAX_HEAD_BYTES as usize + 1].as_slice(),
    );
    assert_eq!(root.branch().unwrap(), None);
}

#[test]
fn a_root_without_search_permission_is_unavailable() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new("permission");
    let original = fs::metadata(&fx.root).unwrap().permissions();
    let mut denied = original.clone();
    denied.set_mode(0o000);
    fs::set_permissions(&fx.root, denied).unwrap();
    let result = validate_selection(&fx.root, &fx.home);
    fs::set_permissions(&fx.root, original).unwrap();
    assert_eq!(result.unwrap_err(), PathError::Unavailable);
}

#[test]
fn identity_is_stable_and_a_captured_startup_is_local() {
    let fx = Fixture::new("identity");
    let selected = fx.selected();
    let first = selected.identity().clone();
    let selected_again = fx.selected();
    assert_eq!(selected_again.identity(), &first);
    let root = bind_startup(&selected).unwrap();
    assert_eq!(root.identity(), &first);
    assert!(capture_startup().is_ok());
}
