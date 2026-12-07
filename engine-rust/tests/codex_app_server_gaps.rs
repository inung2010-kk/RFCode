//! ADR-0003 test gaps 2-5 (FORGE review) against the mock in `common/mock_codex.rs`: no token anywhere in
//! `CODEX_HOME`, JSON-RPC errors and silence in the handshake, a child dying right after it, and malformed
//! notifications. Mock only: no real Codex, no account, no network.
#![cfg(unix)]

mod common;

use common::mock_codex::{esrch, file, leaks, parent_env, setup, KidGuard, Tok};
use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::codex_app_server::{AppServer, Error, REQUEST_TIMEOUT};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const INIT: &str = "on initialize\n> {\"id\":{ID},\"result\":{}}\n";
const THREAD: &str = "on thread/start\n> {\"id\":{ID},\"result\":{\"thread\":{\"id\":\"th_1\"}}}\n";
const TURN: &str = "on turn/start\n> {\"id\":{ID},\"result\":{\"turn\":{\"id\":\"tu_1\"}}}\n";
const DELTA: &str = "> {\"method\":\"item/agentMessage/delta\",\"params\":{\"delta\":\"ok\"}}\n";
const DONE: &str = "> {\"method\":\"turn/completed\",\"params\":{\"turn\":{\"status\":\"completed\"}}}\n";
/// "At once", against the 30 s request and the idle timeouts set below.
const SOON: Duration = Duration::from_secs(4);

fn start(exe: &Path, pin: &[u8; 32], home: &Path) -> Result<AppServer, Error> {
    AppServer::start(&Unlocked::for_tests(Kind::CodexAppServer), exe, pin, home, &Tok, parent_env())
}

fn walk(d: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out)
        } else {
            out.push(p)
        }
    }
}

/// No token and no path from the child's text in an error, in what it shows or in its code.
fn clean(e: Error) {
    let s = format!("{e:?} {}", e.code());
    assert_eq!(leaks(&s), 0, "{s}");
    assert!(!s.contains("/Users/") && !s.contains("auth.json"), "{s}");
}

/// Gap 2 (H, T10): after a whole session the mock leaves a log, a rollout and a sqlite-like file in
/// `CODEX_HOME` holding every argv, env and line the engine gave it; none holds `rfct_`.
#[test]
fn codex_home_holds_no_token_after_a_session() {
    let (exe, pin, home) = setup("gap2", &format!("{INIT}{THREAD}{TURN}{DELTA}{DONE}persist\n"));
    let mut s = start(&exe, &pin, &home).unwrap();
    let th = s.thread_start("gpt-test", &home).unwrap();
    s.turn(&th, "hi", &mut |_| {}).unwrap();
    s.shutdown();
    let mut files = Vec::new();
    walk(&home, &mut files);
    let names: Vec<String> = files.iter().map(|f| f.strip_prefix(&home).unwrap().display().to_string()).collect();
    assert_eq!(names.len(), 3, "log, rollout, sqlite: {names:?}");
    for f in &files {
        let bytes = std::fs::read(f).unwrap();
        assert!(bytes.len() > 100, "{f:?} holds the session");
        assert_eq!(leaks(&String::from_utf8_lossy(&bytes)), 0, "{f:?}");
    }
    assert!(file(&exe, "env").contains("rfct_"), "the mock did get the token");
}

/// A JSON-RPC error whose message mixes the token and a path (gap 3).
const RPC_ERR: &str =
    "> {\"id\":{ID},\"error\":{\"code\":-32000,\"message\":\"rfct_x /Users/me/.codex/auth.json\",\"data\":\"rfct_y\"}}\n";

/// Gap 3 (M): a JSON-RPC error to `initialize` or `thread/start` comes out as the fixed `codex_unavailable`
/// only, at once, and the session is over (a later call sends nothing).
#[test]
fn rpc_errors_in_the_handshake_are_fixed_codes() {
    let (exe, pin, home) = setup("gap3-init", &format!("on initialize\n{RPC_ERR}"));
    let t = Instant::now();
    let e = start(&exe, &pin, &home).err().unwrap();
    assert!(t.elapsed() < SOON);
    assert_eq!(e, Error::Unavailable);
    clean(e);
    let (exe, pin, home) = setup("gap3-thread", &format!("{INIT}on thread/start\n{RPC_ERR}"));
    let mut s = start(&exe, &pin, &home).unwrap();
    let t = Instant::now();
    let e = s.thread_start("gpt-test", &home).unwrap_err();
    assert!(t.elapsed() < SOON);
    assert_eq!(e, Error::Unavailable);
    clean(e);
    let sent = file(&exe, "in").lines().count();
    assert_eq!(s.thread_start("gpt-test", &home), Err(Error::Unavailable));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(file(&exe, "in").lines().count(), sent, "nothing more was sent");
}

