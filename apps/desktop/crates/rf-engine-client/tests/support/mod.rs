use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rf_code_state::{AppState, Generation, Input};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits, EventReceiver};

static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("rf-engine-client-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
pub fn write_script(dir: &TempDir, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path().join("fake-engine.sh");
    fs::write(&path, format!("#!/bin/sh\nset -u\n{body}\n")).expect("write fake script");
    let mut permissions = fs::metadata(&path).expect("stat fake script").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod fake script");
    path
}

pub struct Harness {
    _dir: TempDir,
    pub script: PathBuf,
    pub client: EngineClient,
    pub events: EventReceiver,
    pub state: AppState,
}

impl Harness {
    pub fn start(label: &str, body: &str, limits: EngineLimits) -> Self {
        let dir = TempDir::new(label);
        let script = write_script(&dir, body);
        let config = EngineConfig::for_test(script.clone(), dir.path(), Generation(1), limits);
        let mut client = EngineClient::spawn(config).expect("spawn fake engine");
        let events = client.take_events().expect("one event receiver");
        let mut state = AppState::new();
        let commands = state.reduce(Input::StartEngine);
        for command in commands {
            client.send(command).expect("send start command");
        }
        Self { _dir: dir, script, client, events, state }
    }

    pub fn pump_until(&mut self, timeout: Duration, predicate: impl Fn(&AppState) -> bool) {
        let deadline = Instant::now() + timeout;
        loop {
            if predicate(&self.state) {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "condition not reached: phase={:?}", self.state.phase());
            let input = self.events.recv_timeout(remaining).expect("event before deadline");
            // App commands (conversation files) are not for the engine.
            for command in self.state.reduce(input).into_iter().filter(|c| c.generation().is_some()) {
                self.client.send(command).expect("send state command");
            }
        }
    }

    pub fn send_input(&mut self, input: Input) {
        for command in self.state.reduce(input).into_iter().filter(|c| c.generation().is_some()) {
            self.client.send(command).expect("send state command");
        }
    }
}
