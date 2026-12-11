//! Worker bridge between the UI and `rf-engine-client` (ATLAS G2 §2-4, GUARD3 G1 §8-1).
//!
//! `EngineClient::spawn`, `send` and `shutdown` may block (process start, process-group
//! termination up to ~750 ms, shutdown grace 1.5 s + 2 s hard limit). They all run on one worker
//! thread that owns the client. The UI thread only pushes commands into an unbounded std channel
//! (never blocks) and receives one-shot replies. GPUI-free so it can be tested here.

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::{self, JoinHandle};

use rf_code_state::{Command, Generation};
use rf_engine_client::{EngineClient, EventReceiver};

/// Builds the client for one generation in one folder (`cwd`, already checked by the app and
/// verified again by `_rf/workspace/open`). Production uses the bundled helper; tests inject scripts.
pub type EngineFactory = Box<dyn FnMut(Generation, &Path) -> Result<EngineClient, String> + Send>;

/// Reply to `SpawnEngine`: the generation's event receiver, or why the child did not start.
pub type SpawnReply = Result<EventReceiver, String>;

enum Job {
    Command(Command, Option<SyncSender<SpawnReply>>),
    /// `ShutdownEngine` whose caller waits for the child to be gone (a folder switch, §4).
    Shutdown(Command, SyncSender<()>),
    Finish(SyncSender<()>),
}

pub struct Bridge {
    jobs: Sender<Job>,
    worker: Option<JoinHandle<()>>,
}

impl Bridge {
    pub fn start(factory: EngineFactory) -> std::io::Result<Self> {
        let (jobs, rx) = channel();
        let worker = thread::Builder::new().name("rf-code-engine-worker".into()).spawn(move || run(factory, rx))?;
        Ok(Self { jobs, worker: Some(worker) })
    }

