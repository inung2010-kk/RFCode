//! ADR-0002 §2, §3, §4.4, §10 for the engine's session loop (GUARD3 #64 L1, #63 L2): the real
//! bridge and decoder around a fake `claude` compiled here from `FAKE`; the real Claude Code never
//! runs. `<exe>.mode` picks the script: `ok` answers each line with a text turn, `hooked` asks our
//! hook before its tool call, `unhooked` does not, `hang` starts a turn and never ends it.
#![cfg(unix)]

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
fn say(s: &str) { let mut o = std::io::stdout(); writeln!(o, "{s}").unwrap(); o.flush().unwrap(); }
fn main() {
    let me = std::env::current_exe().unwrap();
    let args: Vec<String> = std::env::args().collect();
    let sid = args[args.iter().position(|a| a == "--session-id").unwrap() + 1].clone();
    std::fs::write(format!("{}.cwd", me.display()), std::env::current_dir().unwrap().display().to_string()).unwrap();
    let mode = std::fs::read_to_string(format!("{}.mode", me.display())).unwrap();
    extern "C" { fn signal(sig: i32, handler: usize) -> usize; }
    if mode.trim() == "deaf" { unsafe { signal(2, 1) }; } // SIGINT ignored
    for line in std::io::stdin().lock().lines() {
        if line.unwrap().is_empty() { continue; }
        say(&format!(r##"{{"type":"system","subtype":"init","session_id":"{sid}","permissionMode":"default","model":"m","mcp_servers":[{{"name":"rfcode","status":"connected"}}]}}"##));
        let call = r##"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"a.txt"}}]}}"##;
        let res = r##"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"x"}]}}"##;
        match mode.trim() {
            "hang" => { std::thread::sleep(std::time::Duration::from_secs(60)); }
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
    fn drop(&mut self) {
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
    let h = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("ccs-{name}"));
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
    ClaudeSession::start(s, Box::new(|_| {})).unwrap()
}

fn turn(s: &mut ClaudeSession, cancel: bool) -> (Result<Ended, Code>, Vec<Event>) {
    let mut seen = Vec::new();
    let r = s.turn("hello", &|| cancel, &mut |e| seen.push(e));
    (r, seen)
}

#[test]
fn turns_are_shown_through_the_decoder_and_claude_runs_in_the_realpath_root() {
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
}

#[test]
fn a_tool_result_our_hook_did_not_see_ends_the_session() {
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
    // Stopped: the next turn cannot be sent.
    assert_eq!(turn(&mut s, false).0, Err(Code::Failed));
}

#[test]
fn cancel_interrupts_claude_and_shows_nothing_more() {
    let f = fake("hang", "hang");
    let mut s = open(&f, &f.h.join("work"));
    let t = Instant::now();
    let (r, seen) = turn(&mut s, true);
    assert_eq!(r, Ok(Ended::Cancelled));
    // SIGINT ended it, well before CANCEL_WAIT (5 s) would have.
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(seen.is_empty(), "{seen:?}");
}

#[test]
fn a_claude_that_ignores_sigint_still_shows_nothing_after_cancel() {
    let f = fake("deaf", "deaf");
    let mut s = open(&f, &f.h.join("work"));
    // Cancel as soon as anything was shown; the rest of the turn still arrives, hidden.
    let shown = std::cell::Cell::new(false);
    let mut seen = Vec::new();
    let r = s.turn("hello", &|| shown.get(), &mut |e| {
        shown.set(true);
        seen.push(e)
    });
    assert_eq!(r, Ok(Ended::Cancelled));
    assert!(matches!(seen[..], [Event::Started { .. }]), "{seen:?}");
}
