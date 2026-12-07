//! A mock `codex-app-server` for ADR-0003 tests: a tiny binary compiled here. It never runs the real
//! Codex or calls OpenAI. `<exe>.script` drives it: `on <method>` (or `on reply` for our answers)
//! starts a block, `> <json>` writes a line with `{ID}` set to the incoming id, `hang` sleeps 30 s, `nap` 0.3 s,
//! `kid` starts a grandchild `sleep 300` (`kidhard`: one that ignores SIGTERM) and writes its pid to `<exe>.kid`. Argv and env go to
//! `<exe>.env`, every line we write to `<exe>.in`. Limits: `line <n>` writes one JSON reply of exactly n bytes
//! (newline included), `flood <n>` up to n bytes with no newline (bytes written before the pipe broke go to
//! `<exe>.wrote`), `errflood <n>` n bytes of `ACCESS_TOKEN` lines to stderr (`<exe>.errwrote`), `pid` writes
//! its own pid to `<exe>.pid`, `exit` exits at once, `tap` starts a grandchild that copies what we write
//! after that to `<exe>.tap` (it holds our stdin, so writes still land once we are gone).
//! `persist` (and again at exit if the script has it) writes what a real Codex keeps in `CODEX_HOME`: a log of
//! argv and env (its own `ACCESS_TOKEN` line left out, as Codex does), a rollout of every line we sent, and a
//! binary sqlite-like file of both. Any token the engine put in argv, another env key or a line lands there.
//! `<exe> --kill0 <pid>` runs `kill(pid, 0)` and exits with its errno (0 if it worked).
#![allow(dead_code)]

use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MOCK: &str = r#"
use std::io::{BufRead, Write};
extern "C" { fn kill(pid: i32, sig: i32) -> i32; }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() == 3 && a[1] == "--kill0" {
        let r = unsafe { kill(a[2].trim().parse().unwrap(), 0) };
        std::process::exit(if r == 0 { 0 } else { std::io::Error::last_os_error().raw_os_error().unwrap() });
    }
    let me = std::env::current_exe().unwrap();
    let p = |e: &str| format!("{}.{e}", me.display());
    let mut log = String::new();
    for a in std::env::args().skip(1) { log += &format!("arg {a}\n"); }
    for (k, v) in std::env::vars() { log += &format!("env {k}={v}\n"); }
    std::fs::write(p("env"), &log).unwrap();
    let script = std::fs::read_to_string(p("script")).unwrap_or_default();
    let mut seen = std::fs::File::create(p("in")).unwrap();
    let mut out = std::io::stdout();
    let mut sent = String::new();
    let tok = std::env::var("ACCESS_TOKEN").unwrap_or_default();
    let persist = |sent: &str| {
        let home = std::path::PathBuf::from(std::env::var("CODEX_HOME").unwrap());
        let own = format!("env ACCESS_TOKEN={tok}");
        let keep = log.lines().filter(|l| *l != own).collect::<Vec<_>>().join("\n");
        std::fs::create_dir_all(home.join("log")).unwrap();
        std::fs::create_dir_all(home.join("sessions/2026/12/08")).unwrap();
        std::fs::write(home.join("log/codex-tui.log"), &keep).unwrap();
        std::fs::write(home.join("sessions/2026/12/08/rollout-th_1.jsonl"), sent).unwrap();
        let db = [&b"SQLite format 3\0\x10\x00"[..], keep.as_bytes(), &[0, 0xff, 0], sent.as_bytes()].concat();
        std::fs::write(home.join("state_5.sqlite"), db).unwrap();
    };
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        writeln!(seen, "{line}").unwrap();
        sent += &format!("{line}\n");
        let id: String = line.split("\"id\":").nth(1).unwrap_or("").chars().take_while(|c| c.is_ascii_digit()).collect();
        let mut on = false;
        for s in script.lines() {
            if let Some(m) = s.strip_prefix("on ") {
                on = if m == "reply" { !line.contains("\"method\"") } else { line.contains(&format!("\"method\":\"{m}\"")) };
            } else if on && (s == "kid" || s == "kidhard") {
                let trap = if s == "kidhard" { "trap '' TERM; " } else { "" };
                // The pid file is written after the trap is set, and we wait for it: a SIGTERM to the group
                // right after this line must find the trap in place (gap 4).
                let sh = format!("{trap}echo $$ > '{}.new' && mv '{0}.new' '{0}' && exec /bin/sleep 300", p("kid"));
                std::process::Command::new("/bin/sh").args(["-c", &sh]).stdout(std::process::Stdio::null()).spawn().unwrap();
                while std::fs::metadata(p("kid")).is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            } else if on && s == "tap" {
                let sh = format!("exec /bin/cat > '{}'", p("tap"));
                std::process::Command::new("/bin/sh").args(["-c", &sh]).stdout(std::process::Stdio::null()).spawn().unwrap();
            } else if on && s == "pid" {
                std::fs::write(p("pid"), std::process::id().to_string()).unwrap();
            } else if on && s == "persist" {
                persist(&sent);
            } else if on && s == "exit" {
                std::process::exit(0);
            } else if let (true, Some(n)) = (on, s.strip_prefix("line ")) {
                let (head, tail) = (format!("{{\"id\":{id},\"result\":{{\"pad\":\""), "\"}}\n");
                let pad = n.parse::<usize>().unwrap() - head.len() - tail.len();
                out.write_all(format!("{head}{}{tail}", "a".repeat(pad)).as_bytes()).unwrap();
                out.flush().unwrap();
            } else if let (true, Some(n)) = (on, s.strip_prefix("flood ")) {
                let (n, chunk, mut w) = (n.parse::<usize>().unwrap(), [b'a'; 1 << 16], 0);
                while w < n && out.write_all(&chunk).and_then(|_| out.flush()).is_ok() {
                    w += chunk.len();
                }
                std::fs::write(p("wrote"), w.to_string()).unwrap();
            } else if let (true, Some(n)) = (on, s.strip_prefix("errflood ")) {
                let t = format!("{}\n", std::env::var("ACCESS_TOKEN").unwrap_or_default()).repeat(1000);
                let (n, mut w, mut err) = (n.parse::<usize>().unwrap(), 0, std::io::stderr());
                while w < n {
                    err.write_all(t.as_bytes()).unwrap();
                    w += t.len();
                }
                std::fs::write(p("errwrote"), w.to_string()).unwrap();
            } else if on && s == "nap" {
                std::thread::sleep(std::time::Duration::from_millis(300));
            } else if on && s == "hang" {
                std::thread::sleep(std::time::Duration::from_secs(30));
            } else if let (true, Some(j)) = (on, s.strip_prefix("> ")) {
                writeln!(out, "{}", j.replace("{ID}", &id)).unwrap();
                out.flush().unwrap();
            }
        }
    }
    if script.lines().any(|s| s == "persist") {
        persist(&sent);
    }
}
"#;

