//! ADR-0002 §2, §3, §4.4, §10 for the engine's session loop (GUARD3 #64 L1, #63 L2): the real
//! bridge and decoder around a fake `claude` compiled here from `FAKE`; the real Claude Code never
//! runs. `<exe>.mode` picks the script: `ok` answers each line with a text turn, `hooked` asks our
//! hook before its tool call, `unhooked` does not, `hang` starts a turn and never ends it.
#![cfg(unix)]

use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::claude_code::process::CANCEL_WAIT;
use rf_engine::provider::claude_code::session::{ClaudeSession, Ended, Start};
use rf_engine::provider::claude_code::stream::Event;
use rf_engine::provider::claude_code::Code;
use rf_engine::provider::Delta;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const FAKE: &str = r###"
use std::io::{BufRead, Read, Write};
static INT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn on_int(_: i32) { INT.store(true, std::sync::atomic::Ordering::SeqCst); }
fn now_ns() -> u128 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() }
fn say(s: &str) { let mut o = std::io::stdout(); writeln!(o, "{s}").unwrap(); o.flush().unwrap(); }
fn main() {
    let me = std::env::current_exe().unwrap();
    // Never outlive the test (GUARD3 #77 L2): gone with its parent, and gone after 90 s at most.
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || for _ in 0..450 {
        if std::os::unix::process::parent_id() != parent { std::process::exit(9); }
        std::thread::sleep(std::time::Duration::from_millis(200));
    });
    std::thread::spawn(|| { std::thread::sleep(std::time::Duration::from_secs(90)); std::process::exit(9); });
    let args: Vec<String> = std::env::args().collect();
    let sid = args[args.iter().position(|a| a == "--session-id").unwrap() + 1].clone();
    std::fs::write(format!("{}.cwd", me.display()), std::env::current_dir().unwrap().display().to_string()).unwrap();
    let mode = std::fs::read_to_string(format!("{}.mode", me.display())).unwrap();
    extern "C" { fn signal(sig: i32, handler: usize) -> usize; }
    // `hang` and `deaf*` note when SIGINT arrives in `.sigint` (wall clock, ns); `hang` then exits
    // as SIGINT's default would, `deaf*` go on as if it were ignored.
    if mode.trim() == "hang" || mode.trim().starts_with("deaf") {
        unsafe { signal(2, on_int as usize) };
        let (deaf, at) = (mode.trim().starts_with("deaf"), format!("{}.sigint", me.display()));
        std::thread::spawn(move || loop {
            if INT.load(std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(&at, now_ns().to_string()).unwrap();
                if deaf { return } else { std::process::exit(130) }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        });
    }
    // Written once SIGINT is set up: the tests send it only after this.
    std::fs::write(format!("{}.pid", me.display()), std::process::id().to_string()).unwrap();
    if mode.trim() == "stay" { std::thread::sleep(std::time::Duration::from_secs(30)); }
    for line in std::io::stdin().lock().lines() {
        if line.unwrap().is_empty() { continue; }
        say(&format!(r##"{{"type":"system","subtype":"init","session_id":"{sid}","permissionMode":"default","model":"m","mcp_servers":[{{"name":"rfcode","status":"connected"}}]}}"##));
        let call = r##"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"a.txt"}}]}}"##;
        let res = r##"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"x"}]}}"##;
        match mode.trim() {
            "hang" => { std::thread::sleep(std::time::Duration::from_secs(60)); }
            // Silent and deaf past the test's 60 s guard: only CANCEL_WAIT ends the turn.
            "deafhang" => { std::thread::sleep(std::time::Duration::from_secs(80)); }
            "eof" => std::process::exit(0),
            "flood" => {
                // 64 MiB with no newline, then silence past the test's 60 s guard: only the line cap
                // ends the turn (closing stdout would end it too, so it stays open).
                let mut o = std::io::stdout();
                for _ in 0..1024 { let _ = o.write_all(&[b'x'; 65536]); }
                let _ = o.flush();
                std::thread::sleep(std::time::Duration::from_secs(80));
            }
            "deaf" => {
                say(r##"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"a"}}}"##);
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            "hooked" | "unhooked" => {
                if mode.trim() == "hooked" {
                    let key = std::env::var("RF_BRIDGE_KEY").unwrap();
                    let mut c = std::os::unix::net::UnixStream::connect(std::env::var("RF_BRIDGE_SOCKET").unwrap()).unwrap();
                    writeln!(c, r##"{{"kind":"hook","tool_name":"Read","tool_input":{{"file_path":"a.txt"}},"tool_use_id":"toolu_1","key":"{key}"}}"##).unwrap();
                    let mut r = String::new();
                    std::io::BufReader::new(c).read_line(&mut r).unwrap();
                    assert!(r.contains(r#""deny":null"#), "{r}");
                }
                say(call);
                say(res);
            }
            _ => {}
        }
        say(r##"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hi"}}}"##);
        say(r##"{"type":"result","subtype":"success","is_error":false}"##);
    }
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}
"###;

struct Fake {
    h: PathBuf,
    exe: PathBuf,
    bridge: PathBuf,
}

impl Drop for Fake {
    /// Also on a failed or timed-out test: any fake still running from this test's path is killed, then
    /// its folders go (GUARD3 #77 L2).
    fn drop(&mut self) {
        // By path, not pid: a fake still held at exec (before it writes `.pid`) goes too.
        let _ = std::process::Command::new("/usr/bin/pkill").arg("-KILL").arg("-f").arg(&self.exe).status();
        let _ = fs::remove_dir_all(&self.h);
        let _ = fs::remove_dir_all(&self.bridge);
    }
}

fn fake(name: &str, mode: &str) -> Fake {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    let bin = BIN.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fake-claude-session");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("fake.rs"), FAKE).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let ok = std::process::Command::new(rustc).args(["-O", "-o", "fake", "fake.rs"]).current_dir(&dir).status();
        assert!(ok.unwrap().success());
        dir.join("fake")
    });
    let h = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("ccs-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&h);
    fs::create_dir_all(h.join("bin")).unwrap();
    fs::create_dir_all(h.join("work")).unwrap();
    let exe = h.join("bin/claude");
    fs::copy(bin, &exe).unwrap();
    fs::write(h.join("bin/claude.mode"), mode).unwrap();
    let bridge = PathBuf::from(format!("/tmp/rfb-{}-ccs-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&bridge);
    Fake { h, exe, bridge }
}

fn open(f: &Fake, root: &Path) -> ClaudeSession {
    let engine = Path::new(env!("CARGO_BIN_EXE_rf-engine"));
    let s = Start {
        claude: &f.exe,
        home: &f.h,
        engine,
        root,
        bridge_dir: &f.bridge,
        session_id: "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
        resume: false,
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
    };
    ClaudeSession::start(&Unlocked::for_tests(Kind::ClaudeCode), s, Box::new(|_| {})).unwrap()
}

/// The test body on its own thread: a stuck turn fails in 60 s instead of hanging the run (GUARD3 #77 L2).
fn within(body: fn()) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        body();
        let _ = tx.send(());
    });
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("test hung"),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("test failed"),
    }
}

/// A cancelled turn, with the wall clock (ns) of the first cancel request.
fn cancelled_turn(s: &mut ClaudeSession) -> (Result<Ended, Code>, Vec<Event>, u128) {
    let asked = std::cell::Cell::new(None);
    let mut seen = Vec::new();
    let cancel = || {
        if asked.get().is_none() {
            asked.set(Some(now_ns()));
        }
        true
    };
    let r = s.turn("hello", &cancel, &mut |e| seen.push(e));
    (r, seen, asked.get().unwrap())
}

fn now_ns() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}

/// The fake got SIGINT, so after it was ready (`.sigint` needs the handler set before `.pid`), and
/// after the cancel request, in the first half of the CANCEL_WAIT that request starts: a SIGINT sent
/// late but still before CANCEL_WAIT fails here (GUARD3 #119 L1).
fn assert_sigint_follows(f: &Fake, asked: u128) {
    let got: u128 = fs::read_to_string(f.h.join("bin/claude.sigint")).expect("no SIGINT").parse().unwrap();
    assert!(
        asked <= got && got - asked < (CANCEL_WAIT / 2).as_nanos(),
        "SIGINT {} ns after",
        got as i128 - asked as i128
    );
}

fn turn(s: &mut ClaudeSession, cancel: bool) -> (Result<Ended, Code>, Vec<Event>) {
    let mut seen = Vec::new();
    let r = s.turn("hello", &|| cancel, &mut |e| seen.push(e));
    (r, seen)
}

#[test]
fn turns_are_shown_through_the_decoder_and_claude_runs_in_the_realpath_root() {
    within(|| {
        let f = fake("ok", "ok");
        // Given through a link: `claude` gets the bridge's realpath, the folder the write check uses.
        let link = f.h.join("link");
        std::os::unix::fs::symlink(f.h.join("work"), &link).unwrap();
        let mut s = open(&f, &link);
        assert_eq!(s.root(), f.h.join("work"));
        for _ in 0..2 {
            let (r, seen) = turn(&mut s, false);
            assert_eq!(r, Ok(Ended::Done));
            assert!(matches!(&seen[0], Event::Started { model } if model == "m"), "{seen:?}");
            assert!(seen.iter().any(|e| matches!(e, Event::Delta(Delta::Text(t)) if t == "hi")), "{seen:?}");
            assert!(matches!(seen.last(), Some(Event::TurnEnd)), "{seen:?}");
        }
        assert_eq!(fs::read_to_string(f.h.join("bin/claude.cwd")).unwrap(), f.h.join("work").to_str().unwrap());
        drop(s);
        assert!(!f.bridge.exists(), "the bridge folder goes with the session");
    })
}

#[test]
fn a_tool_result_our_hook_did_not_see_ends_the_session() {
    within(|| {
        let f = fake("hooked", "hooked");
        let mut s = open(&f, &f.h.join("work"));
        let (r, seen) = turn(&mut s, false);
        assert_eq!(r, Ok(Ended::Done));
        assert!(seen.iter().any(|e| matches!(e, Event::ToolResult { id, .. } if id == "toolu_1")), "{seen:?}");

        let f = fake("unhooked", "unhooked");
        let mut s = open(&f, &f.h.join("work"));
        let (r, seen) = turn(&mut s, false);
        assert_eq!(r, Err(Code::GuardBypassed));
        assert!(!seen.iter().any(|e| matches!(e, Event::ToolResult { .. })), "{seen:?}");
        // Stopped once and reaped; a later drop signals nothing (#72 M2).
        assert!(!s.running());
        assert!(!alive(&f));
        // Stopped: the next turn cannot be sent.
        assert_eq!(turn(&mut s, false).0, Err(Code::Failed));
    })
}

#[test]
fn cancel_interrupts_claude_and_shows_nothing_more() {
    within(|| {
        let f = fake("hang", "hang");
        let mut s = open(&f, &f.h.join("work"));
        // Timed from a running fake, so a slow start under load is not counted.
        wait_pid(&f);
        let t = Instant::now();
        let (r, seen, asked) = cancelled_turn(&mut s);
        assert_eq!(r, Ok(Ended::Cancelled));
        // SIGINT ended it: without it the turn ends only at the CANCEL_WAIT deadline, set after `t`,
        // so any end before CANCEL_WAIT is SIGINT's. No fixed margin below it (GUARD3 #114).
        assert!(t.elapsed() < CANCEL_WAIT, "{:?}", t.elapsed());
        assert_sigint_follows(&f, asked);
        assert!(seen.is_empty(), "{seen:?}");
        assert!(!s.running());
    })
}

#[test]
fn a_claude_that_ignores_sigint_still_shows_nothing_after_cancel() {
    within(|| {
        let f = fake("deaf", "deaf");
        let mut s = open(&f, &f.h.join("work"));
        wait_pid(&f);
        // Cancel as soon as anything was shown; the rest of the turn still arrives, hidden.
        let shown = std::cell::Cell::new(false);
        let mut seen = Vec::new();
        let r = s.turn("hello", &|| shown.get(), &mut |e| {
            shown.set(true);
            seen.push(e)
        });
        assert_eq!(r, Ok(Ended::Cancelled));
        assert!(matches!(seen[..], [Event::Started { .. }]), "{seen:?}");
    })
}

fn wait_pid(f: &Fake) {
    let t = Instant::now();
    while !f.h.join("bin/claude.pid").exists() {
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn alive(f: &Fake) -> bool {
    let pid = fs::read_to_string(f.h.join("bin/claude.pid")).unwrap();
    std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn cancel_ends_by_cancel_wait_when_claude_ignores_sigint_and_stays_silent() {
    within(|| {
        let f = fake("deafhang", "deafhang");
        let mut s = open(&f, &f.h.join("work"));
        wait_pid(&f);
        let t = Instant::now();
        let (r, seen, asked) = cancelled_turn(&mut s);
        assert_eq!(r, Ok(Ended::Cancelled));
        // Not before the deadline (set after `t`, so never flaky); without it nothing ends the turn
        // before `within` reports a hang at 60 s. No fixed window (GUARD3 #119 L2).
        assert!(t.elapsed() >= CANCEL_WAIT, "{:?}", t.elapsed());
        assert_sigint_follows(&f, asked);
        assert!(seen.is_empty(), "{seen:?}");
        assert!(!s.running() && !alive(&f));
    })
}

#[test]
fn claude_exiting_without_a_result_fails_the_turn() {
    within(|| {
        let f = fake("eof", "eof");
        let mut s = open(&f, &f.h.join("work"));
        assert_eq!(turn(&mut s, false).0, Err(Code::Failed));
        assert!(!s.running());
    })
}

#[test]
fn a_line_without_end_fails_at_the_line_cap() {
    within(|| {
        let f = fake("flood", "flood");
        let mut s = open(&f, &f.h.join("work"));
        // No deadline: the turn waits for the cap's error. Without the cap nothing ends it before the
        // fake's 80 s, and `within` reports a hang at 60 s (GUARD3 #109 L3, #114).
        let r = s.turn("hello", &|| false, &mut |_| {});
        assert_eq!(r, Err(Code::Failed));
    })
}

#[test]
fn dropping_a_session_stops_claude() {
    within(|| {
        let f = fake("stay", "stay");
        let s = open(&f, &f.h.join("work"));
        wait_pid(&f);
        assert!(alive(&f));
        drop(s);
        assert!(!alive(&f), "claude is stopped and reaped on drop");
    })
}
