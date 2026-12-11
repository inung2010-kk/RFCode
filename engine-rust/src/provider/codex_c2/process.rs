//! Owned app-server process and bounded stdio. No shell, argv override, or environment inspection.
//! Transport threads never parse/log secret payloads. Failed cleanup remains a failure.
use super::{Error, LaunchGate, LauncherEnvironment, ARGV, LINE_MAX, QUEUE_SHARE_MAX};
use crate::provider::codex_cli::{check_package, Package, Signer};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;

pub enum Frame {
    Line(Vec<u8>),
    Eof,
    Fault(Error),
    Written(u64, bool),
}
struct Budget {
    bytes: Mutex<usize>,
}
impl Budget {
    fn reserve(&self, n: usize) -> Result<(), Error> {
        let mut b = self.bytes.lock().map_err(|_| Error::Transport)?;
        if *b + n > QUEUE_SHARE_MAX {
            return Err(Error::Limit);
        }
        *b += n;
        Ok(())
    }
    fn release(&self, n: usize) {
        if let Ok(mut b) = self.bytes.lock() {
            *b = b.saturating_sub(n);
        }
    }
}
struct Envelope {
    frame: Frame,
    size: usize,
    budget: Arc<Budget>,
}
impl Drop for Envelope {
    fn drop(&mut self) {
        self.budget.release(self.size);
    }
}
struct WriteFrame {
    ticket: u64,
    bytes: Vec<u8>,
    budget: Arc<Budget>,
}
impl Drop for WriteFrame {
    fn drop(&mut self) {
        self.budget.release(self.bytes.len());
    }
}
pub struct OwnedProcess {
    child: Child,
    group: u32,
    tx: Option<mpsc::SyncSender<WriteFrame>>,
    rx: mpsc::Receiver<Envelope>,
    workers: Vec<JoinHandle<()>>,
    budget: Arc<Budget>,
    closed: bool,
    tree: BTreeMap<u32, Identity>,
}
impl OwnedProcess {
    /// C1 must provide a fresh trust check and the same opaque launcher generation. This gate
    /// cannot be constructed while the canonical schema placeholder is absent.
    pub fn spawn(
        gate: &LaunchGate,
        environment: &LauncherEnvironment,
        package: &Package,
        signer: &dyn Signer,
        cwd: &Path,
    ) -> Result<Self, Error> {
        Self::launch(Self::checked_command(gate, environment, package, signer, cwd)?)
    }
    /// Prepare only after revalidating the original discovery chain. Kept separate so tests can
    /// exercise the exact production pre-spawn path without executing a CLI or codesign.
    fn checked_command(
        gate: &LaunchGate,
        environment: &LauncherEnvironment,
        package: &Package,
        signer: &dyn Signer,
        cwd: &Path,
    ) -> Result<Command, Error> {
        if gate.generation() != environment.generation {
            return Err(Error::Stale);
        }
        let (install, entry_link) = package.discovery_origin();
        if package.install != install {
            return Err(Error::VersionUnsupported);
        }
        package.revalidate(signer).map_err(|_| Error::Disabled)?;
        let checked = check_package(&package.root, install, entry_link, signer).map_err(|_| Error::Disabled)?;
        if !checked.same_discovery(package) || package.version.to_string() != super::CLI_VERSION {
            return Err(Error::VersionUnsupported);
        }
        let mut command = Command::new(&package.entry);
        command.args(ARGV).env_clear().envs(environment.values.iter().map(|(k, v)| (k, v))).current_dir(cwd);
        Ok(command)
    }
    fn launch(mut command: Command) -> Result<Self, Error> {
        let mut child = command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| Error::Transport)?;
        let group = child.id();
        let input = child.stdin.take().ok_or(Error::Transport)?;
        let output = child.stdout.take().ok_or(Error::Transport)?;
        let errors = child.stderr.take().ok_or(Error::Transport)?;
        let budget = Arc::new(Budget { bytes: Mutex::new(0) });
        let (frames, rx) = mpsc::sync_channel(64);
        let (tx, writes) = mpsc::sync_channel::<WriteFrame>(32);
        let reader_budget = budget.clone();
        let reader_tx = frames.clone();
        let reader = thread::spawn(move || {
            let mut reader = BufReader::with_capacity(8192, output);
            loop {
                let mut bytes = Vec::new();
                let frame = match (&mut reader).take(LINE_MAX as u64 + 2).read_until(b'\n', &mut bytes) {
                    Ok(0) => Frame::Eof,
                    Ok(_) if bytes.last() == Some(&b'\n') && bytes.len() <= LINE_MAX + 1 => {
                        bytes.pop();
                        Frame::Line(bytes)
                    }
                    Ok(_) => Frame::Fault(Error::Limit),
                    Err(_) => Frame::Fault(Error::Transport),
                };
                let end = !matches!(frame, Frame::Line(_));
                let n = match &frame {
                    Frame::Line(v) => v.len(),
                    _ => 0,
                };
                if reader_budget.reserve(n).is_err() {
                    let _ = reader_tx.send(Envelope {
                        frame: Frame::Fault(Error::Limit),
                        size: 0,
                        budget: reader_budget.clone(),
                    });
                    break;
                }
                if reader_tx.send(Envelope { frame, size: n, budget: reader_budget.clone() }).is_err() || end {
                    break;
                }
            }
        });
        let write_budget = budget.clone();
        let stderr_frames = frames.clone();
        let stderr_budget = budget.clone();
        let writer = thread::spawn(move || {
            let mut input = input;
            while let Ok(frame) = writes.recv() {
                let ok = input
                    .write_all(&frame.bytes)
                    .and_then(|()| input.write_all(b"\n"))
                    .and_then(|()| input.flush())
                    .is_ok();
                if frames
                    .send(Envelope { frame: Frame::Written(frame.ticket, ok), size: 0, budget: write_budget.clone() })
                    .is_err()
                    || !ok
                {
                    break;
                }
            }
        });
        // Discard bounded chunks. No stderr strings are put into app events or retained.
        let stderr = thread::spawn(move || {
            let mut errors = errors;
            let mut bytes = [0u8; 8192];
            let mut total = 0usize;
            loop {
                match errors.read(&mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        total = total.saturating_add(n);
                        if total > super::LINE_MAX {
                            let _ = stderr_frames.send(Envelope {
                                frame: Frame::Fault(Error::Limit),
                                size: 0,
                                budget: stderr_budget.clone(),
                            });
                            break;
                        }
                    }
                }
            }
        });
        let mut process = Self {
            child,
            group,
            tx: Some(tx),
            rx,
            workers: vec![reader, writer, stderr],
            budget,
            closed: false,
            tree: BTreeMap::new(),
        };
        if process.observe_descendants().is_err() {
            let _ = process.kill();
            let _ = process.join(Duration::from_secs(2));
            return Err(Error::Cleanup);
        }
        Ok(process)
    }
    /// Queue has a total byte budget, not line-count * maximum-line allocation.
    pub fn queued_bytes(&self) -> usize {
        self.budget.bytes.lock().map(|b| *b).unwrap_or(QUEUE_SHARE_MAX)
    }
    pub fn send(&self, ticket: u64, bytes: Vec<u8>) -> Result<(), Error> {
        if bytes.len() > LINE_MAX {
            return Err(Error::Limit);
        }
        let tx = self.tx.as_ref().ok_or(Error::Transport)?;
        self.budget.reserve(bytes.len())?;
        tx.try_send(WriteFrame { ticket, bytes, budget: self.budget.clone() }).map_err(|_| Error::Transport)
    }
    pub fn receive(&self, timeout: Duration) -> Result<Option<Frame>, Error> {
        match self.rx.recv_timeout(timeout) {
            Ok(mut e) => {
                let frame = std::mem::replace(&mut e.frame, Frame::Eof);
                Ok(Some(frame))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(_) => Err(Error::Transport),
        }
    }
    pub fn terminate(&mut self) -> Result<(), Error> {
        self.tx.take();
        self.signal_tree("-TERM")
    }
    pub fn kill(&mut self) -> Result<(), Error> {
        self.tx.take();
        self.signal_tree("-KILL")
    }
    /// Bounded local reap/join. Drains frames so blocked workers can finish after KILL.
    /// Even local success returns CleanupUnverified: census is not an exhaustive ownership proof.
    pub fn join(&mut self, limit: Duration) -> Result<(), Error> {
        let end = Instant::now() + limit;
        loop {
            while self.rx.try_recv().is_ok() {}
            let reaped = self.child.try_wait().map_err(|_| Error::Cleanup)?.is_some();
            if reaped && self.workers.iter().all(JoinHandle::is_finished) {
                break;
            }
            if Instant::now() >= end {
                return Err(Error::Cleanup);
            }
            thread::sleep(Duration::from_millis(5));
        }
        if group_alive(self.group)? {
            return Err(Error::Cleanup);
        }
        let current = snapshot()?;
        if self.tree.iter().any(|(pid, id)| current.get(pid).is_some_and(|p| p.start == id.start)) {
            return Err(Error::Cleanup);
        }
        for worker in self.workers.drain(..) {
            worker.join().map_err(|_| Error::Cleanup)?;
        }
        self.closed = true;
        // Census cannot prove that no child detached/reparented between observations.
        // Local resources are reaped, but whole ownership cleanup is NOT established.
        Err(Error::CleanupUnverified)
    }
    pub fn known_resources_reaped(&self) -> bool {
        self.closed
    }
    /// Capture at thread/tool starts and cleanup, never with idle polling. No argv or environment
    /// columns are read. Retain start identities so a reused PID is not signalled as our child.
    pub fn observe_descendants(&mut self) -> Result<(), Error> {
        let current = snapshot()?;
        if self.tree.is_empty() {
            let root = current.get(&self.group).ok_or(Error::Cleanup)?;
            self.tree.insert(self.group, root.clone());
        }
        loop {
            let before = self.tree.len();
            for (pid, id) in &current {
                let parent = current
                    .get(&id.parent)
                    .is_some_and(|p| self.tree.get(&id.parent).is_some_and(|saved| saved.start == p.start));
                let group_owned = id.group == self.group && self.tree.contains_key(&self.group);
                if parent || group_owned {
                    if let Some(saved) = self.tree.get(pid) {
                        if saved.start != id.start {
                            return Err(Error::Cleanup);
                        }
                    } else {
                        self.tree.insert(*pid, id.clone());
                    }
                }
            }
            if self.tree.len() > 4096 {
                return Err(Error::Limit);
            }
            if before == self.tree.len() {
                return Ok(());
            }
        }
    }
    fn signal_tree(&mut self, sig: &str) -> Result<(), Error> {
        self.observe_descendants()?;
        let current = snapshot()?;
        // Signal descendants even if they entered their own process group/session. Retain the
        // original group signal to cover a fork between the snapshot and signal.
        let mut targets: Vec<String> = self
            .tree
            .iter()
            .rev()
            .filter(|(pid, saved)| current.get(pid).is_some_and(|id| id.start == saved.start))
            .map(|(pid, _)| pid.to_string())
            .collect();
        targets.push(format!("-{}", self.group));
        signal_targets(sig, &targets)
    }
    #[cfg(test)]
    pub(super) fn leader_exited(&mut self) -> Result<bool, Error> {
        self.child.try_wait().map(|status| status.is_some()).map_err(|_| Error::Cleanup)
    }
    #[cfg(test)]
    pub(super) fn fake(command: Command) -> Result<Self, Error> {
        Self::launch(command)
    }
}
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.kill();
            let _ = self.join(Duration::from_secs(2));
        }
    }
}
#[derive(Clone)]
struct Identity {
    parent: u32,
    group: u32,
    start: String,
}
fn snapshot() -> Result<BTreeMap<u32, Identity>, Error> {
    let mut child = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid=,pgid=,lstart="])
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Cleanup)?;
    let output = child.stdout.take().ok_or(Error::Cleanup)?;
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        let result = output.take(2 * 1024 * 1024 + 1).read_to_end(&mut out);
        (result, out)
    });
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err(Error::Cleanup),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                return Err(Error::Cleanup);
            }
        }
    }
    while !reader.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    if !reader.is_finished() {
        return Err(Error::Cleanup);
    }
    let (result, out) = reader.join().map_err(|_| Error::Cleanup)?;
    result.map_err(|_| Error::Cleanup)?;
    if out.len() > 2 * 1024 * 1024 {
        return Err(Error::Limit);
    }
    let text = std::str::from_utf8(&out).map_err(|_| Error::Cleanup)?;
    let mut table = BTreeMap::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 8 {
            return Err(Error::Cleanup);
        }
        let num = |i: usize| fields[i].parse::<u32>().map_err(|_| Error::Cleanup);
        table.insert(num(0)?, Identity { parent: num(1)?, group: num(2)?, start: fields[3..].join(" ") });
    }
    Ok(table)
}
fn signal_targets(sig: &str, targets: &[String]) -> Result<(), Error> {
    let mut command = Command::new("/bin/kill");
    command
        .args([sig, "--"])
        .args(targets)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| Error::Cleanup)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                return Err(Error::Cleanup);
            }
        }
    }
}
fn group_alive(group: u32) -> Result<bool, Error> {
    let mut child = Command::new("/bin/kill")
        .args(["-0", "--", &format!("-{group}")])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Cleanup)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s.success()),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                return Err(Error::Cleanup);
            }
        }
    }
}
