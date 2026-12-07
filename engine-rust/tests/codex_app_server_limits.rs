//! ADR-0003 §5.1 pipe limits against the mock in `common/mock_codex.rs`: the 8 MiB line cap, a stderr flood,
//! and a child that dies mid-turn. Mock only: no real Codex, no account, no network.
#![cfg(unix)]

mod common;

use common::mock_codex::{esrch, file, leaks, parent_env, setup, sweep, KidGuard, Tok};
use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::codex_app_server::{AppServer, Error, Proc, MAX_LINE_BYTES};
use rf_engine::provider::Delta;
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

const HELLO: &str = "on initialize\n> {\"id\":{ID},\"result\":{}}\n\
    on thread/start\n> {\"id\":{ID},\"result\":{\"thread\":{\"id\":\"th_1\"}}}\n\
    on turn/start\n> {\"id\":{ID},\"result\":{\"turn\":{\"id\":\"tu_1\"}}}\n";
const STARTED: &str = "> {\"method\":\"turn/started\",\"params\":{\"turn\":{\"id\":\"tu_1\"}}}\n";
const DELTA: &str = "> {\"method\":\"item/agentMessage/delta\",\"params\":{\"delta\":\"ok\"}}\n";
const DONE: &str = "> {\"method\":\"turn/completed\",\"params\":{\"turn\":{\"status\":\"completed\"}}}\n";

fn codex() -> Unlocked {
    Unlocked::for_tests(Kind::CodexAppServer)
}

/// The one time bound of these tests (#114 L2): "at once", against timeouts set to twice or more of it.
const SOON: Duration = Duration::from_secs(4);