/// Synthetic only. T10 counts its `rfct_` prefix everywhere it must not be.
pub const TOKEN: &str = "rfct_synthetic_access_token_0123456789";

pub struct Tok;
impl rf_engine::provider::codex_app_server::AccessToken for Tok {
    fn expose(&self) -> &str {
        TOKEN
    }
}

/// The mock's bytes. Built in a directory of this process's own and read back, then every file is removed
/// (#114 M1, L1): test binaries and the child test processes they start never share a file, and none is
/// left behind. Leftovers of runs killed mid-build are swept first, see `sweep`.
fn mock_bin() -> &'static [u8] {
    static BIN: OnceLock<Vec<u8>> = OnceLock::new();
    BIN.get_or_init(|| {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let dir = tmp.join(format!("mock-codex-src-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mock.rs"), MOCK).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let ok = std::process::Command::new(rustc).args(["-O", "-o", "mock", "mock.rs"]).current_dir(&dir).status();
        assert!(ok.unwrap().success());
        sweep(tmp, &dir.join("mock"));
        let bin = fs::read(dir.join("mock")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        bin
    })
}

/// `kill(pid, 0)` failed with ESRCH, read as errno through `exe` (a mock), not from a localized message.
/// Only ESRCH counts: EPERM (alive, not ours) and success both say the process may still be there.
pub fn esrch(exe: &Path, pid: &str) -> bool {
    let st = std::process::Command::new(exe).args(["--kill0", pid.trim()]).status().unwrap();
    st.code() == Some(3)
}

/// Removes `mock-codex-<pid>` and `mock-codex-src-<pid>` entries in `dir` whose process is gone (ESRCH).
/// A live owner (ours, or any other test binary still building or reading its mock) keeps its entry.
pub fn sweep(dir: &Path, exe: &Path) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pid = name.strip_prefix("mock-codex-").map(|r| r.strip_prefix("src-").unwrap_or(r));
        let Some(pid) = pid.filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) else { continue };
        if pid != std::process::id().to_string() && esrch(exe, pid) {
            let _ = fs::remove_dir_all(e.path()).or_else(|_| fs::remove_file(e.path()));
        }
    }
}

/// A fresh mock with `script`: (exe, its pinned hash, a `CODEX_HOME`).
pub fn setup(name: &str, script: &str) -> (PathBuf, [u8; 32], PathBuf) {
    let d = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("cx-{name}"));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("home")).unwrap();
    let exe = d.join("codex-app-server");
    fs::write(&exe, mock_bin()).unwrap();
    fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fs::write(format!("{}.script", exe.display()), script).unwrap();
    (exe.clone(), Sha256::digest(fs::read(&exe).unwrap()).into(), d.join("home"))
}

/// A parent env full of things the child must not get.
pub fn parent_env() -> Vec<(OsString, OsString)> {
    [("HOME", "/h"), ("PATH", "/usr/bin:/bin"), ("LANG", "a\nb"), ("RUST_LOG", "trace"), ("RUST_BACKTRACE", "1")]
        .into_iter()
        .chain([("CODEX_DEBUG", "1"), ("OPENAI_API_KEY", "sk-x"), ("ANTHROPIC_API_KEY", "x"), ("DYLD_X", "1")])
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
}

pub fn file(exe: &Path, ext: &str) -> String {
    fs::read_to_string(format!("{}.{ext}", exe.display())).unwrap_or_default()
}
/// How many times the token prefix shows up in `s`.
pub fn leaks(s: &str) -> usize {
    s.matches("rfct_").count()
}

/// Kills the grandchild in `<exe>.kid` if the test panics, so a failing run leaves no `sleep 300`
/// behind (GUARD3 1c L3). Only on panic: after a pass the pid is gone and could be reused.
pub struct KidGuard(pub PathBuf);

impl Drop for KidGuard {
    fn drop(&mut self) {
        if let (true, Ok(pid)) = (std::thread::panicking(), file(&self.0, "kid").trim().parse::<u32>()) {
            let _ = std::process::Command::new("/bin/kill").args(["-KILL", &pid.to_string()]).status();
        }
    }
}
