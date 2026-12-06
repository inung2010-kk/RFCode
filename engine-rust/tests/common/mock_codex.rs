//! A mock `codex-app-server` for ADR-0003 tests: a tiny binary compiled here. It never runs the real
//! Codex or calls OpenAI. `<exe>.script` drives it: `on <method>` (or `on reply` for our answers)
//! starts a block, `> <json>` writes a line with `{ID}` set to the incoming id, `hang` sleeps 30 s, `nap` 0.3 s,
//! `kid` starts a grandchild `sleep 300` (`kidhard`: one that ignores SIGTERM) and writes its pid to `<exe>.kid`. Argv and env go to
//! `<exe>.env`, every line we write to `<exe>.in`. Limits: `line <n>` writes one JSON reply of exactly n bytes
//! (newline included), `flood <n>` up to n bytes with no newline (bytes written before the pipe broke go to
//! `<exe>.wrote`), `errflood <n>` n bytes of `ACCESS_TOKEN` lines to stderr (`<exe>.errwrote`), `pid` writes
//! its own pid to `<exe>.pid`, `exit` exits at once, `tap` starts a grandchild that copies what we write
//! after that to `<exe>.tap` (it holds our stdin, so writes still land once we are gone).
#![allow(dead_code)]

use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MOCK: &str = r#"
use std::io::{BufRead, Write};
fn main() {
    let me = std::env::current_exe().unwrap();
    let p = |e: &str| format!("{}.{e}", me.display());
    let mut log = String::new();
    for a in std::env::args().skip(1) { log += &format!("arg {a}\n"); }
    for (k, v) in std::env::vars() { log += &format!("env {k}={v}\n"); }
    std::fs::write(p("env"), log).unwrap();
    let script = std::fs::read_to_string(p("script")).unwrap_or_default();
    let mut seen = std::fs::File::create(p("in")).unwrap();
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        writeln!(seen, "{line}").unwrap();
        let id: String = line.split("\"id\":").nth(1).unwrap_or("").chars().take_while(|c| c.is_ascii_digit()).collect();
        let mut on = false;
        for s in script.lines() {
            if let Some(m) = s.strip_prefix("on ") {
                on = if m == "reply" { !line.contains("\"method\"") } else { line.contains(&format!("\"method\":\"{m}\"")) };
            } else if on && (s == "kid" || s == "kidhard") {
                let trap = if s == "kidhard" { "trap '' TERM; " } else { "" };
                let sh = format!("{trap}exec /bin/sleep 300");
                let k = std::process::Command::new("/bin/sh").args(["-c", &sh]).stdout(std::process::Stdio::null()).spawn().unwrap();
                std::fs::write(p("kid"), k.id().to_string()).unwrap();
            } else if on && s == "tap" {
                let sh = format!("exec /bin/cat > '{}'", p("tap"));
                std::process::Command::new("/bin/sh").args(["-c", &sh]).stdout(std::process::Stdio::null()).spawn().unwrap();
            } else if on && s == "pid" {
                std::fs::write(p("pid"), std::process::id().to_string()).unwrap();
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

fn mock_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        // Built in a directory of this process's own, then renamed into place whole: test binaries and the
        // child test processes they start (#114 M1) never write, build or copy one file at the same time.
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let dir = tmp.join(format!("mock-codex-src-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mock.rs"), MOCK).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let ok = std::process::Command::new(rustc).args(["-O", "-o", "mock", "mock.rs"]).current_dir(&dir).status();
        assert!(ok.unwrap().success());
        let bin = tmp.join(format!("mock-codex-{}", std::process::id()));
        fs::rename(dir.join("mock"), &bin).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        bin
    })
}

/// A fresh mock with `script`: (exe, its pinned hash, a `CODEX_HOME`).
pub fn setup(name: &str, script: &str) -> (PathBuf, [u8; 32], PathBuf) {
    let d = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("cx-{name}"));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("home")).unwrap();
    let exe = d.join("codex-app-server");
    fs::copy(mock_bin(), &exe).unwrap();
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
