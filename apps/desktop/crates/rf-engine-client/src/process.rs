use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rf_code_state::Generation;

use crate::error::ClientError;
use crate::limits::EngineLimits;

/// The only child environment variables the engine may inherit. POC path/trace variables and all
/// other application secrets are absent by construction (GUARD3 F7).
/// HOME and CODEX_HOME are opaque OS values from the same launcher (C1 r8.1 M-1): preserve
/// missing, empty and non-UTF8 values without interpreting, logging or hashing them.
const ENV_ALLOWLIST: &[&str] =
    &["HOME", "CODEX_HOME", "PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "USER", "SHELL", "SYSTEMROOT"];

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub generation: Generation,
    pub cwd: PathBuf,
    /// Private on purpose: production callers must use [`EngineConfig::bundled`], which is the
    /// only place that computes the fixed `<Contents>/Helpers/rf-engine` path (G1-L1).
    helper: PathBuf,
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

/// One "this worker finished" flag. The supervisor waits for the parser, not just the stdout
/// reader, before publishing `Exited`, so a queued protocol violation or the last normal response
/// cannot lose the race to a clean-looking exit (G1-M1).
#[derive(Debug)]
pub struct DoneSignal {
    inner: Mutex<bool>,
    wake: Condvar,
}

impl DoneSignal {
    pub fn new() -> Self {
        Self { inner: Mutex::new(false), wake: Condvar::new() }
    }

    pub fn mark(&self) {
        let mut done = self.inner.lock().expect("done-signal mutex poisoned");
        *done = true;
        self.wake.notify_all();
    }

    pub fn wait(&self) {
        let mut done = self.inner.lock().expect("done-signal mutex poisoned");
        while !*done {
            done = self.wake.wait(done).expect("done-signal mutex poisoned");
        }
    }

    pub fn wait_until(&self, deadline: Instant) -> bool {
        let mut done = self.inner.lock().expect("done-signal mutex poisoned");
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (next, _) = self
                .wake
                .wait_timeout(done, deadline.saturating_duration_since(now))
                .expect("done-signal mutex poisoned");
            done = next;
        }
        true
    }
}

impl Default for DoneSignal {
    fn default() -> Self {
        Self::new()
    }
}

/// How long a terminated process group gets to honour `TERM` before `KILL`.
pub const PROCESS_GROUP_GRACE: Duration = Duration::from_millis(250);
const PROCESS_GROUP_KILL_WAIT: Duration = Duration::from_millis(500);

