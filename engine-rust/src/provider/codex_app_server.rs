//! Codex app-server (ADR-0003 §5.1): check and start the bundled `codex-app-server`, move NDJSON
//! objects in and out; turns are in `session`. The token reaches the child only as `ACCESS_TOKEN` in
//! its env: never argv, a line we write, or an error. Refresh, restart and `thread/resume` (§5.4, T8) come later.

mod session;
pub use session::{AppServer, ALLOWED_ITEMS, REQUEST_TIMEOUT, TURN_IDLE_TIMEOUT};

use crate::auth::chatgpt::Secret;
use crate::connection::{Kind, Unlocked};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// One NDJSON line from the child. A longer line ends the session.
pub const MAX_LINE_BYTES: usize = 8 << 20;
/// Wait between the steps of `Proc::stop` (§5.1, ADR-0001 E9).
pub const STOP_STEP: Duration = Duration::from_secs(2);
/// Kept from our env (RF-ENGINE-ARCH §2.4); log switches (`RUST_LOG`, `CODEX_*`) and all else drop.
pub const ENV_ALLOW: &[&str] = &["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL", "PATH", "SHELL"];
/// `-c` overrides (§5.1). Patch-tool switch and `history.persistence` wait for T7 to confirm names.
pub const CONFIG: &[&str] = &[
    r#"model_provider="openai_chatgpt_plan""#,
    r#"model_providers.openai_chatgpt_plan.name="ChatGPT plan""#,
    r#"model_providers.openai_chatgpt_plan.base_url="https://api.openai.com/v1""#,
    r#"model_providers.openai_chatgpt_plan.env_key="ACCESS_TOKEN""#,
    r#"model_providers.openai_chatgpt_plan.wire_api="responses""#,
    "model_providers.openai_chatgpt_plan.requires_openai_auth=false",
    "model_providers.openai_chatgpt_plan.supports_websockets=false",
    "features.shell_tool=false",
    "features.unified_exec=false",
    r#"web_search="disabled""#,
    "features.multi_agent=false",
    "mcp_servers={}",
    r#"approval_policy="on-request""#,
    r#"sandbox_mode="read-only""#,
    r#"shell_environment_policy.inherit="none""#,
];

/// What we need from `auth/chatgpt` (FORGE #38): the access token, read only to set the child's env.
pub trait AccessToken {
    fn expose(&self) -> &str;
}

impl AccessToken for Secret {
    fn expose(&self) -> &str {
        Secret::expose(self)
    }
}

/// Codes only (§7). No message, path, or child output ever goes into one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The file failed the check, the child did not start, exited, timed out, or broke the protocol.
    Unavailable,
    /// A built-in tool item or approval request arrived (§6.1); the session is over.
    ToolsNotIsolated,
    Cancelled, // the turn ended `interrupted`
    /// A reply to the named request did not have the shape we check against (GUARD3 1c L2). Reported
    /// as `codex_unavailable`; the variant says which reply to compare on a Codex update (§8.2).
    BadReply(&'static str),
    /// The turn ended `failed`: one of the §7 codes, or `unknown`.
    Turn(&'static str),
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable | Self::BadReply(_) => "codex_unavailable",
            Self::ToolsNotIsolated => "tools_not_isolated",
            Self::Cancelled => "cancelled",
            Self::Turn(c) => c,
        }
    }
}

/// `path` must be a regular file (not a link), not group/other-writable, with SHA-256 `pinned`.
pub fn check_exe(path: &Path, pinned: &[u8; 32]) -> Result<(), Error> {
    let m = std::fs::symlink_metadata(path).map_err(|_| Error::Unavailable)?;
    if !m.file_type().is_file() || m.permissions().mode() & 0o022 != 0 {
        return Err(Error::Unavailable);
    }
    let mut f = std::fs::File::open(path).map_err(|_| Error::Unavailable)?;
    let (mut h, mut buf) = (Sha256::new(), vec![0u8; 1 << 16]);
    while let n @ 1.. = f.read(&mut buf).map_err(|_| Error::Unavailable)? {
        h.update(&buf[..n]);
    }
    if h.finalize().as_slice() != pinned {
        return Err(Error::Unavailable);
    }
    Ok(())
}

