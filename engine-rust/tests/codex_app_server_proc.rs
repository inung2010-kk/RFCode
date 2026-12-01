//! ADR-0003 §5.1 and T10 (process side) against the mock in `common/mock_codex.rs`.
#![cfg(unix)]

mod common;

use common::mock_codex::{file, leaks, parent_env, setup, Tok, TOKEN};
use rf_engine::provider::codex_app_server::{Error, Proc, CONFIG};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

fn spawn(exe: &Path, pin: &[u8; 32], home: &Path) -> Result<Proc, Error> {
    Proc::spawn(exe, pin, home, &Tok, parent_env())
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
    let mut want: Vec<String> = vec!["arg --listen".into(), "arg stdio://".into()];
    for c in CONFIG {
        want.extend(["arg -c".to_owned(), format!("arg {c}")]);
    }
    want.extend([format!("env ACCESS_TOKEN={TOKEN}"), format!("env CODEX_HOME={}", home.display())]);
    want.extend(["env HOME=/h".to_owned(), "env PATH=/usr/bin:/bin".to_owned()]);
    want.sort();
    assert_eq!(got, want);
    assert_eq!(leaks(&env), 1, "env only");
    assert_eq!(leaks(&file(&exe, "in")), 0, "nothing we wrote");
    for e in std::fs::read_dir(&home).unwrap() {
        assert_eq!(leaks(&String::from_utf8_lossy(&std::fs::read(e.unwrap().path()).unwrap_or_default())), 0);
    }
    for e in [Error::Unavailable, Error::ToolsNotIsolated, Error::Cancelled, Error::Turn("unknown")] {
        assert_eq!(leaks(&format!("{e:?} {}", e.code())), 0);
    }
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
    assert!(!Path::new(&format!("{}.env", exe.display())).exists(), "nothing was started");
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

#[test]
fn a_hung_child_is_stopped_by_signal() {
    let (exe, pin, home) = setup("hang", "on ping\nhang\n");
    let mut p = spawn(&exe, &pin, &home).unwrap();
    p.send(&json!({"method": "ping"})).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    drop(p);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}
