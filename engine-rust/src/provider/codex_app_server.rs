//! Codex app-server, step 1a (ADR-0003 §5.1): check and start the bundled `codex-app-server`, and
//! move NDJSON objects in and out of it. Handshake, turns and approval answers: `session`.
//!
//! The access token reaches the child only as `ACCESS_TOKEN` in its environment: never argv, never a
//! line we write, never an error. Refresh, restart and `thread/resume` (§5.4, T8) come later.

mod session;
pub use session::{AppServer, BUILTIN_ITEMS, REQUEST_TIMEOUT};

use crate::auth::chatgpt::Secret;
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
/// Each step of stop: stdin EOF, then SIGTERM to the group, then SIGKILL (§5.1, ADR-0001 E9).
pub const STOP_STEP: Duration = Duration::from_secs(2);
/// Variables kept from our own environment (RF-ENGINE-ARCH §2.4). Log switches (`RUST_LOG`,
/// `RUST_BACKTRACE`, `CODEX_*`) and every other key are dropped.
pub const ENV_ALLOW: &[&str] = &["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL", "PATH", "SHELL"];
/// `-c` overrides (§5.1). The patch-tool switch and `history.persistence` wait for T7 to confirm
/// their names: an unknown key must not stop the child.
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
    /// A built-in tool item or approval request arrived (§6.1). The session is over.
    ToolsNotIsolated,
    /// The turn ended `interrupted`.
    Cancelled,
    /// The turn ended `failed`: one of the §7 codes, or `unknown`.
    Turn(&'static str),
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "codex_unavailable",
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
    loop {
        match f.read(&mut buf).map_err(|_| Error::Unavailable)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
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
}

impl Proc {
    /// Checks `exe`, then starts it with `codex_home` as `CODEX_HOME` and cwd, in its own process
    /// group. `parent_env` is normally `std::env::vars_os()`.
    pub fn spawn(
        exe: &Path,
        pinned: &[u8; 32],
        codex_home: &Path,
        token: &dyn AccessToken,
        parent_env: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, Error> {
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
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let Some(out) = out else { return };
            let mut r = BufReader::new(out);
            loop {
                let mut line = Vec::new();
                match r.by_ref().take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line) {
                    Ok(n) if n > 0 && line.len() <= MAX_LINE_BYTES => {}
                    _ => return,
                }
                match serde_json::from_slice::<Value>(&line) {
                    Ok(v) if v.is_object() => {
                        if tx.send(v).is_err() {
                            return;
                        }
                    }
                    _ => return,
                }
            }
        });
        Ok(Self { child, stdin, rx })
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

    /// Stdin EOF, `STOP_STEP`, SIGTERM to the group, `STOP_STEP`, SIGKILL.
    pub fn stop(&mut self) {
        drop(self.stdin.take());
        let group = format!("-{}", self.child.id());
        for sig in ["-TERM", "-KILL"] {
            if wait(&mut self.child, STOP_STEP) {
                return;
            }
            let _ = Command::new("/bin/kill")
                .args([sig, "--", &group])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.stop();
    }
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