    /// Queue one command; returns at once. `SpawnEngine` also returns where its result arrives.
    pub fn dispatch(&self, command: Command) -> Option<Receiver<SpawnReply>> {
        let (reply, rx) = if matches!(command, Command::SpawnEngine { .. }) {
            let (tx, rx) = sync_channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        // A send error means the worker already finished; the command has no engine to reach.
        let _ = self.jobs.send(Job::Command(command, reply));
        rx
    }

    /// Queue `ShutdownEngine`; the receiver gets one `()` once that generation's child is gone
    /// (or there was none). A folder switch starts the next engine only after this (§4).
    pub fn shutdown(&self, command: Command) -> Receiver<()> {
        let (tx, rx) = sync_channel(1);
        let _ = self.jobs.send(Job::Shutdown(command, tx));
        rx
    }

    /// Ask the worker to shut down any live client (after the queued commands) and exit. The
    /// receiver gets one `()` when the child is gone; it disconnects if the worker died.
    pub fn finish(&self) -> Receiver<()> {
        let (tx, rx) = sync_channel(1);
        let _ = self.jobs.send(Job::Finish(tx));
        rx
    }

    /// Wait for the worker thread. Only after `finish()` reported done, so this never blocks long.
    pub fn join(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(mut factory: EngineFactory, jobs: Receiver<Job>) {
    let mut client: Option<EngineClient> = None;
    // Ends when the UI dropped the bridge (sender gone) or asked to finish.
    while let Ok(job) = jobs.recv() {
        match job {
            Job::Command(Command::SpawnEngine { generation, cwd, .. }, reply) => {
                // A restart is a new client; the old one is finished first (Drop is a bounded
                // shutdown, kept off the UI thread here).
                drop(client.take());
                let result = factory(generation, Path::new(&cwd)).and_then(|mut c| {
                    let events = c.take_events().ok_or_else(|| "event receiver already taken".to_string());
                    client = Some(c);
                    events
                });
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Job::Command(command @ Command::ShutdownEngine { .. }, _) => shutdown(&mut client, command),
            Job::Shutdown(command, done) => {
                shutdown(&mut client, command);
                let _ = done.send(());
            }
            Job::Command(command, _) => {
                if let Some(c) = client.as_mut() {
                    // Wrong generation and closed writers are refused by the client; a failed
                    // write ends the run with `Stopped`, which reaches the state as an event.
                    let _ = c.send(command);
                }
            }
            Job::Finish(done) => {
                drop(client.take());
                let _ = done.send(());
                return;
            }
        }
    }
    drop(client.take());
}

/// Shut the matching client down and drop it; returns once its child is gone.
fn shutdown(client: &mut Option<EngineClient>, command: Command) {
    if client.as_ref().is_some_and(|c| Some(c.generation()) == command.generation())
        && let Some(mut c) = client.take()
    {
        let _ = c.send(command);
        drop(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use rf_code_state::{EngineEvent, EngineStop, FolderRunId, Input, OpId, ReplyBody};
    use rf_engine_client::{EngineConfig, EngineLimits};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rf-code-app-bridge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("engine.sh");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    fn factory(helper: PathBuf, cwd: PathBuf, limits: EngineLimits) -> EngineFactory {
        Box::new(move |generation, _| {
            EngineClient::spawn(EngineConfig::for_test(helper.clone(), cwd.clone(), generation, limits.clone()))
                .map_err(|e| e.to_string())
        })
    }

    fn spawn(generation: Generation) -> Command {
        Command::SpawnEngine { generation, run: FolderRunId(1), cwd: "/Users/example/Projects/App".into() }
    }

    /// Answers `initialize` once, then reads stdin until EOF.
    const INIT_THEN_WAIT: &str = r#"read line
id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
while read line; do :; done"#;

    #[test]
    fn commands_reach_the_engine_and_events_come_back() {
        let dir = temp_dir("roundtrip");
        let helper = script(&dir, INIT_THEN_WAIT);
        let mut bridge = Bridge::start(factory(helper, dir.clone(), EngineLimits::default())).expect("bridge");
        let generation = Generation(1);
        let events = bridge
            .dispatch(spawn(generation))
            .expect("spawn reply")
            .recv_timeout(Duration::from_secs(5))
            .expect("worker replied")
            .expect("spawned");
        bridge.dispatch(Command::Initialize { generation, op: OpId(1) });
        let input = events.recv_timeout(Duration::from_secs(5)).expect("event");
        assert_eq!(
            input,
            Input::Engine { generation, event: EngineEvent::Reply { op: OpId(1), result: Ok(ReplyBody::Initialized) } }
        );
        bridge.finish().recv_timeout(Duration::from_secs(10)).expect("finished");
        bridge.join();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dispatch_never_blocks_on_a_slow_shutdown() {
        let dir = temp_dir("slow");
        // Ignores stdin EOF and SIGTERM-less exit for a while: shutdown must wait out the grace.
        let helper = script(&dir, "trap '' TERM\nwhile read line; do :; done\n/bin/sleep 3");
        let limits = EngineLimits { shutdown_grace: Duration::from_millis(800), ..EngineLimits::default() };
        let mut bridge = Bridge::start(factory(helper, dir.clone(), limits)).expect("bridge");
        let generation = Generation(1);
        let _events = bridge
            .dispatch(spawn(generation))
            .expect("reply")
            .recv_timeout(Duration::from_secs(5))
            .expect("worker replied")
            .expect("spawned");
        let started = Instant::now();
        bridge.dispatch(Command::ShutdownEngine { generation });
        bridge.dispatch(Command::Initialize { generation, op: OpId(9) });
        let done = bridge.finish();
        let enqueue_time = started.elapsed();
        assert!(enqueue_time < Duration::from_millis(50), "UI-side calls took {enqueue_time:?}");
        done.recv_timeout(Duration::from_secs(10)).expect("worker finished");
        assert!(started.elapsed() >= Duration::from_millis(700), "the shutdown wait happened on the worker");
        bridge.join();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn spawn_failure_is_reported_not_panicked() {
        let dir = temp_dir("missing");
        let mut bridge =
            Bridge::start(factory(dir.join("no-such-engine"), dir.clone(), EngineLimits::default())).expect("bridge");
        let reply = bridge
            .dispatch(spawn(Generation(1)))
            .expect("reply")
            .recv_timeout(Duration::from_secs(5))
            .expect("worker replied");
        assert!(reply.is_err());
        // Commands without a client are dropped; the worker keeps serving.
        bridge.dispatch(Command::Initialize { generation: Generation(1), op: OpId(1) });
        bridge.finish().recv_timeout(Duration::from_secs(5)).expect("finished");
        bridge.join();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn finish_shuts_the_child_down_and_events_end_with_stopped() {
        let dir = temp_dir("finish");
        let helper = script(&dir, "while read line; do :; done");
        let mut bridge = Bridge::start(factory(helper, dir.clone(), EngineLimits::default())).expect("bridge");
        let generation = Generation(1);
        let events = bridge
            .dispatch(spawn(generation))
            .expect("reply")
            .recv_timeout(Duration::from_secs(5))
            .expect("worker replied")
            .expect("spawned");
        bridge.finish().recv_timeout(Duration::from_secs(10)).expect("finished");
        bridge.join();
        let mut last = None;
        while let Some(input) = events.recv() {
            last = Some(input);
        }
        assert!(
            matches!(last, Some(Input::Engine { event: EngineEvent::Stopped(EngineStop::Exited { .. }), .. })),
            "{last:?}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn g4b_the_folder_reaches_the_factory_and_shutdown_waits_for_the_child() {
        let dir = temp_dir("cwd");
        let helper = script(&dir, "while read line; do :; done");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let inner = dir.clone();
        let mut bridge = Bridge::start(Box::new(move |generation, cwd: &Path| {
            record.lock().unwrap().push((generation, cwd.to_path_buf()));
            EngineClient::spawn(EngineConfig::for_test(
                helper.clone(),
                inner.clone(),
                generation,
                EngineLimits::default(),
            ))
            .map_err(|e| e.to_string())
        }))
        .expect("bridge");
        let generation = Generation(3);
        let cwd = dir.to_string_lossy().to_string();
        let events = bridge
            .dispatch(Command::SpawnEngine { generation, run: FolderRunId(2), cwd: cwd.clone() })
            .expect("reply")
            .recv_timeout(Duration::from_secs(5))
            .expect("worker replied")
            .expect("spawned");
        assert_eq!(*seen.lock().unwrap(), vec![(generation, PathBuf::from(&cwd))]);
        bridge.shutdown(Command::ShutdownEngine { generation }).recv_timeout(Duration::from_secs(10)).expect("acked");
        // The child is gone when the ack arrives: its events have already ended.
        let mut last = None;
        while let Some(input) = events.recv() {
            last = Some(input);
        }
        assert!(matches!(last, Some(Input::Engine { event: EngineEvent::Stopped(_), .. })), "{last:?}");
        // No client (or another generation): still acked at once.
        bridge
            .shutdown(Command::ShutdownEngine { generation: Generation(9) })
            .recv_timeout(Duration::from_secs(2))
            .expect("acked");
        bridge.finish().recv_timeout(Duration::from_secs(5)).expect("finished");
        bridge.join();
        let _ = fs::remove_dir_all(dir);
    }
}
