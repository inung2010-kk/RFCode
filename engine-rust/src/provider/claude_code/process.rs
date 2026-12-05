//! Spawn, cancel and stop one `claude` (ADR-0002 §2, §3.1, §10). argv is fixed: nothing here can
//! loosen permissions, and nothing reads the user's Claude settings or credentials (§6).

use super::{detect, Code};
use crate::connection::{Kind, Unlocked};
use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// ADR-0001 §2.4: the only variables passed on, when present and free of newline and NUL.
pub const ENV_ALLOW: &[&str] = &["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL", "PATH", "SHELL"];
/// Session socket path and binding value for `bridge-hook`/`bridge-mcp` (§2).
pub const ENV_BRIDGE_SOCKET: &str = "RF_BRIDGE_SOCKET";
pub const ENV_BRIDGE_KEY: &str = "RF_BRIDGE_KEY";
/// §10: after SIGINT, wait this long for `result`; after closing stdin and after SIGTERM, this.
pub const CANCEL_WAIT: Duration = Duration::from_secs(5);
pub const STOP_STEP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session<'a> {
    New(&'a str),
    Resume(&'a str),
}

/// §3.1, exactly. `engine` is this executable's absolute path, for the bridge sub-commands.
pub fn argv(engine: &Path, session: Session) -> Result<Vec<String>, Code> {
    let engine = engine.to_str().filter(|_| engine.is_absolute()).ok_or(Code::Failed)?;
    let (flag, id) = match session {
        Session::New(id) => ("--session-id", id),
        Session::Resume(id) => ("--resume", id),
    };
    if !is_uuid(id) {
        return Err(Code::Failed);
    }
    let mcp =
        serde_json::json!({"mcpServers": {"rfcode": {"type": "stdio", "command": engine, "args": ["bridge-mcp"]}}});
    let hook = serde_json::json!({"type": "command", "command": engine, "args": ["bridge-hook"], "onFailure": "block", "timeout": 30});
    let settings = serde_json::json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [hook]}]}});
    let fixed = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-mode",
        "default",
        "--permission-prompt-tool",
        "mcp__rfcode__approve",
    ];
    let mut a: Vec<String> = fixed.iter().map(|s| s.to_string()).collect();
    a.extend(["--mcp-config".into(), mcp.to_string(), "--settings".into(), settings.to_string()]);
    a.extend([flag.into(), id.into()]);
    Ok(a)
}

/// Lower-case hyphenated UUID, the only session id we make or accept.
fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// `ENV_ALLOW` from `parent`, plus the bridge pair. Keys, proxies and `DYLD_*` never pass.
pub fn env(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    socket: &Path,
    key: &str,
) -> Vec<(OsString, OsString)> {
    let clean = |v: &OsStr| !v.as_encoded_bytes().iter().any(|&b| b == b'\n' || b == 0);
    let mut out: Vec<_> =
        parent.into_iter().filter(|(k, v)| k.to_str().is_some_and(|k| ENV_ALLOW.contains(&k)) && clean(v)).collect();
    out.push((ENV_BRIDGE_SOCKET.into(), socket.into()));
    out.push((ENV_BRIDGE_KEY.into(), key.into()));
    out
}

/// Re-checks `claude` (§5.2) and starts it in its own process group, in `cwd`, with exactly `env`.
/// stdin and stdout are the caller's; stderr is read and dropped (§2).
pub fn spawn(
    unlocked: &Unlocked,
    claude: &Path,
    home: &Path,
    cwd: &Path,
    argv: &[String],
    env: &[(OsString, OsString)],
) -> Result<Child, Code> {
    if unlocked.kind() != Kind::ClaudeCode {
        return Err(Code::Failed);
    }
    detect::check(claude, home)?;
    let mut child = Command::new(claude)
        .args(argv)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Code::Failed)?;
    if let Some(mut err) = child.stderr.take() {
        std::thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
    }
    Ok(child)
}

/// §10 cancel: SIGINT to `claude` alone (not the group). The caller waits `CANCEL_WAIT` for `result`.
pub fn interrupt(child: &Child) -> bool {
    signal("-INT", &child.id().to_string())
}

/// §10 stop: close stdin → `STOP_STEP` → group SIGTERM → `STOP_STEP` → group SIGKILL, then reap.
/// Afterwards no process of the group is left. Returns the exit code if `claude` exited by itself.
pub fn stop(child: &mut Child) -> Option<i32> {
    drop(child.stdin.take());
    let group = format!("-{}", child.id());
    if let Some(s) = wait(child, STOP_STEP) {
        signal("-KILL", &group);
        return s;
    }
    signal("-TERM", &group);
    if wait(child, STOP_STEP).is_none() {
        signal("-KILL", &group);
        let _ = child.wait();
    }
    // Grandchildren may outlive `claude` itself; the group goes either way.
    signal("-KILL", &group);
    None
}

fn wait(child: &mut Child, d: Duration) -> Option<Option<i32>> {
    let end = Instant::now() + d;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s.code()),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => return None,
        }
    }
}

/// `/bin/kill` keeps the engine free of `unsafe` (`unsafe_code = "forbid"`).
fn signal(sig: &str, target: &str) -> bool {
    Command::new("/bin/kill")
        .args([sig, "--", target])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