/// The part of `parent` on `ENV_ALLOW`, minus values holding a newline or NUL.
pub fn child_env(parent: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    parent
        .into_iter()
        .filter(|(k, v)| {
            ENV_ALLOW.iter().any(|a| k == a) && !v.as_encoded_bytes().iter().any(|b| *b == b'\n' || *b == 0)
        })
        .collect()
}

/// The running child: JSON objects in and out, one per line. Dropping it stops the child.
pub struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    stopped: bool,
}

impl Proc {
    /// Checks `exe`, then starts it with `codex_home` as `CODEX_HOME` and cwd, in its own process
    /// group. `parent_env` is normally `std::env::vars_os()`.
    pub fn spawn(
        unlocked: &Unlocked,
        exe: &Path,
        pinned: &[u8; 32],
        codex_home: &Path,
        token: &dyn AccessToken,
        parent_env: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, Error> {
        if unlocked.kind() != Kind::CodexAppServer {
            return Err(Error::Unavailable);
        }
        check_exe(exe, pinned)?;
        let mut cmd = Command::new(exe);
        cmd.args(["--listen", "stdio://"]);
        for c in CONFIG {
            cmd.args(["-c", c]);
        }
        cmd.env_clear().envs(child_env(parent_env)).env("CODEX_HOME", codex_home).env("ACCESS_TOKEN", token.expose());
        cmd.current_dir(codex_home).process_group(0);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|_| Error::Unavailable)?;
        let (stdin, out, mut err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        // stderr may hold anything, the token included: read and drop it, never keep or log it.
        std::thread::spawn(move || err.as_mut().map(|e| std::io::copy(e, &mut std::io::sink())));
        // Bounded: a child that writes faster than we read blocks on its pipe (GUARD3 L2).
        let (tx, rx) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            let Some(out) = out else { return };
            let mut r = BufReader::new(out);
            loop {
                let mut line = Vec::new();
                let n = r.by_ref().take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line).unwrap_or(0);
                let v = serde_json::from_slice::<Value>(&line).ok().filter(|v| n > 0 && v.is_object());
                if line.len() > MAX_LINE_BYTES || !v.is_some_and(|v| tx.send(v).is_ok()) {
                    return;
                }
            }
        });
        Ok(Self { child, stdin, rx, stopped: false })
    }

    pub fn send(&mut self, v: &Value) -> Result<(), Error> {
        let mut line = serde_json::to_vec(v).map_err(|_| Error::Unavailable)?;
        line.push(b'\n');
        let w = self.stdin.as_mut().ok_or(Error::Unavailable)?;
        w.write_all(&line).and_then(|_| w.flush()).map_err(|_| Error::Unavailable)
    }

    /// The next object. `Unavailable` once the child closed stdout or sent a bad or oversized line,
    /// or when `timeout` passes.
    pub fn recv(&mut self, timeout: Option<Duration>) -> Result<Value, Error> {
        match timeout {
            Some(t) => self.rx.recv_timeout(t).ok(),
            None => self.rx.recv().ok(),
        }
        .ok_or(Error::Unavailable)
    }

    /// Stdin EOF, `STOP_STEP`, SIGTERM to the group, `STOP_STEP` if the leader still runs, SIGKILL to
    /// the group, even if the leader is gone: no grandchild keeps the token env (GUARD3 M1). Once only,
    /// as the pgid may be reused after every member is gone.
    pub fn stop(&mut self) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        drop(self.stdin.take());
        let group = format!("-{}", self.child.id());
        let exited = wait(&mut self.child, STOP_STEP);
        kill("-TERM", &group);
        if !exited {
            wait(&mut self.child, STOP_STEP);
        }
        kill("-KILL", &group);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.stop();
    }
}

fn kill(sig: &str, group: &str) {
    let _ = Command::new("/bin/kill").args([sig, "--", group]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

fn wait(child: &mut Child, d: Duration) -> bool {
    let end = Instant::now() + d;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => return false,
        }
    }
}
