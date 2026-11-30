//! "Claude Agent" step 2: find the user's own Claude Code CLI (RF Code ships no CLI and no Node,
//! RF-CODE-AGENT-SDK-WO 1·2) and run it as a subprocess; `Stream` reads its output.
//! Authentication is the user's Anthropic API key only (WO 3). The run is fenced so no other
//! credential can be used, and so nothing in a user's or project's Claude setup can run:
//! - `--bare`: never reads OAuth credentials or the keychain, runs no hooks, plugins, MCP servers
//!   or CLAUDE.md (Claude Code docs, "bare mode").
//! - The environment is cleared. Only `PATH`, `HOME`, `ANTHROPIC_API_KEY` and a config directory owned
//!   by RF Code are set, so `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN` and a user
//!   `apiKeyHelper` in `~/.claude` are not seen.
//! - No tools at all (`--tools ""`, `--disallowedTools "*"`, `--strict-mcp-config`, one turn): the CLI
//!   must not run a tool outside RF Code's approval flow and shell-guard (WO 4). Linking its tools to
//!   that flow is ADR-0002's (ARCH); until then the agent can only answer in text.
//! - The prompt goes through stdin, never argv. stderr is dropped: its text never reaches the app.
//! - The child is killed when the `Run` is dropped (cancel) or by `kill`.
//!
//! [확인 필요] Minimum version, Windows and the CLI's own children on kill are ADR-0002's. Never run
//! against the real CLI.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdout, Command};

/// Oldest CLI accepted. [확인 필요] ADR-0002 fixes this; a placeholder until then.
pub const MIN_VERSION: (u32, u32, u32) = (2, 0, 0);
/// `--version` must answer within this, in at most `MAX_VERSION_BYTES`.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_VERSION_BYTES: usize = 256;
pub const MAX_KEY_BYTES: usize = 512;

const ARGS: &[&str] = &[
    "--bare",
    "-p",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--no-session-persistence",
    "--tools",
    "",
    "--disallowedTools",
    "*",
    "--strict-mcp-config",
    "--max-turns",
    "1",
];

/// The user's API key. `Debug` never shows it.
pub struct ApiKey(String);

impl ApiKey {
    /// Printable ASCII only, so it cannot carry a newline, NUL or a second variable.
    pub fn new(key: String) -> Option<Self> {
        let ok = (1..=MAX_KEY_BYTES).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic());
        ok.then_some(Self(key))
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(***)")
    }
}

/// Codes only, no path or CLI output (ADR-0001 §3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CliError {
    NotInstalled,
    NoVersion,
    TooOld,
    Unstartable,
}

#[derive(Debug, PartialEq)]
pub struct Cli {
    pub path: PathBuf,
    pub version: (u32, u32, u32),
}

/// `claude` in `PATH`, or the path the user chose. Then `--version` must name `MIN_VERSION` or later.
pub async fn detect(chosen: Option<&Path>, path_var: Option<OsString>) -> Result<Cli, CliError> {
    let is_file = |p: &PathBuf| p.is_absolute() && p.is_file();
    let path = match chosen {
        Some(p) => Some(p.to_path_buf()).filter(is_file),
        None => path_var.iter().flat_map(std::env::split_paths).map(|d| d.join("claude")).find(is_file),
    };
    let path = path.ok_or(CliError::NotInstalled)?;
    let mut child = command(&path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| CliError::Unstartable)?;
    let mut out = child.stdout.take().ok_or(CliError::Unstartable)?.take(MAX_VERSION_BYTES as u64);
    let mut text = String::new();
    let read = tokio::time::timeout(VERSION_TIMEOUT, out.read_to_string(&mut text)).await;
    let _ = child.start_kill();
    let _ = child.wait().await;
    if !matches!(read, Ok(Ok(_))) {
        return Err(CliError::NoVersion);
    }
    let version = parse_version(&text).ok_or(CliError::NoVersion)?;
    if version < MIN_VERSION {
        return Err(CliError::TooOld);
    }
    Ok(Cli { path, version })
}

/// The leading `X.Y.Z` of `claude --version` ("2.1.0 (Claude Code)").
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let word = text.split_whitespace().next()?;
    let mut parts = word.split('.').map(|p| p.parse::<u32>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// One running prompt. Read `stdout` with `Stream`; drop the `Run` to cancel (the child is killed).
pub struct Run {
    child: Child,
    pub stdout: ChildStdout,
}

impl Run {
    /// `config_dir` is RF Code's own, empty Claude config directory; `cwd` is where the CLI runs.
    pub fn start(cli: &Cli, key: &ApiKey, prompt: String, config_dir: &Path, cwd: &Path) -> Result<Self, CliError> {
        let mut cmd = command(&cli.path);
        cmd.args(ARGS)
            .env("ANTHROPIC_API_KEY", &key.0)
            .env("CLAUDE_CONFIG_DIR", config_dir)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = cmd.spawn().map_err(|_| CliError::Unstartable)?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(CliError::Unstartable);
        };
        // Written on the side: a CLI that does not read stdin must not stall the engine.
        tokio::spawn(async move {
            let _ = stdin.write_all(prompt.as_bytes()).await;
        });
        Ok(Self { child, stdout })
    }

    /// Kills the CLI and reaps it.
    pub async fn kill(mut self) {
        let _ = self.child.kill().await;
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }
}

/// A cleared environment with `PATH` and `HOME` only; stderr dropped; killed when dropped.
fn command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.env_clear().stderr(Stdio::null()).kill_on_drop(true);
    for var in ["PATH", "HOME"] {
        if let Some(v) = std::env::var_os(var) {
            cmd.env(var, v);
        }
    }
    cmd
}