/// Gap 3 (M): a child that never answers `initialize` ends at `REQUEST_TIMEOUT`, not before and not much later.
#[test]
fn a_silent_initialize_ends_at_the_request_timeout() {
    let (exe, pin, home) = setup("gap3-silent", "");
    let (tx, rx) = std::sync::mpsc::channel();
    let t = Instant::now();
    std::thread::spawn(move || tx.send(start(&exe, &pin, &home).err()).unwrap());
    let e = rx.recv_timeout(REQUEST_TIMEOUT + SOON * 2).expect("start did not end").unwrap();
    assert_eq!(e, Error::Unavailable);
    assert!(t.elapsed() >= REQUEST_TIMEOUT && t.elapsed() < REQUEST_TIMEOUT + SOON, "{:?}", t.elapsed());
}

/// Gap 4 (M): the child exits during `initialize`, right after it, or during `thread/start`. The call ends at
/// once with `codex_unavailable`; afterwards the leader and a SIGTERM-proof grandchild are gone (ESRCH) and
/// the engine left no file in `CODEX_HOME` or next to the mock.
#[test]
fn a_child_dying_in_the_handshake_ends_cleanly() {
    let cases = [
        ("gap4-init", "on initialize\npid\nkidhard\nexit\n".to_owned()),
        ("gap4-after-init", "on initialize\npid\nkidhard\n> {\"id\":{ID},\"result\":{}}\nexit\n".to_owned()),
        ("gap4-thread", format!("{INIT}on thread/start\npid\nkidhard\nexit\n")),
    ];
    for (name, script) in cases {
        let (exe, pin, home) = setup(name, &script);
        let _guard = KidGuard(exe.clone());
        let t = Instant::now();
        let r = start(&exe, &pin, &home).and_then(|mut s| s.thread_start("gpt-test", &home).map(|_| s));
        assert!(t.elapsed() < SOON, "{name}: {:?}", t.elapsed());
        let e = r.err().unwrap_or_else(|| panic!("{name}: no error"));
        assert_eq!(e, Error::Unavailable, "{name}");
        clean(e);
        let (leader, kid) = (file(&exe, "pid"), file(&exe, "kid"));
        assert!(!leader.is_empty() && !kid.is_empty(), "{name}");
        let t = Instant::now();
        while !(esrch(&exe, &leader) && esrch(&exe, &kid)) && t.elapsed() < SOON {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(esrch(&exe, &leader) && esrch(&exe, &kid), "{name}: the group is gone");
        let mut left = Vec::new();
        walk(exe.parent().unwrap(), &mut left);
        let mut left: Vec<String> = left.iter().map(|f| f.file_name().unwrap().to_string_lossy().into()).collect();
        left.sort();
        let want = ["codex-app-server", "codex-app-server.env", "codex-app-server.in", "codex-app-server.kid"];
        assert_eq!(left, [&want[..], &["codex-app-server.pid", "codex-app-server.script"]].concat(), "{name}");
    }
}

/// Gap 5 (M): malformed notifications in a turn. Each is either ignored (the turn goes on to `completed`) or
/// ends the turn with a fixed code; never a panic, a token in the error, or an event other than the text.
#[test]
fn malformed_notifications_are_ignored_or_fail_fixed() {
    let ok: Result<(), Error> = Ok(());
    let cases: [(&str, &str, Result<(), Error>); 8] = [
        ("delta-num", r#"{"method":"item/agentMessage/delta","params":{"delta":5}}"#, ok),
        ("delta-bare", r#"{"method":"item/agentMessage/delta"}"#, ok),
        ("method-num", r#"{"method":5,"params":{"delta":"rfct_m"}}"#, ok),
        ("done-no-turn", r#"{"method":"turn/completed","params":{}}"#, Err(Error::Unavailable)),
        ("done-status-num", r#"{"method":"turn/completed","params":{"turn":{"status":7}}}"#, Err(Error::Unavailable)),
        (
            "failed-err-str",
            r#"{"method":"turn/completed","params":{"turn":{"status":"failed","error":"rfct_e"}}}"#,
            Err(Error::Turn("unknown")),
        ),
        ("item-str", r#"{"method":"item/started","params":{"item":"rfct_i"}}"#, Err(Error::ToolsNotIsolated)),
        ("array", "[\"rfct_a\"]", Err(Error::Unavailable)),
    ];
    for (name, bad, want) in cases {
        let (exe, pin, home) = setup(&format!("gap5-{name}"), &format!("{INIT}{THREAD}{TURN}> {bad}\n{DELTA}{DONE}"));
        let mut s = start(&exe, &pin, &home).unwrap();
        s.set_turn_idle_timeout(SOON * 2);
        let th = s.thread_start("gpt-test", &home).unwrap();
        let mut text = Vec::new();
        let t = Instant::now();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            s.turn(&th, "hi", &mut |d| text.push(format!("{d:?}")))
        }));
        let r = r.unwrap_or_else(|_| panic!("{name}: the engine panicked"));
        assert!(t.elapsed() < SOON, "{name}: {:?}", t.elapsed());
        assert_eq!(r, want, "{name}");
        assert!(text.iter().all(|d| d.contains("\"ok\"")), "{name}: {text:?}");
        assert_eq!(text.len(), usize::from(r.is_ok()), "{name}: the delta after it only if ignored");
        if let Err(e) = r {
            clean(e);
        }
        s.shutdown();
        assert_eq!(leaks(&file(&exe, "in")), 0, "{name}: nothing echoed back");
    }
}