#[cfg(unix)]
fn signal_group(pid: u32, signal: &str) -> bool {
    Command::new("/bin/kill")
        .arg(format!("-{signal}"))
        .arg(format!("-{pid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn group_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .arg("-0")
        .arg(format!("-{pid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// One signal to a process group. `pid <= 1` is refused so `-0`/`-1` can never become a signal
/// target; there is no direct-pid fallback, which keeps a recycled PID out of reach (G1-L2).
#[cfg(unix)]
pub fn kill_process_group(pid: u32, signal: &str) -> io::Result<()> {
    if pid <= 1 {
        return Ok(());
    }
    let _ = signal_group(pid, signal);
    Ok(())
}

#[cfg(not(unix))]
pub fn kill_process_group(pid: u32, _signal: &str) -> io::Result<()> {
    if pid <= 1 {
        return Ok(());
    }
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).status()?;
    Ok(())
}

/// Terminate every process in the child's group: `TERM`, a short grace, then `KILL`. Returns only
/// after the group is gone (or the bounded wait expires), so a grandchild holding stdout cannot
/// leave the reader thread blocked forever. Called by the supervisor immediately after
/// `child.wait()` and by every fail-closed `EventSink::stop()` (G1-H2/G1-H3).
pub fn terminate_process_group(pid: u32) {
    if pid <= 1 {
        return;
    }
    #[cfg(unix)]
    {
        if !signal_group(pid, "TERM") {
            return;
        }
        let grace = Instant::now() + PROCESS_GROUP_GRACE;
        while group_alive(pid) {
            if Instant::now() >= grace {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !group_alive(pid) {
            return;
        }
        let _ = kill_process_group(pid, "KILL");
        let hard = Instant::now() + PROCESS_GROUP_KILL_WAIT;
        while group_alive(pid) && Instant::now() < hard {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = kill_process_group(pid, "KILL");
    }
}

/// One cleanup gate per engine generation. Every path that ends a run (supervisor after
/// `child.wait()`, a fail-closed sink stop, or a bounded shutdown) goes through [`ensure`], so the
/// process group is signalled exactly once and a concurrent caller waits for that cleanup to
/// finish instead of publishing `Stopped` early (G1-R2, G1-H3).
#[derive(Debug)]
pub struct GroupCleanup {
    pid: u32,
    cleaned: Mutex<bool>,
}

impl GroupCleanup {
    pub fn new(pid: u32) -> Arc<Self> {
        Arc::new(Self { pid, cleaned: Mutex::new(false) })
    }

    pub fn ensure(&self) {
        let mut cleaned = self.cleaned.lock().expect("group cleanup mutex poisoned");
        if !*cleaned {
            terminate_process_group(self.pid);
            *cleaned = true;
        }
    }
}

/// Wait for the child and publish its code. The supervisor is the only owner of `Child`.
///
/// It reclaims the child before cleaning the group (the PID cannot be reused while the group is
/// still referenced), then waits for the parser to drain queued lines. That ordering makes a
/// crash with a live grandchild both leak-free and join-safe, and keeps `ProtocolViolation`
/// ahead of `Exited` (G1-H2/G1-M1).
///
/// The parser wait follows the parser, not a fixed clock (G2N-H2): under G2-N backpressure the
/// parser may legitimately wait up to `event_send_timeout` for each event, so a fixed 2 s cut
/// dropped queued events and a trailing `ProtocolViolation` behind a clean `Exited(0)`. The wait
/// is still bounded: each window is `event_send_timeout` plus a margin, and it is only renewed
/// while the parser keeps handling lines. After the group cleanup stdout reaches EOF, so the
/// lines left are finite; a stuck consumer makes the parser itself fail closed with
/// `BacklogFull` inside the first window, and `shutdown` releases it at once (`begin_shutdown`).
/// When a window passes with no progress, `Exited` is offered anyway; the first recorded reason
/// still wins (`EventSink::stop`), so a reason the parser already set is never overwritten.
/// `parser_wait_max` caps the whole wait regardless of progress (G2N-R2): a descendant that left
/// the process group and keeps stdout open cannot renew the windows forever.
#[allow(clippy::too_many_arguments)]
pub fn start_supervisor(
    mut child: Child,
    exit: Arc<ExitState>,
    cleanup: Arc<GroupCleanup>,
    parser_done: Arc<DoneSignal>,
    activity: Arc<crate::event::Activity>,
    parser_stall: Duration,
    parser_wait_max: Duration,
    sink: Arc<crate::event::EventSink>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("rf-engine-client-supervisor".into())
        .spawn(move || {
            let status = child.wait();
            let code = status.ok().and_then(|status| status.code());
            // Publish the real exit first so a bounded shutdown does not misreport a crash as a
            // timeout, then clean descendants before any join.
            exit.mark_exited(code);
            cleanup.ensure();
            wait_for_parser(&parser_done, &activity, parser_stall, parser_wait_max);
            sink.stop(rf_code_state::EngineStop::Exited { code });
        })
        .expect("failed to start supervisor thread")
}

/// Wait for the parser while it makes progress: `true` when it finished, `false` when a whole
/// `stall` window passed without it handling a single line, or `max_total` passed in all.
fn wait_for_parser(
    parser_done: &DoneSignal,
    activity: &crate::event::Activity,
    stall: Duration,
    max_total: Duration,
) -> bool {
    // `None`: a cap too large for the clock, i.e. no total cap.
    let total = Instant::now().checked_add(max_total);
    let mut seen = activity.parser.load(std::sync::atomic::Ordering::Relaxed);
    loop {
        let window = Instant::now().checked_add(stall);
        let deadline = match (window, total) {
            (Some(window), Some(total)) => Some(window.min(total)),
            (window, total) => window.or(total),
        };
        let finished = match deadline {
            Some(deadline) => parser_done.wait_until(deadline),
            // Neither bound fits the clock: the parser's own timeout or `stop` ends it.
            None => {
                parser_done.wait();
                true
            }
        };
        if finished {
            return true;
        }
        if total.is_some_and(|total| Instant::now() >= total) {
            return false;
        }
        let now = activity.parser.load(std::sync::atomic::Ordering::Relaxed);
        if now == seen {
            return false;
        }
        seen = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G2N-H2: the supervisor wait is bounded by one stall window without progress, renews while
    /// the parser keeps handling lines, and ends at once when the parser finishes.
    #[test]
    fn parser_wait_is_bounded_by_progress() {
        use crate::event::Activity;
        let stall = Duration::from_millis(150);

        // No progress: one window, then give up.
        let (done, activity) = (DoneSignal::new(), Activity::default());
        let started = Instant::now();
        assert!(!wait_for_parser(&done, &activity, stall, Duration::MAX));
        let waited = started.elapsed();
        assert!(waited >= stall && waited < Duration::from_secs(1), "{waited:?}");

        // Progress for ~4 windows, then finish: the wait follows the parser to the end.
        let (done, activity) = (Arc::new(DoneSignal::new()), Arc::new(Activity::default()));
        let worker = {
            let (done, activity) = (done.clone(), activity.clone());
            std::thread::spawn(move || {
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(50));
                    activity.bump_parser();
                }
                done.mark();
            })
        };
        let started = Instant::now();
        assert!(wait_for_parser(&done, &activity, stall, Duration::MAX), "a working parser is not cut off");
        assert!(started.elapsed() >= Duration::from_millis(550), "{:?}", started.elapsed());
        worker.join().unwrap();

        // A window too large for the clock waits for the parser instead of panicking.
        let done = Arc::new(DoneSignal::new());
        let marker = {
            let done = done.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                done.mark();
            })
        };
        assert!(wait_for_parser(&done, &Activity::default(), Duration::MAX, Duration::MAX));
        marker.join().unwrap();
    }

    /// G2N-R2 (T-R2): a parser that keeps making progress, but never finishes, cannot hold the
    /// supervisor past `max_total`.
    #[test]
    fn t_r2_parser_wait_has_a_total_cap_even_with_progress() {
        use crate::event::Activity;
        use std::sync::atomic::{AtomicBool, Ordering};
        let (stall, max_total) = (Duration::from_millis(100), Duration::from_millis(350));
        let (done, activity) = (Arc::new(DoneSignal::new()), Arc::new(Activity::default()));
        let running = Arc::new(AtomicBool::new(true));
        let ticker = {
            let (activity, running) = (activity.clone(), running.clone());
            std::thread::spawn(move || {
                while running.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                    activity.bump_parser();
                }
            })
        };
        // The wait runs on its own thread so a missing cap fails this test instead of hanging it.
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let (done, activity) = (done.clone(), activity.clone());
            std::thread::spawn(move || {
                let started = Instant::now();
                let finished = wait_for_parser(&done, &activity, stall, max_total);
                let _ = tx.send((finished, started.elapsed()));
            });
        }
        let outcome = rx.recv_timeout(Duration::from_secs(3));
        running.store(false, Ordering::Relaxed);
        ticker.join().unwrap();
        let (finished, waited) =
            outcome.expect("the total cap must end the wait while the parser keeps making progress");
        assert!(!finished, "the total cap ends the wait");
        assert!(activity.parser.load(Ordering::Relaxed) >= 4, "the parser really kept making progress");
        assert!(waited >= max_total && waited < Duration::from_millis(700), "{waited:?}");
    }

    #[test]
    fn bundled_helper_is_the_contents_helpers_path() {
        let path = bundled_helper_path_for(Path::new("/Applications/RF Code.app/Contents/MacOS/RF Code")).unwrap();
        assert_eq!(path, Path::new("/Applications/RF Code.app/Contents/Helpers/rf-engine"));
    }
}
