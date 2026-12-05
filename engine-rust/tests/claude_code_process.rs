//! ADR-0002 T3 (argv and env exactly), §5.2 re-check on spawn, T10 (SIGINT, stop ladder, no
//! grandchild left). A fake `claude` compiled here from `FAKE`; the real Claude Code never runs.
//! `<exe>.mode` picks: `eof` = exit 0 at stdin EOF, `hang` = a grandchild then sleep,
//! `stubborn` = a grandchild that ignores SIGTERM then sleep. `<exe>.log` records argv, env, cwd.
#![cfg(unix)]

use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::claude_code::process::{argv, env, interrupt, spawn, stop, Session, ENV_ALLOW};
use rf_engine::provider::claude_code::Code;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn cc() -> Unlocked {
    Unlocked::for_tests(Kind::ClaudeCode)
}

const FAKE: &str = r#"
use std::io::Read;
fn main() {
    let me = std::env::current_exe().unwrap();
    let mut log = String::new();
    for a in std::env::args().skip(1) { log += &format!("arg {a}\n"); }
    for (k, v) in std::env::vars() { log += &format!("env {k}={v}\n"); }
    log += &format!("cwd {}\n", std::env::current_dir().unwrap().display());
    std::fs::write(format!("{}.log", me.display()), log).unwrap();
    let mode = std::fs::read_to_string(format!("{}.mode", me.display())).unwrap_or_default();
    let trap = match mode.trim() { "hang" => "", "stubborn" => "trap '' TERM;", _ => {
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
        return;
    } };
    let g = std::process::Command::new("/bin/sh").arg("-c").arg(format!("{trap} echo $$ > '{}.gc'; exec /bin/sleep 60", me.display())).spawn().unwrap();
    drop(g);
    std::thread::sleep(std::time::Duration::from_secs(60));
}
"#;

const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";
const ENGINE: &str = "/Applications/RF Code.app/Contents/Helpers/rf-engine";

fn fake(name: &str, mode: &str) -> (PathBuf, PathBuf) {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    let bin = BIN.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fake-claude-proc");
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
    let h = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("ccp-{name}"));
    let _ = fs::remove_dir_all(&h);
    fs::create_dir_all(h.join("bin")).unwrap();
    let exe = h.join("bin/claude");
    fs::copy(bin, &exe).unwrap();
    fs::write(h.join("bin/claude.mode"), mode).unwrap();
    (h, exe)
}

fn args() -> Vec<String> {
    argv(Path::new(ENGINE), Session::New(SID)).unwrap()
}

