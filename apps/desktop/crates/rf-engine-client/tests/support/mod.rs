use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rf_code_state::{AppState, Command, Folder, FolderIdentity, Generation, Input};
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

/// G4-B workspace arms spliced into every fake engine's `case`: open echoes the app's own
/// `cwd`/`expectedIdentity` back (the params object is the last member of the line in either JSON
/// key order) and refresh repeats the last open.
pub const WORKSPACE_ARMS: &str = r#"
    *'"method":"_rf/workspace/open"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      ws=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"params":[{]"cwd":(.*),"expectedIdentity":([{][^}]*[}])[}][}]$/{"path":\1,"identity":\2,"branch":"main"}/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"workspace":%s,"simulationOnly":true}}\n' "$id" "$ws"
      ;;
    *'"method":"_rf/workspace/refresh"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"workspace":%s,"simulationOnly":true}}\n' "$id" "$ws"
      ;;"#;

/// G4-C connection arms spliced next to [`WORKSPACE_ARMS`]: the engine's snapshot (Claude Code
/// ready, seq 0) and its capabilities (a test build: chat allowed, fixture policy).
pub const CONNECTION_ARMS: &str = r#"
    *'"method":"_rf/listConnections"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"kinds":[{"kind":"claude_code","label":"Claude Code","available":true}],"active":{"seq":0,"kind":"claude_code","state":"ready"}}}\n' "$id"
      ;;
    *'"method":"_rf/connection/capabilities"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"version":2,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"fixture"},{"kind":"codex_app_server","canLogin":true,"canChat":false,"executionPolicy":"disabled"}]}}\n' "$id"
      ;;"#;

/// Add [`WORKSPACE_ARMS`] and [`CONNECTION_ARMS`] after the first `case "$line" in`.
pub fn with_workspace(body: &str) -> String {
    body.replacen("case \"$line\" in", &format!("case \"$line\" in{WORKSPACE_ARMS}{CONNECTION_ARMS}"), 1)
}

/// The harness folder: the fake engine's own directory with a fixed identity it echoes back.
pub fn folder_of(path: &Path) -> Folder {
    Folder {
        path: path.to_str().expect("UTF-8 temp dir").to_owned(),
        identity: FolderIdentity { dev: "1".into(), ino: "42".into(), birth_sec: "1700000000".into(), birth_nsec: 7 },
    }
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
        Self::start_script(label, &with_workspace(body), limits)
    }

    /// Like [`Harness::start`] without the default workspace arms (the body brings its own).
    pub fn start_script(label: &str, body: &str, limits: EngineLimits) -> Self {
        let dir = TempDir::new(label);
        let script = write_script(&dir, body);
        let config = EngineConfig::for_test(script.clone(), dir.path(), Generation(1), limits);
        let mut client = EngineClient::spawn(config).expect("spawn fake engine");
        let events = client.take_events().expect("one event receiver");
        let mut state = AppState::new();
        let flush = state.reduce(Input::OpenFolder { folder: folder_of(dir.path()), now_ms: 0 });
        assert_eq!(flush, vec![Command::FlushSaves]);
        let commands = state.reduce(Input::SavesFlushed { ok: true });
        assert!(matches!(commands.first(), Some(Command::SpawnEngine { generation: Generation(1), .. })));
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
            let input = self.events.recv_timeout(remaining).unwrap_or_else(|_| {
                panic!(
                    "condition not reached before deadline: phase={:?}, connection_task={:?}, login_ack={}",
                    self.state.phase(),
                    self.state.connection_task(),
                    self.state.current_login_attempt().is_some(),
                )
            });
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
