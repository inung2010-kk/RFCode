//! ADR-0002 §6 / T9 and §7 / T8 end to end (FORGE gaps 1 and 6): a fake HOME whose `~/.claude*` is
//! all tripwires: FIFOs, which tell us if anything opens them, and mode 000 files, which nothing can
//! read and whose mode, size and atime (an aid only: noatime/relatime) must stay. A fake `claude`
//! compiled here runs the real `rf-engine bridge-hook` and says key-shaped words on every channel.
#![cfg(unix)]

use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::claude_code::process::argv;
use rf_engine::provider::claude_code::session::{ClaudeSession, Ended, Start};
use rf_engine::provider::claude_code::stream::Event;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use std::{fs, thread};

const SECRET: &str = "sk-ant-api03-FAKEFAKEFAKEFAKE0000";
const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";
const FAKE: &str = r###"
use std::io::{BufRead, Write};
fn say(s: &str) { let mut o = std::io::stdout(); writeln!(o, "{s}").unwrap(); o.flush().unwrap(); }
fn main() {
    let me = std::env::current_exe().unwrap().display().to_string();
    let s = "sk-ant-api03-FAKEFAKEFAKEFAKE0000";
    eprintln!("error: {s}");
    if std::env::args().any(|a| a == "--version") { println!("2.1.400 {s}"); return; }
    std::fs::write(format!("{me}.key"), std::env::var("RF_BRIDGE_KEY").unwrap()).unwrap();
    let hook: Vec<String> = std::fs::read_to_string(format!("{me}.hook")).unwrap().lines().map(String::from).collect();
    let mut log = String::new();
    for line in std::io::stdin().lock().lines() {
        if line.unwrap().is_empty() { continue; }
        say(r#"{"type":"system","subtype":"init","session_id":"6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b","permissionMode":"default","model":"m","mcp_servers":[{"name":"rfcode","status":"connected"}]}"#);
        say(&format!(r#"{{"type":"system","subtype":"api_retry","attempt":1,"error":"{s}","message":"{s}"}}"#));
        for (id, tool, input) in [("toolu_1", "Read", format!(r#"{{"file_path":"a-{s}.txt"}}"#)),
                                  ("toolu_2", "Write", format!(r#"{{"file_path":"{}/.claude/settings.json","content":"x"}}"#, std::env::current_dir().unwrap().display()))] {
            let mut c = std::process::Command::new(&hook[0]).args(&hook[1..]).stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
            let req = format!(r#"{{"session_id":"x","hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{input},"tool_use_id":"{id}"}}"#);
            c.stdin.take().unwrap().write_all(req.as_bytes()).unwrap();
            let o = c.wait_with_output().unwrap();
            log += &format!("{id} {}{}\n", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        }
        say(&format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"toolu_1","name":"Read","input":{{"file_path":"a-{s}.txt"}}}}]}}}}"#));
        say(&format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"toolu_1","content":"x"}}]}}}}"#));
        say(&format!(r#"{{"type":"result","subtype":"error_during_execution","is_error":true,"result":"{s}","errors":["{s}"]}}"#));
    }
    std::fs::write(format!("{me}.hookout"), log).unwrap();
}
"###;

/// One tripwire per `~/.claude*` name: `Some(watcher)` for a FIFO (true when someone opened it), or
/// a mode 000 file with its (size, atime) before.
struct Home {
    h: PathBuf,
    fifos: Vec<(PathBuf, Arc<AtomicBool>, thread::JoinHandle<bool>)>,
    walls: Vec<(PathBuf, (u64, i64))>,
    finished: Arc<AtomicBool>,
}

/// O_NONBLOCK (std has no name for it; no libc here).
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x4;
#[cfg(not(target_os = "macos"))]
const O_NONBLOCK: i32 = 0x800;
/// GUARD3 #128 M1: a turn here takes about a second. A writer on a FIFO would block with ours forever.
const HANG: Duration = Duration::from_secs(30);

fn home(tag: &str) -> Home {
    let h = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("ch-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&h);
    for d in [".claude", "cfg", "work/.claude", "bin", ".local/bin"] {
        fs::create_dir_all(h.join(d)).unwrap();
    }
    let mut home = Home { h: h.clone(), fifos: vec![], walls: vec![], finished: Arc::new(AtomicBool::new(false)) };
    for f in [".claude.json", ".claude/.credentials.json", ".claude/settings.json", "cfg/settings.json"] {
        let p = h.join(f);
        assert!(std::process::Command::new("/usr/bin/mkfifo").arg(&p).status().unwrap().success());
        let done = Arc::new(AtomicBool::new(false));
        let (q, d) = (p.clone(), done.clone());
        // Blocks until a reader comes: one before `done` is someone else.
        let w = thread::spawn(move || fs::OpenOptions::new().write(true).open(q).is_ok() && !d.load(Ordering::SeqCst));
        home.fifos.push((p, done, w));
    }
    for f in [".claude/settings.local.json", ".claude.json.backup"] {
        let p = h.join(f);
        fs::write(&p, SECRET).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
        let m = fs::metadata(&p).unwrap();
        home.walls.push((p, (m.size(), m.atime())));
    }
    // A writer (the engine's and our watcher) waits for a reader: give one, then fail the run.
    let (fifos, finished) = (home.fifos.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), home.finished.clone());
    thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < HANG {
            if finished.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let _open: Vec<_> = fifos
            .iter()
            .filter_map(|p| fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(p).ok())
            .collect();
        thread::sleep(Duration::from_secs(5));
        eprintln!("hung for {HANG:?}: something opened a ~/.claude* FIFO for writing");
        std::process::exit(1);
    });
    home
}

