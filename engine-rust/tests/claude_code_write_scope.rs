//! ADR-0002 T5b: the write path check (§4.2) on a real temporary folder, on the default
//! case-insensitive volume. Each case goes through the bridge the way our hook sends it.
#![cfg(unix)]

#[allow(dead_code)]
mod fake_claude;

use fake_claude::dir;
use rf_engine::provider::claude_code::bridge::{hex, new_key, Bridge, APPROVE_TIMEOUT};
use rf_engine::provider::claude_code::write_scope::{like, refusal};
use serde_json::json;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

/// `<t>/work` (the session folder, with `in.txt`) and `<t>/out` (with `secret.txt`), realpathed.
fn tree(name: &str) -> (PathBuf, PathBuf) {
    let t = dir(name);
    for d in ["work/sub", "out"] {
        fs::create_dir_all(t.join(d)).unwrap();
    }
    fs::write(t.join("work/in.txt"), "a").unwrap();
    fs::write(t.join("out/secret.txt"), "b").unwrap();
    let t = fs::canonicalize(t).unwrap();
    (t.join("work"), t.join("out"))
}

fn check(w: &Path, rel: &str) -> Option<String> {
    refusal(w, "Write", &json!({ "file_path": w.join(rel).to_str().unwrap() }))
}

#[test]
fn outside_and_odd_paths_are_refused() {
    let (w, out) = tree("out");
    let s = |p: &Path| json!({ "file_path": p.to_str().unwrap() });
    assert!(refusal(&w, "Write", &s(&out.join("secret.txt"))).is_some(), "outside");
    assert!(refusal(&w, "Write", &s(&w)).is_some(), "the folder itself");
    assert!(refusal(&w, "Edit", &json!({ "file_path": "in.txt" })).is_some(), "relative");
    assert!(refusal(&w, "Edit", &json!({ "file_path": 1 })).is_some(), "not a string");
    assert!(refusal(&w, "MultiEdit", &json!({})).is_some(), "no key");
    assert!(refusal(&w, "NotebookEdit", &s(&w.join("in.txt"))).is_some(), "notebook key");
    assert_eq!(refusal(&w, "NotebookEdit", &json!({ "notebook_path": w.join("n.ipynb").to_str() })), None);
    assert!(check(&w, "sub/../in.txt").is_some(), "..");
    assert!(check(&w, "a\nb").is_some(), "control character");
    assert!(check(&w, "sub").is_some(), "a folder");
    assert!(check(&w, "in.txt/x").is_some(), "not a folder on the way");
    let up = w.parent().unwrap().join("WORK/in.txt");
    assert!(refusal(&w, "Write", &s(&up)).is_some(), "case only differs: outside");
    let _sock = std::os::unix::net::UnixListener::bind(w.join("s.sock")).unwrap();
    assert!(check(&w, "s.sock").is_some(), "a socket");
    fs::create_dir(w.join("locked")).unwrap();
    fs::set_permissions(w.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let locked = check(&w, "locked/x");
    fs::set_permissions(w.join("locked"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(locked.is_some(), "lstat refused");
    fs::hard_link(out.join("secret.txt"), w.join("hard.txt")).unwrap();
    assert!(check(&w, "hard.txt").is_some(), "hard link");
    for ok in ["in.txt", "new.txt", "sub/new/deeper.txt", "CLAUDE.md", "보고서.md", "설정/config.txt", "git/hooks"]
    {
        assert_eq!(check(&w, ok), None, "{ok}");
    }
}

#[test]
fn protected_names_at_any_depth_and_in_any_case() {
    let (w, _) = tree("names");
    for bad in [
        ".claude/settings.json",
        ".CLAUDE/settings.json",
        "sub/.claude/settings.json",
        ".mcp.json",
        "sub/.MCP.JSON",
        ".git/hooks/pre-commit",
        ".Git/hooks/pre-commit",
        ".git/HOOKS/a/b",
        ".git/config",
        ".git/config/x",
        ".mcp.json/x",
        "sub/.git/config",
        "sub/.git/hooks/x",
        ".git/hoo\u{212A}s/pre-commit",
        ".git/hook\u{17f}/x",
        ".mcp.j\u{17f}on",
        ".git/con\u{fb01}g",
        ".git/설정",
    ] {
        assert!(check(&w, bad).is_some(), "{bad}");
    }
    for ok in [".git/HEAD", ".git/config.bak", ".github/hooks.yml", ".mcp.json.txt/x", "sub/.gitconfig", "hooks/.git"] {
        assert_eq!(check(&w, ok), None, "{ok}");
    }
    assert!(like("\u{212A}", "k") && like("\u{fb03}", "ffi") && !like("\u{fb03}", "ffis") && !like("가", "."));
}

#[test]
fn links_are_followed_from_where_they_are() {
    let (w, out) = tree("links");
    let t = w.parent().unwrap();
    symlink("../out", w.join("rel")).unwrap();
    symlink(&out, w.join("abs")).unwrap();
    symlink(t.join("out/gone.txt"), w.join("dangle")).unwrap();
    symlink(t.join("nowhere"), w.join("gonedir")).unwrap();
    symlink("in.txt", w.join("inlink")).unwrap();
    symlink("later.txt", w.join("indangle")).unwrap();
    symlink("loop2", w.join("loop1")).unwrap();
    symlink("loop1", w.join("loop2")).unwrap();
    // `up/..` folds to `work` as a string, but `up` leads into `out`, so `..` is `t`.
    symlink(&out, w.join("up")).unwrap();
    symlink("up/..", w.join("trick")).unwrap();
    symlink("sub/..", w.join("fine")).unwrap();
    fs::create_dir(w.join("sub/a")).unwrap();
    symlink("sub/a/..", w.join("parent")).unwrap();
    symlink("in.txt/../in.txt", w.join("notdir")).unwrap();
    symlink(".git", w.join("g")).unwrap();
    for bad in [
        "rel/secret.txt",
        "abs/x",
        "dangle",
        "gonedir/x.txt",
        "loop1",
        "trick/out/secret.txt",
        "g/hooks/x",
        "parent",
        "notdir",
    ] {
        assert!(check(&w, bad).is_some(), "{bad}");
    }
    for ok in ["inlink", "indangle", "fine/in.txt"] {
        assert_eq!(check(&w, ok), None, "{ok}");
    }
}

#[test]
fn the_hook_uses_it_for_write_tools_only() {
    let (w, out) = tree("hook");
    let key = new_key().unwrap();
    let b = Bridge::start(&dir("hooksock"), &w, key, Box::new(|_| {}), APPROVE_TIMEOUT).unwrap();
    let outside = json!({ "file_path": out.join("secret.txt").to_str().unwrap() });
    for (tool, denied) in [("Write", true), ("Edit", true), ("MultiEdit", true), ("Read", false), ("Grep", false)] {
        let req = fake_claude::hook_req("toolu_a", tool, &outside);
        let r = fake_claude::raw(&b.socket(), &hex(&key), req);
        assert_eq!(r["deny"].is_string(), denied, "{tool}");
    }
}
