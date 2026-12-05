//! ADR-0003 §5.1 and T10 (process side) against the mock in `common/mock_codex.rs`.
#![cfg(unix)]

mod common;

use common::mock_codex::{file, leaks, parent_env, setup, KidGuard, Tok, TOKEN};
use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::codex_app_server::{Error, Proc, CONFIG};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

fn spawn(exe: &Path, pin: &[u8; 32], home: &Path) -> Result<Proc, Error> {
    Proc::spawn(&Unlocked::for_tests(Kind::CodexAppServer), exe, pin, home, &Tok, parent_env())
}

/// T10: the token is in the child's env once and nowhere else; no log switch or other key passes.
#[test]
fn t10_token_only_in_env_and_no_log_variables() {
    let (exe, pin, home) = setup("t10", "on ping\n> {\"id\":{ID},\"result\":{}}\n");
    let mut p = spawn(&exe, &pin, &home).unwrap();
    p.send(&json!({"id": 1, "method": "ping"})).unwrap();
    assert_eq!(p.recv(Some(Duration::from_secs(10))).unwrap(), json!({"id": 1, "result": {}}));
    p.stop();
    let env = file(&exe, "env");
    let mut got: Vec<&str> = env.lines().filter(|l| !l.starts_with("env __CF")).collect();
    got.sort();
    let args = ["--listen", "stdio://"].into_iter().chain(CONFIG.iter().flat_map(|c| ["-c", *c]));
    let mut want: Vec<String> = args.map(|a| format!("arg {a}")).collect();
    want.extend([format!("env ACCESS_TOKEN={TOKEN}"), format!("env CODEX_HOME={}", home.display())]);
    want.extend(["env HOME=/h", "env PATH=/usr/bin:/bin"].map(String::from));
    want.sort();
    assert_eq!(got, want);
    assert_eq!(leaks(&env), 1, "env only");
    assert_eq!(leaks(&file(&exe, "in")), 0, "nothing we wrote");
    let home_files = std::fs::read_dir(&home).unwrap().flatten().map(|e| std::fs::read(e.path()).unwrap_or_default());
    assert!(home_files.map(|f| leaks(&String::from_utf8_lossy(&f))).all(|n| n == 0));
    let errs = [Error::Unavailable, Error::ToolsNotIsolated, Error::Cancelled, Error::Turn("unknown")];
    assert!(errs.iter().all(|e| leaks(&format!("{e:?} {}", e.code())) == 0));
}

#[test]
fn the_file_check_comes_before_any_start() {
    let (exe, pin, home) = setup("pin", "");
    let mut other = pin;
    other[0] ^= 1;
    assert!(matches!(spawn(&exe, &other, &home), Err(Error::Unavailable)));
    let link = exe.with_file_name("link");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    assert!(matches!(spawn(&link, &pin, &home), Err(Error::Unavailable)));
    let open = exe.with_file_name("open");
    std::fs::copy(&exe, &open).unwrap();
    std::fs::set_permissions(&open, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    assert!(matches!(spawn(&open, &pin, &home), Err(Error::Unavailable)));
    assert!(matches!(spawn(&exe.with_file_name("none"), &pin, &home), Err(Error::Unavailable)));
    let dir = std::fs::read_dir(exe.parent().unwrap()).unwrap();
    assert!(dir.flatten().all(|e| !e.path().to_string_lossy().ends_with(".env")), "nothing was started");
}

#[test]
fn spawn_needs_the_codex_proof() {
    let (exe, pin, home) = setup("proof", "");
    let claude = Unlocked::for_tests(Kind::ClaudeCode);
    assert!(matches!(Proc::spawn(&claude, &exe, &pin, &home, &Tok, parent_env()), Err(Error::Unavailable)));
    let dir = std::fs::read_dir(exe.parent().unwrap()).unwrap();
    assert!(dir.flatten().all(|e| !e.path().to_string_lossy().ends_with(".env")), "nothing was started");
}

#[test]
fn bad_lines_and_exit_end_the_stream() {
    for (name, out) in [("garbage", "> not json"), ("array", "> [1]"), ("scalar", "> 3")] {
        let (exe, pin, home) = setup(name, &format!("on ping\n{out}\n> {{\"id\":1}}\n"));
        let mut p = spawn(&exe, &pin, &home).unwrap();
        p.send(&json!({"method": "ping"})).unwrap();
        assert_eq!(p.recv(Some(Duration::from_secs(10))), Err(Error::Unavailable), "{name}");
    }
    let (exe, pin, home) = setup("quiet", "");
    let mut p = spawn(&exe, &pin, &home).unwrap();
    assert_eq!(p.recv(Some(Duration::from_millis(200))), Err(Error::Unavailable), "timeout");
    p.stop();
    assert_eq!(p.recv(None), Err(Error::Unavailable), "after exit");
    assert_eq!(p.send(&json!({})), Err(Error::Unavailable), "stdin closed");
}

/// GUARD3 M1, L-A: whether the leader exits on stdin EOF or hangs, and even if the grandchild
/// ignores SIGTERM (so the last group SIGKILL is needed), nothing outlives stop.
#[test]
fn stop_ends_the_whole_group() {
    let cases = [("eof", "on ping\nkid\n"), ("hang", "on ping\nkid\nhang\n"), ("hard", "on ping\nkidhard\n")];
    for (name, script) in cases {
        let (exe, pin, home) = setup(&format!("group-{name}"), script);
        let _guard = KidGuard(exe.clone());
        let mut p = spawn(&exe, &pin, &home).unwrap();
        p.send(&json!({"method": "ping"})).unwrap();
        let t = Instant::now();
        while file(&exe, "kid").is_empty() {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(p);
        assert!(t.elapsed() < Duration::from_secs(15), "{name}: {:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(300)); // launchd reaps the orphan
        let mut kill0 = std::process::Command::new("/bin/kill");
        let alive = kill0.args(["-0", &file(&exe, "kid")]).stderr(std::process::Stdio::null()).status().unwrap();
        assert!(!alive.success(), "{name}: grandchild alive after stop");
    }
}