#[test]
fn argv_is_exactly_the_adr_list() {
    let mcp = format!(r#"{{"mcpServers":{{"rfcode":{{"args":["bridge-mcp"],"command":"{ENGINE}","type":"stdio"}}}}}}"#);
    let settings = format!(
        r#"{{"hooks":{{"PreToolUse":[{{"hooks":[{{"args":["bridge-hook"],"command":"{ENGINE}","onFailure":"block","timeout":30,"type":"command"}}],"matcher":"*"}}]}}}}"#
    );
    let head = "-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages \
                --permission-mode default --permission-prompt-tool mcp__rfcode__approve --mcp-config";
    let mut want: Vec<String> = head.split(' ').filter(|s| !s.is_empty()).map(String::from).collect();
    want.extend([mcp, "--settings".into(), settings, "--session-id".into(), SID.into()]);
    assert_eq!(args(), want);
    let resume = argv(Path::new(ENGINE), Session::Resume(SID)).unwrap();
    assert_eq!(resume[resume.len() - 2..], ["--resume".to_owned(), SID.to_owned()]);
    let all = format!("{:?}", [args(), resume].concat());
    for banned in [
        "dangerously",
        "bypass",
        "acceptEdits",
        "allowedTools",
        "allowed-tools",
        "add-dir",
        "permissions",
        "defaultMode",
        "\"allow",
        "--model",
        "setting-sources",
        "strict-mcp",
    ] {
        assert!(!all.contains(banned), "{banned}");
    }
    for bad in [
        "",
        "6F1C2A7E-3B4D-4E5F-8A9B-0C1D2E3F4A5B",
        "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5",
        "6f1c2a7e 3b4d-4e5f-8a9b-0c1d2e3f4a5b",
        "--dangerously-skip-permissio",
    ] {
        assert_eq!(argv(Path::new(ENGINE), Session::New(bad)).unwrap_err(), Code::Failed, "{bad}");
    }
    assert_eq!(argv(Path::new("rf-engine"), Session::New(SID)).unwrap_err(), Code::Failed);
}

#[test]
fn spawn_passes_exactly_that_argv_and_only_allowed_env() {
    let (h, exe) = fake("env", "eof");
    let parent: Vec<(OsString, OsString)> = [
        ("HOME", h.to_str().unwrap()),
        ("USER", "u"),
        ("LOGNAME", "u"),
        ("TMPDIR", "/tmp/"),
        ("LANG", "ko_KR.UTF-8"),
        ("PATH", "/usr/bin:/bin"),
        ("SHELL", "/bin/zsh"),
        ("LC_ALL", "a\nb"),
        ("ANTHROPIC_API_KEY", "sk-ant-x"),
        ("ANTHROPIC_BASE_URL", "http://x"),
        ("CLAUDE_CONFIG_DIR", "/x"),
        ("HTTPS_PROXY", "http://p"),
        ("DYLD_INSERT_LIBRARIES", "/x.dylib"),
        ("NODE_OPTIONS", "-r x"),
        ("home", "/x"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let e = env(parent, &h.join("b.sock"), "00ff");
    let mut child = spawn(&cc(), &exe, &h, &h, &args(), &e).unwrap();
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let log = fs::read_to_string(h.join("bin/claude.log")).unwrap();
    let got_args: Vec<&str> = log.lines().filter_map(|l| l.strip_prefix("arg ")).collect();
    assert_eq!(got_args, args());
    let mut got_env: Vec<&str> =
        log.lines().filter_map(|l| l.strip_prefix("env ")).filter(|l| !l.starts_with("__CF")).collect();
    got_env.sort();
    let mut want = vec![
        format!("HOME={}", h.display()),
        "LANG=ko_KR.UTF-8".into(),
        "LOGNAME=u".into(),
        "PATH=/usr/bin:/bin".into(),
        "RF_BRIDGE_KEY=00ff".into(),
        format!("RF_BRIDGE_SOCKET={}/b.sock", h.display()),
        "SHELL=/bin/zsh".into(),
        "TMPDIR=/tmp/".into(),
        "USER=u".into(),
    ];
    want.sort();
    assert_eq!(got_env, want);
    assert!(log.contains(&format!("cwd {}\n", h.display())));
    assert_eq!(ENV_ALLOW.len(), 8);
}

#[test]
fn spawn_checks_the_file_again() {
    let (h, exe) = fake("recheck", "eof");
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(spawn(&cc(), &exe, &h, &h, &args(), &[]).unwrap_err(), Code::Unsafe);
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    let script = h.join("bin/script");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(spawn(&cc(), &script, &h, &h, &args(), &[]).unwrap_err(), Code::NotFound);
}

#[test]
fn spawn_needs_the_claude_code_proof() {
    let (h, exe) = fake("proof", "eof");
    let codex = Unlocked::for_tests(Kind::CodexAppServer);
    assert_eq!(spawn(&codex, &exe, &h, &h, &args(), &[]).unwrap_err(), Code::Failed);
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn grandchild(h: &Path) -> String {
    let f = h.join("bin/claude.gc");
    let end = Instant::now() + Duration::from_secs(10);
    while !f.exists() || fs::read_to_string(&f).unwrap().trim().is_empty() {
        assert!(Instant::now() < end, "no grandchild");
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::read_to_string(&f).unwrap().trim().to_owned()
}

#[test]
fn interrupt_signals_claude_alone_and_stop_clears_the_group() {
    let (h, exe) = fake("int", "hang");
    let mut child = spawn(&cc(), &exe, &h, &h, &args(), &[]).unwrap();
    let gc = grandchild(&h);
    assert!(interrupt(&child));
    assert_eq!(child.wait().unwrap().signal(), Some(2));
    assert!(alive(&gc), "SIGINT is not sent to the group");
    assert_eq!(stop(&mut child), None);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(&gc), "the grandchild is gone");
}

#[test]
fn stop_ladder_eof_then_term_then_kill() {
    // Exits by itself at stdin EOF: no signal needed.
    let (h, exe) = fake("eof", "eof");
    let mut child = spawn(&cc(), &exe, &h, &h, &args(), &[]).unwrap();
    let t = Instant::now();
    assert_eq!(stop(&mut child), Some(0));
    assert!(t.elapsed() < Duration::from_secs(2));
    // Ignores EOF: SIGTERM after the first step takes it and its grandchild.
    let (h, exe) = fake("term", "hang");
    let mut child = spawn(&cc(), &exe, &h, &h, &args(), &[]).unwrap();
    let gc = grandchild(&h);
    let t = Instant::now();
    assert_eq!(stop(&mut child), None);
    let took = t.elapsed();
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(4), "{took:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(&gc));
    // A grandchild that ignores SIGTERM is killed with the group anyway.
    let (h, exe) = fake("kill", "stubborn");
    let mut child = spawn(&cc(), &exe, &h, &h, &args(), &[]).unwrap();
    let gc = grandchild(&h);
    assert_eq!(stop(&mut child), None);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(&gc), "stubborn grandchild left");
}
