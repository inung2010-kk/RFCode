use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use rf_code_state::Generation;

use crate::error::ClientError;
use crate::limits::EngineLimits;

/// The only child environment variables the engine may inherit. POC path/trace variables and all
/// other application secrets are absent by construction (GUARD3 F7).
const ENV_ALLOWLIST: &[&str] = &["HOME", "PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "USER", "SHELL", "SYSTEMROOT"];

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub generation: Generation,
    pub cwd: PathBuf,
    pub helper: PathBuf,
    pub limits: EngineLimits,
}

impl EngineConfig {
    /// Production constructor: only `<app>/Contents/Helpers/rf-engine` (no PATH, CWD or env lookup).
    pub fn bundled(generation: Generation, cwd: impl Into<PathBuf>) -> Result<Self, ClientError> {
        Ok(Self { generation, cwd: cwd.into(), helper: bundled_helper_path()?, limits: EngineLimits::default() })
    }

    /// Test seam. Production callers use [`EngineConfig::bundled`]; this does not read any env var.
    #[doc(hidden)]
    pub fn for_test(
        helper: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        generation: Generation,
        limits: EngineLimits,
    ) -> Self {
        Self { generation, cwd: cwd.into(), helper: helper.into(), limits }
    }
}

/// `<Contents>/MacOS/<app>` -> `<Contents>/Helpers/rf-engine`.
pub fn bundled_helper_path() -> Result<PathBuf, ClientError> {
    let exe = std::env::current_exe().map_err(ClientError::Io)?;
    bundled_helper_path_for(&exe)
}

fn bundled_helper_path_for(exe: &Path) -> Result<PathBuf, ClientError> {
    let macos = exe.parent().ok_or_else(|| ClientError::InvalidHelper("executable has no parent".into()))?;
    let contents =
        macos.parent().ok_or_else(|| ClientError::InvalidHelper("executable has no bundle parent".into()))?;
    Ok(contents.join("Helpers").join("rf-engine"))
}

fn validate_helper(path: &Path) -> Result<(), ClientError> {
    let metadata = fs::symlink_metadata(path).map_err(ClientError::Io)?;
    if metadata.file_type().is_symlink() {
        return Err(ClientError::InvalidHelper("helper must not be a symlink".into()));
    }
    if !metadata.is_file() {
        return Err(ClientError::InvalidHelper("helper is not a regular file".into()));
    }
    Ok(())
}

pub struct SpawnedChild {
    pub child: Child,
    pub pid: u32,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
}

pub fn spawn_child(config: &EngineConfig) -> Result<SpawnedChild, ClientError> {
    validate_helper(&config.helper)?;
    let mut command = Command::new(&config.helper);
    command.current_dir(&config.cwd).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for key in ENV_ALLOWLIST {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(ClientError::Io)?;
    let pid = child.id();
    let stdin = match child.stdin.take() {
        Some(stdin) => stdin,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ClientError::InvalidHelper("child stdin was not piped".into()));
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ClientError::InvalidHelper("child stdout was not piped".into()));
        }
    };
    Ok(SpawnedChild { child, pid, stdin, stdout })
}

/// Exit status shared with the supervisor thread. `wait_until` is a condvar wait, not a poll loop.
#[derive(Debug)]
pub struct ExitState {
    inner: Mutex<ExitInner>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct ExitInner {
    exited: bool,
    code: Option<i32>,
}

impl ExitState {
    pub fn new() -> Self {
        Self { inner: Mutex::new(ExitInner::default()), wake: Condvar::new() }
    }

    pub fn mark_exited(&self, code: Option<i32>) {
        let mut inner = self.inner.lock().expect("exit mutex poisoned");
        inner.exited = true;
        inner.code = code;
        self.wake.notify_all();
    }

    pub fn wait_until(&self, deadline: Instant) -> bool {
        let mut inner = self.inner.lock().expect("exit mutex poisoned");
        while !inner.exited {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (next, _) =
                self.wake.wait_timeout(inner, deadline.saturating_duration_since(now)).expect("exit mutex poisoned");
            inner = next;
        }
        true
    }

    pub fn code(&self) -> Option<i32> {
        self.inner.lock().expect("exit mutex poisoned").code
    }
}

impl Default for ExitState {
    fn default() -> Self {
        Self::new()
    }
}

/// Lets the supervisor wait for the stdout reader before publishing a normal exit. Without this,
/// a truncated tail can race with `Exited` and lose its fail-closed reason.
#[derive(Debug)]
pub struct ReaderDone {
    inner: Mutex<bool>,
    wake: Condvar,
}

impl ReaderDone {
    pub fn new() -> Self {
        Self { inner: Mutex::new(false), wake: Condvar::new() }
    }

    pub fn mark(&self) {
        let mut done = self.inner.lock().expect("reader-done mutex poisoned");
        *done = true;
        self.wake.notify_all();
    }

    pub fn wait_until(&self, deadline: Instant) {
        let mut done = self.inner.lock().expect("reader-done mutex poisoned");
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            let (next, _) = self
                .wake
                .wait_timeout(done, deadline.saturating_duration_since(now))
                .expect("reader-done mutex poisoned");
            done = next;
        }
    }
}

impl Default for ReaderDone {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(unix)]
pub fn kill_process_group(pid: u32, signal: &str) -> io::Result<()> {
    let group = format!("-{pid}");
    let status = Command::new("/bin/kill").arg(format!("-{signal}")).arg(&group).stderr(Stdio::null()).status()?;
    if status.success() {
        return Ok(());
    }
    // The group may already be gone; a direct pid signal is a harmless fallback.
    let _ = Command::new("/bin/kill").arg(format!("-{signal}")).arg(pid.to_string()).stderr(Stdio::null()).status();
    Ok(())
}

#[cfg(not(unix))]
pub fn kill_process_group(pid: u32, _signal: &str) -> io::Result<()> {
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).status()?;
    Ok(())
}

/// Wait for the child and publish its code. The supervisor is the only owner of `Child`.
pub fn start_supervisor(
    mut child: Child,
    exit: std::sync::Arc<ExitState>,
    reader_done: std::sync::Arc<ReaderDone>,
    sink: std::sync::Arc<crate::event::EventSink>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("rf-engine-client-supervisor".into())
        .spawn(move || {
            let status = child.wait();
            // Give the reader a chance to turn a truncated tail into ProtocolViolation before a
            // clean-looking exit can claim the one Stopped event.
            reader_done.wait_until(Instant::now() + std::time::Duration::from_millis(500));
            let code = status.ok().and_then(|status| status.code());
            exit.mark_exited(code);
            sink.stop(rf_code_state::EngineStop::Exited { code });
        })
        .expect("failed to start supervisor thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_helper_is_the_contents_helpers_path() {
        let path = bundled_helper_path_for(Path::new("/Applications/RF Code.app/Contents/MacOS/RF Code")).unwrap();
        assert_eq!(path, Path::new("/Applications/RF Code.app/Contents/Helpers/rf-engine"));
    }
}