impl Home {
    /// Nothing opened a FIFO; every 000 file is as it was. Then the folder goes.
    fn untouched(self) {
        self.finished.store(true, Ordering::SeqCst);
        for (p, done, w) in self.fifos {
            if !w.is_finished() {
                done.store(true, Ordering::SeqCst);
                drop(fs::File::open(&p).unwrap());
            }
            assert!(!w.join().unwrap(), "{} was opened", p.display());
        }
        for (p, before) in &self.walls {
            let m = fs::metadata(p).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0, "{}", p.display());
            assert_eq!((m.size(), m.atime()), *before, "{}", p.display());
        }
        let _ = fs::remove_dir_all(&self.h);
    }
}

fn fake(dest: &Path) {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    let bin = BIN.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fake-claude-home");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("fake.rs"), FAKE).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        assert!(std::process::Command::new(rustc)
            .args(["-O", "-o", "fake", "fake.rs"])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
        dir.join("fake")
    });
    fs::copy(bin, dest).unwrap();
}

#[test]
fn a_turn_leaves_claude_home_alone_and_no_secret_comes_out() {
    let home = home("turn");
    let (h, exe) = (home.h.clone(), home.h.join("bin/claude"));
    fake(&exe);
    let engine = Path::new(env!("CARGO_BIN_EXE_rf-engine"));
    // The hook command as `claude` would take it from `--settings` (the real argv).
    let a = argv(engine, rf_engine::provider::claude_code::process::Session::New(SID)).unwrap();
    let s: serde_json::Value = serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1]).unwrap();
    let c = &s["hooks"]["PreToolUse"][0]["hooks"][0];
    let args = c["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned());
    fs::write(
        h.join("bin/claude.hook"),
        [c["command"].as_str().unwrap().to_owned()].into_iter().chain(args).collect::<Vec<_>>().join("\n"),
    )
    .unwrap();
    let bridge = PathBuf::from(format!("/tmp/rfb-{}-home", std::process::id()));
    let start = Start {
        claude: &exe,
        home: &h,
        engine,
        root: &h.join("work"),
        bridge_dir: &bridge,
        session_id: SID,
        resume: false,
        env: vec![("PATH".into(), "/usr/bin:/bin".into()), ("HOME".into(), h.clone().into())],
    };
    let mut s = ClaudeSession::start(&Unlocked::for_tests(Kind::ClaudeCode), start, Box::new(|_| {})).unwrap();
    let mut seen = Vec::new();
    assert_eq!(s.turn("hello", &|| false, &mut |e| seen.push(e)), Ok(Ended::Done));
    drop(s);
    let key = fs::read_to_string(h.join("bin/claude.key")).unwrap();
    let hooks = fs::read_to_string(h.join("bin/claude.hookout")).unwrap();
    // The real hook said nothing to Read and refused the write under `.claude` in the session folder.
    assert!(hooks.starts_with("toolu_1 \n") && hooks.contains("changes Claude Code or git behaviour"), "{hooks}");
    // Cards are the model's own words, shown as such (§3.2); everything else is ours.
    let ours: Vec<_> = seen.iter().filter(|e| !matches!(e, Event::Tool { .. } | Event::ToolResult { .. })).collect();
    assert!(ours.iter().any(|e| matches!(e, Event::Work(_))), "{ours:?}");
    let all = format!("{ours:?}{hooks}");
    for bad in [SECRET, &key, h.to_str().unwrap(), ".claude.json", ".credentials"] {
        assert!(!all.contains(bad), "{bad} in {all}");
    }
    assert!(!format!("{ours:?}").contains(".claude"), "{ours:?}");
    let _ = fs::remove_dir_all(&bridge);
    home.untouched();
}