/// (1) A reply of exactly `MAX_LINE_BYTES` (newline included) passes whole; one byte more ends the stream.
#[test]
fn the_line_cap_is_exact() {
    let script = format!("on ping\nline {MAX_LINE_BYTES}\n> {{\"id\":2,\"result\":{{}}}}\n");
    let (exe, pin, home) = setup("cap-fit", &script);
    let mut p = Proc::spawn(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    p.send(&json!({"id": 1, "method": "ping"})).unwrap();
    let v = p.recv(Some(Duration::from_secs(20))).unwrap();
    let pad = v["result"]["pad"].as_str().unwrap();
    assert_eq!(serde_json::to_vec(&v).unwrap().len() + 1, MAX_LINE_BYTES, "the whole line, newline included");
    assert!(pad.bytes().all(|b| b == b'a'));
    assert_eq!(p.recv(Some(Duration::from_secs(10))).unwrap(), json!({"id": 2, "result": {}}), "still open");
    let script = format!("on ping\nline {}\n> {{\"id\":2,\"result\":{{}}}}\n", MAX_LINE_BYTES + 1);
    let (exe, pin, home) = setup("cap-over", &script);
    let mut p = Proc::spawn(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    p.send(&json!({"id": 1, "method": "ping"})).unwrap();
    let e = p.recv(Some(SOON * 5));
    assert_eq!(e, Err(Error::Unavailable), "one byte over");
    assert_eq!(leaks(&format!("{e:?}")), 0);
    assert_eq!(p.recv(Some(Duration::from_secs(1))), Err(Error::Unavailable), "and nothing after it");
}

/// (1) A line that never ends is cut at the cap: the reader stops and drops the pipe (so the child sees it
/// break near the cap, not after 64 MiB), and `recv` says so at once instead of at its timeout.
#[test]
fn an_endless_line_is_read_only_up_to_the_cap() {
    let (exe, pin, home) = setup("cap-flood", &format!("on ping\nflood {}\n", 64 << 20));
    let mut p = Proc::spawn(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    p.send(&json!({"id": 1, "method": "ping"})).unwrap();
    let t = Instant::now();
    let e = p.recv(Some(SOON * 2));
    assert_eq!(e, Err(Error::Unavailable));
    assert_eq!(leaks(&format!("{e:?}")), 0);
    assert!(t.elapsed() < SOON, "ended by the cap, not the timeout: {:?}", t.elapsed());
    let mut wrote = file(&exe, "wrote");
    while wrote.is_empty() && t.elapsed() < SOON * 2 {
        std::thread::sleep(Duration::from_millis(20));
        wrote = file(&exe, "wrote");
    }
    let wrote: usize = wrote.trim().parse().expect("the child saw the pipe break");
    assert!(wrote <= MAX_LINE_BYTES + (1 << 20), "read {wrote} bytes of one line");
    p.stop();
}

const FLOOD: usize = 4 << 20; // far over the 64 KiB pipe buffer
const CHILD: &str = "RF_TEST_CODEX_STDERR_CHILD";

/// The flood turn; in a child test process so the parent can read every byte it wrote to stdout/stderr.
#[test]
fn stderr_flood_turn() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let (exe, pin, home) = setup("err-flood", &format!("{HELLO}on turn/start\nerrflood {FLOOD}\n{DELTA}{DONE}"));
    let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    s.set_turn_idle_timeout(SOON);
    let th = s.thread_start("gpt-test", &home).unwrap();
    let mut events = Vec::new();
    let r = s.turn(&th, "hi", &mut |d| events.push(format!("{d:?}")));
    s.shutdown();
    assert_eq!((r, events), (Ok(()), vec![format!("{:?}", Delta::Text("ok".into()))]));
}

/// (2) A child that writes MiBs of token lines to stderr: the turn still ends normally (the pipe is drained,
/// no deadlock), and the token is in no event, error or line the engine process wrote anywhere.
#[test]
fn a_stderr_flood_neither_blocks_nor_leaks() {
    let me = std::env::current_exe().unwrap();
    let out = std::process::Command::new(me)
        .args(["--exact", "stderr_flood_turn", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{stdout}\n{}", stderr.replace("rfct_", "[token]"));
    assert!(stdout.contains("1 passed"), "the child ran the turn: {stdout}");
    let exe = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join("cx-err-flood/codex-app-server");
    let wrote: usize = file(&exe, "errwrote").trim().parse().unwrap();
    assert!(wrote >= FLOOD, "the mock wrote it all: {wrote}");
    assert_eq!((leaks(&stdout), leaks(&stderr)), (0, 0), "no token in the engine's output or log");
    assert_eq!(leaks(&file(&exe, "in")), 0, "nor in what the engine sent back");
}

/// (3) The child exits after `turn/started` with no `turn/completed`: the turn ends `Unavailable` at once
/// (not at the idle timeout), the session is marked broken (the next turn fails before a byte is sent, #114 L1),
/// and after shutdown the leader and a grandchild that ignores SIGTERM are both gone (ESRCH).
#[test]
fn a_child_that_dies_mid_turn_ends_the_turn_and_leaves_nothing() {
    let script = format!("{HELLO}on turn/start\npid\nkidhard\ntap\n{STARTED}{DELTA}exit\n");
    let (exe, pin, home) = setup("mid-exit", &script);
    let _guard = KidGuard(exe.clone());
    let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    s.set_turn_idle_timeout(SOON * 3);
    let th = s.thread_start("gpt-test", &home).unwrap();
    let (mut text, t) = (Vec::new(), Instant::now());
    let e = s.turn(&th, "hi", &mut |d| text.push(format!("{d:?}")));
    assert_eq!(e, Err(Error::Unavailable));
    assert_eq!(leaks(&format!("{e:?}")), 0);
    assert!(t.elapsed() < SOON, "ended by the exit, not the idle timeout: {:?}", t.elapsed());
    assert_eq!(text.len(), 1, "the delta before the exit only");
    let t = Instant::now();
    assert_eq!(s.turn(&th, "again", &mut |_| panic!("no event")), Err(Error::Unavailable));
    assert!(t.elapsed() < SOON, "the next turn fails at once: {:?}", t.elapsed());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(file(&exe, "tap"), "", "nothing more was written to the dead child");
    s.shutdown();
    let (leader, kid) = (file(&exe, "pid"), file(&exe, "kid"));
    assert!(!leader.is_empty() && !kid.is_empty());
    let t = Instant::now();
    while !(esrch(&exe, &leader) && esrch(&exe, &kid)) && t.elapsed() < SOON {
        std::thread::sleep(Duration::from_millis(50)); // launchd reaps the orphaned grandchild
    }
    assert!(esrch(&exe, &leader), "the leader is reaped");
    assert!(esrch(&exe, &kid), "the grandchild that ignores SIGTERM is killed with the group");
}

/// #114 L2: ESRCH is read as errno. Our own pid and pid 1 (EPERM: alive, not ours) are not gone; a reaped
/// child is.
#[test]
fn esrch_is_the_errno_only() {
    let (exe, _, _) = setup("esrch", "");
    let mut c = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let dead = c.id().to_string();
    c.wait().unwrap();
    let me = std::process::id().to_string();
    assert_eq!([esrch(&exe, &me), esrch(&exe, "1"), esrch(&exe, &dead)], [false, false, true]);
}

/// #114 L1: the sweep removes a dead run's mock and build dir, keeps a live owner's and other names, and
/// this process left no mock of its own behind.
#[test]
fn the_sweep_removes_only_dead_runs() {
    let (exe, _, _) = setup("sweep", "");
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for n in [format!("mock-codex-{}", std::process::id()), format!("mock-codex-src-{}", std::process::id())] {
        assert!(!tmp.join(n).exists(), "ours is removed after the build");
    }
    let d = tmp.join("sweep-dir");
    let _ = std::fs::remove_dir_all(&d);
    let mut c = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let dead = c.id();
    c.wait().unwrap();
    let names = [format!("mock-codex-{dead}"), format!("mock-codex-src-{dead}"), "mock-codex-1".into()];
    let keep = [format!("mock-codex-{}", std::process::id()), "mock-codex-x".into(), format!("cx-{dead}")];
    for n in names.iter().chain(&keep) {
        std::fs::create_dir_all(d.join(n)).unwrap();
    }
    sweep(&d, &exe);
    let left: Vec<bool> = names.iter().chain(&keep).map(|n| d.join(n).exists()).collect();
    assert_eq!(left, [false, false, true, true, true, true]);
}