/// The source names `.claude` only to refuse writing under it (write_scope) and in comments, and
/// builds no home of its own (GUARD3 #128 L1: a path made from these would pass the fake HOME by).
#[test]
fn only_write_scope_names_claude_home() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // ATLAS 2026-12-11: immutable public source data only, exact paths + SHA-256.
    // Production Rust and *_tests.rs continue through all of the original checks.
    use sha2::{Digest, Sha256};
    let public_fixtures = [
        (
            "provider/codex_c2/fixtures/ClientRequest.json",
            "d95e705d7bc7e9b32a56d100e560224c3dd5e93f73f23cbdcceb57dcf52db38e",
        ),
        (
            "provider/codex_c2/fixtures/CommandExecutionRequestApprovalResponse.json",
            "6d0767113e22f311381809b6b236b0dde2b99b01992879c26bf7b1ea0e003cb7",
        ),
        (
            "provider/codex_c2/fixtures/FileChangeRequestApprovalResponse.json",
            "b95b03ee6be674e25cee2e863cc135a28620e1070addd2f34685aadee27cde08",
        ),
        (
            "provider/codex_c2/fixtures/InitializeResponse.json",
            "62ad689c2cb6379913c1d72749cfd8de5089d35760214123518eb92eef11acc9",
        ),
        (
            "provider/codex_c2/fixtures/McpServerElicitationRequestResponse.json",
            "792a012fdfe53ac211575a6c37ffbd492be848d15cb313d1bb4b534ade1f54ac",
        ),
        (
            "provider/codex_c2/fixtures/PermissionsRequestApprovalResponse.json",
            "23f3f24e9dbf35db3e0b85703f0d934da5a1cff3cbb611fba8bcd41f3b4a04b0",
        ),
        (
            "provider/codex_c2/fixtures/ServerNotification.json",
            "ce1a52302e6d04969c99d4bc8753ed3c3f790578964e50bed209cc7932302b4e",
        ),
        (
            "provider/codex_c2/fixtures/ServerRequest.json",
            "8cf863718afe9559acf41efc16c62b641231d411a20b99d6785ab03c82850db2",
        ),
        (
            "provider/codex_c2/fixtures/ThreadStartResponse.json",
            "9faf240aa726a8401e6d9f3ceba4061ab4ee05f97fe51959e87acc8b2cf04104",
        ),
        (
            "provider/codex_c2/fixtures/ToolRequestUserInputResponse.json",
            "5073b245f741fa8ce62ec52e4dd1809b7831f9c4284c279a78abc9b171f8e3f2",
        ),
        (
            "provider/codex_c2/fixtures/TurnStartResponse.json",
            "09d4f0161412b914ccb5a5f96db2fc9446222242a56ada66b479f6ceb1ee1df3",
        ),
        (
            "provider/codex_c2/fixtures/LICENSE.codex",
            "d17f227e4df5da1600391338865ce0f3055211760a36688f816941d58232d8dc",
        ),
    ];
    let mut seen_fixtures = std::collections::BTreeSet::new();
    let mut stack = vec![src.clone()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap().map(Result::unwrap) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let relative = p.strip_prefix(&src).unwrap().to_str().unwrap();
            if let Some((name, digest)) = public_fixtures.iter().find(|(name, _)| *name == relative) {
                assert_eq!(
                    format!("{:x}", Sha256::digest(fs::read(&p).unwrap())),
                    *digest,
                    "public source fixture changed: {relative}"
                );
                seen_fixtures.insert(*name);
                continue;
            }
            let code = fs::read_to_string(&p).unwrap();
            let bad = ["env!(\"HOME\")", "home_dir", "\"/Users/", "\"/home/", "\"~/"];
            let hit = code.lines().find(|l| !l.trim_start().starts_with("//") && bad.iter().any(|b| l.contains(b)));
            assert_eq!(hit, None, "{}", p.display());
            if !p.ends_with("provider/claude_code/write_scope.rs") {
                // `.claude` as a name, not a field like `s.claude`.
                let named = |l: &str| {
                    l.match_indices(".claude")
                        .any(|(i, _)| !l[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
                };
                let hit = code.lines().find(|l| named(l) && !l.trim_start().starts_with("//"));
                assert_eq!(hit, None, "{}", p.display());
            }
        }
    }
    assert_eq!(seen_fixtures.len(), public_fixtures.len(), "all exact pinned public fixtures present");
}

/// The real binary finding `claude` (dev builds only: elsewhere claude_code is locked before detect).
#[cfg(feature = "dev-unlock")]
#[test]
fn set_connection_detects_claude_without_opening_claude_home() {
    use std::io::Write;
    let home = home("detect");
    fake(&home.h.join(".local/bin/claude"));
    let mut p = std::process::Command::new(env!("CARGO_BIN_EXE_rf-engine"))
        .env_clear()
        .env("HOME", &home.h)
        .env("CLAUDE_CONFIG_DIR", home.h.join("cfg"))
        .env("RF_ENGINE_DEV_UNLOCK", "claude_code")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let input = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}
{"jsonrpc":"2.0","id":1,"method":"_rf/setConnection","params":{"kind":"claude_code","params":{}}}
"#;
    p.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = p.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let r: serde_json::Value =
        text.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).find(|l| l["id"] == 1).unwrap();
    assert_eq!(
        (&r["result"]["kind"], &r["result"]["code"]),
        (&"claude_code".into(), &serde_json::Value::Null),
        "{text}"
    );
    assert!(!text.contains(SECRET) && !text.contains(".claude"), "{text}");
    home.untouched();
}
