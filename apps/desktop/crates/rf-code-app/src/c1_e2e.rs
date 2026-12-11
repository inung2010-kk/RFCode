//! G4-C1-R1 E2E (r3 §5.3): a C1 engine child, the app's own `EngineClient` and the real
//! `AppState` reducer, wired the way `AppView` runs them, against a synthetic Codex CLI fake.
//! Until FORGE2's CLI-fake engine lands this runs the app-side fake (`examples/fake_engine.rs`):
//! one in-memory "CLI signed in" flag, no CLI, browser, network, HOME, Keychain or account.
//! Codex has no sign-in in RF Code (C1 r8): the user runs `codex login` in Terminal and RF Code
//! only checks it (`_rf/codex/status`), so no Codex login request ever reaches the engine.
//!
//! `RF_C1_E2E_ENGINE` (set by the script) names the engine: `fake` is the app-side CLI fake,
//! `real` is engine-rust `rf-engine-c1-test` (FORGE2's CLI runner fake). Where the two fakes model
//! the CLI differently, the test states both expectations; everything else is asserted for both.
//!
//! Run with `crates/rf-code-app/tests/c1_e2e.sh`, which builds the engine, points HOME and the
//! project folder at an empty work area outside the temp folder and copies the engine's stdin
//! and stdout to logs. Without it these tests are ignored, like `real_engine.sh`.

use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rf_code_state::{
    AppState, Capabilities, CodexAuth, Command, ConnectTarget, ConnectionAction, ConnectionFailure, ConnectionOutcome,
    ConnectionTask, EnginePhase, ExecutionPolicy, Failure, Input, OpId, Provider,
};
use rf_engine_client::{ClientError, EngineClient, EngineConfig, EngineLimits, EventReceiver};

use crate::connection_view::{CODEX_LOGIN_IN_TERMINAL, ConnectionInfo, INCOMPATIBLE};

const CANARY: &str = "rfct_";
const WAIT: Duration = Duration::from_secs(15);
/// The fake's retired-notification trigger (`DEPRECATED_MODEL` in examples/fake_engine.rs).
const DEPRECATED_MODEL: &str = "fake-deprecated-notice";

/// Which C1 engine the script built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine {
    /// `examples/fake_engine.rs`: the `DEPRECATED_MODEL` connect sends a retired `_rf/chatgpt/*`
    /// notification.
    AppFake,
    /// `rf-engine-c1-test`: the v2 engine has no retired notification at all.
    Engine,
}

fn engine() -> Engine {
    match env::var("RF_C1_E2E_ENGINE").as_deref() {
        Ok("fake") => Engine::AppFake,
        Ok("real") => Engine::Engine,
        other => panic!("RF_C1_E2E_ENGINE is fake or real (set by tests/c1_e2e.sh), not {other:?}"),
    }
}

fn var(name: &str) -> PathBuf {
    env::var_os(name).map(PathBuf::from).unwrap_or_else(|| panic!("{name} is set by tests/c1_e2e.sh"))
}

/// Every regular file under `dir` (none may appear in HOME or the project folder).
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("readable work dir").flatten() {
            let path = entry.path();
            if path.is_dir() { stack.push(path) } else { found.push(path) }
        }
    }
    found
}

fn stdin_log() -> String {
    fs::read_to_string(var("RF_C1_E2E_STDIN")).expect("engine stdin log")
}

/// The `"method":"…"` names in a stretch of the wire, in order.
fn methods(wire: &str) -> Vec<&str> {
    wire.split(r#""method":""#).skip(1).filter_map(|rest| rest.split('"').next()).collect()
}

/// The app loop without a window: reducer and engine worker.
struct Harness {
    helper: PathBuf,
    state: AppState,
    client: Option<EngineClient>,
    events: Option<EventReceiver>,
    /// Debug text of every engine event the app saw.
    seen: String,
    /// Where this test's part of the shared stdin log starts (the tests run one at a time).
    stdin_from: usize,
    /// Exit code of a child the reducer asked to shut down (G4C1R1-M8).
    stopped: Option<Option<i32>>,
}

impl Harness {
    fn new() -> Self {
        Self {
            helper: var("RF_C1_E2E_HELPER"),
            state: AppState::new(),
            client: None,
            events: None,
            seen: String::new(),
            stdin_from: stdin_log().len(),
            stopped: None,
        }
    }

    /// The wire this test's app wrote to the engine.
    fn stdin(&self) -> String {
        stdin_log()[self.stdin_from..].to_string()
    }

    fn input(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(input) = queue.pop_front() {
            for command in self.state.reduce(input) {
                self.command(command, &mut queue);
            }
        }
    }

    fn command(&mut self, command: Command, queue: &mut VecDeque<Input>) {
        match command {
            Command::SpawnEngine { generation, cwd, .. } => {
                drop(self.client.take());
                let limits = EngineLimits {
                    initialize_timeout: Duration::from_secs(10),
                    request_timeout: Duration::from_secs(10),
                    ..EngineLimits::default()
                };
                let mut client = EngineClient::spawn(EngineConfig::for_test(&self.helper, cwd, generation, limits))
                    .expect("spawn the C1 engine");
                self.events = client.take_events();
                self.client = Some(client);
            }
            // As the bridge does: stop the child, wait for it, then tell the reducer.
            Command::ShutdownEngine { generation } => {
                if let Some(mut client) = self.client.take() {
                    self.stopped = Some(client.shutdown(Duration::from_secs(2)).exit_code);
                }
                queue.push_back(Input::EngineShutDown { generation });
            }
            Command::FlushSaves => queue.push_back(Input::SavesFlushed { ok: true }),
            Command::SaveConversation(id) => queue.push_back(Input::ConversationSaved { id, ok: true }),
            Command::LoadConversation(_) | Command::DeleteStored(_) | Command::DeleteAllStored => {}
            command => {
                if let Some(client) = self.client.as_mut() {
                    let _ = client.send(command);
                }
            }
        }
    }

    /// Feed one engine event into the reducer; false when none came within `wait`.
    fn event(&mut self, wait: Duration) -> bool {
        let Ok(event) = self.events.as_ref().expect("engine running").recv_timeout(wait) else { return false };
        self.seen.push_str(&format!("{event:?}\n"));
        self.input(event);
        true
    }

    /// Feed engine events into the reducer until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(&self.state) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(self.event(left), "timed out waiting for {what}; outcome {:?}", self.outcome());
        }
    }

    /// Feed every event that arrives within `quiet` of the last one (late ends included).
    fn settle(&mut self, quiet: Duration) {
        while self.event(quiet) {}
    }

    fn outcome(&self) -> Option<ConnectionOutcome> {
        self.state.connection_outcome().cloned()
    }

    fn info(&self) -> ConnectionInfo {
        ConnectionInfo::of(&self.state)
    }

    /// Open the project folder and wait for the bound engine and its v2 capabilities.
    fn ready(&mut self) {
        let folder = crate::folders::validate(&var("RF_C1_E2E_PROJECT"), &var("RF_C1_E2E_HOME"))
            .expect("the work-area project folder passes the folder policy");
        self.input(Input::OpenFolder { folder, now_ms: 0 });
        self.until("a bound engine with capabilities", |s| {
            s.can_change_connection()
                && s.capabilities().of(Provider::Codex.wire()).is_some()
                && s.connection_task() == ConnectionTask::Idle
        });
        let codex = self.state.capabilities().of(Provider::Codex.wire()).expect("Codex CLI capability");
        // C1 r8: whatever `canLogin` the engine reports, RF Code offers no Codex sign-in.
        assert!(!codex.can_chat, "C1 Codex never chats");
        assert!(!self.info().can_sign_in(Provider::Codex), "no Codex sign-in in RF Code");
        // The app-side fake says `disabled`; rf-engine-c1-test says `fixture` (FORGE2 wire
        // appendix). Neither is a chat policy (never text_only/codex_passthrough).
        let policy = match engine() {
            Engine::AppFake => ExecutionPolicy::Disabled,
            Engine::Engine => ExecutionPolicy::Fixture,
        };
        assert_eq!(codex.policy, policy, "C1 Codex policy");
        assert_eq!(self.state.codex_auth(), CodexAuth::Unchecked, "a new engine starts unchecked");
        assert!(!self.state.can_send());
    }

    /// "Check connection" for Codex, waited to its answer.
    fn check_codex(&mut self) -> CodexAuth {
        self.input(Input::CheckCodex);
        assert_eq!(self.state.connection_task(), ConnectionTask::Checking, "the check started");
        self.until("the Codex check to answer", |s| s.connection_task() == ConnectionTask::Idle);
        self.state.codex_auth()
    }

    /// Shut the engine down, then check every output and the disk.
    fn finish(mut self) {
        if let Some(mut client) = self.client.take() {
            let report = client.shutdown(Duration::from_secs(2));
            assert_eq!(report.exit_code, Some(0), "{report:?}");
        }
        assert!(!self.seen.contains(CANARY), "a synthetic secret reached the app's events");
        let stdout = fs::read_to_string(var("RF_C1_E2E_STDOUT")).expect("engine stdout log");
        assert!(stdout.contains("\"jsonrpc\""), "the stdout copy holds the engine's wire");
        assert!(!stdout.contains(CANARY), "a synthetic secret reached the engine's stdout");
        let stdin = self.stdin();
        for retired in ["_rf/chatgpt/", "_rf/codex/login", "localId", "listAccounts", "logout"] {
            assert!(!stdin.contains(retired), "the app sent a retired request ({retired})");
        }
        for dir in [var("RF_C1_E2E_HOME"), var("RF_C1_E2E_PROJECT")] {
            let written = files(&dir);
            assert!(written.is_empty(), "the engine wrote {} file(s) under HOME or the project", written.len());
        }
    }
}

/// C1 r8: Check connection is the only Codex action. A signed-out CLI says to run `codex login` in
/// Terminal; a Codex sign-in does nothing; the wire holds no login, only `_rf/codex/status {}`.
#[test]
#[ignore = "needs the built C1 engine; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1r8_codex_check_only_never_sends_a_login() {
    let mut app = Harness::new();
    app.ready();
    assert_eq!(app.check_codex(), CodexAuth::SignedOut);
    assert_eq!(app.outcome(), Some(ConnectionOutcome::CodexChecked));
    let info = app.info();
    assert_eq!(info.status_text(Provider::Codex), "Not signed in to the Codex CLI");
    assert!(info.notes(Provider::Codex).contains(&CODEX_LOGIN_IN_TERMINAL), "the Terminal step is shown");
    assert!(!info.can_sign_in(Provider::Codex) && info.can_check(Provider::Codex));
    // Even if a Codex sign-in reached the reducer, nothing starts and nothing is sent.
    app.input(Input::SignIn(Provider::Codex));
    assert_eq!(app.state.signing_in(), None, "no Codex sign-in starts");
    assert_eq!(app.state.connection_task(), ConnectionTask::Idle);
    app.input(Input::CancelSignIn);
    app.settle(Duration::from_millis(300));
    assert_eq!(app.outcome(), Some(ConnectionOutcome::CodexChecked), "nothing to cancel");
    // Check again; Disconnect drops RF's cache only, the CLI is never signed out.
    assert_eq!(app.check_codex(), CodexAuth::SignedOut);
    app.input(Input::Disconnect(Provider::ClaudeCode));
    assert_eq!(app.state.codex_auth(), CodexAuth::Unchecked, "Disconnect drops the cache, nothing more");
    app.until("the disconnect", |s| s.connection_task() == ConnectionTask::Idle);
    assert_eq!(app.check_codex(), CodexAuth::SignedOut);
    assert!(!app.info().can_disconnect(Provider::Codex), "a CLI check is not an RF connection");
    let stdin = app.stdin();
    let sent = methods(&stdin);
    let logins = sent.iter().filter(|m| m.contains("login")).count();
    assert_eq!(logins, 0, "login requests: {sent:?}");
    let codex: Vec<_> = sent.iter().filter(|m| m.contains("codex")).collect();
    assert_eq!(codex, [&"_rf/codex/status"; 3], "Codex: status only, once per Check");
    assert_eq!(stdin.matches(r#""method":"_rf/codex/status","params":{}"#).count(), 3, "exact empty params");
    assert!(!app.state.can_send(), "a Codex check never makes Send ready");
    app.finish();
}

/// C1 r8: the removed Codex login methods are refused by the app's own client before they reach
/// the wire, and the engine keeps answering the Check afterwards.
#[test]
#[ignore = "needs the built C1 engine; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1r8_client_refuses_codex_login_and_cancel_before_the_wire() {
    let mut app = Harness::new();
    app.ready();
    let generation = app.state.generation();
    let client = app.client.as_mut().expect("engine running");
    let login = client.send(Command::Login { generation, op: OpId(9001), provider: Provider::Codex });
    assert!(matches!(login, Err(ClientError::NoCodexSignIn)), "{login:?}");
    let attempt = rf_code_state::AttemptId::parse("a_0123456789abcdef0123456789abcdef").expect("attempt id");
    let cancel = client.send(Command::CancelLogin { generation, op: OpId(9002), provider: Provider::Codex, attempt });
    assert!(matches!(cancel, Err(ClientError::NoCodexSignIn)), "{cancel:?}");
    app.settle(Duration::from_millis(300));
    assert_eq!(app.check_codex(), CodexAuth::SignedOut, "the engine still answers Check");
    let stdin = app.stdin();
    let sent = methods(&stdin);
    assert!(sent.iter().all(|m| !m.contains("login")), "login requests: {sent:?}");
    assert_eq!(sent.iter().filter(|m| m.contains("codex")).collect::<Vec<_>>(), [&"_rf/codex/status"]);
    assert!(!app.state.can_send());
    app.finish();
}

#[test]
#[ignore = "needs the built C1 engine; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1_claude_code_sign_in_has_no_page() {
    let mut app = Harness::new();
    app.ready();
    app.input(Input::SignIn(Provider::ClaudeCode));
    app.until("the sign-in to end", |s| s.signing_in().is_none());
    assert_eq!(app.outcome(), Some(ConnectionOutcome::SignedIn(Provider::ClaudeCode)));
    app.until("the sign-in's check to answer", |s| s.connection_task() == ConnectionTask::Idle);
    assert_eq!(app.info().outcome_line().as_deref(), Some("Signed in to Claude Code."));
    assert!(!app.state.can_send());
    app.finish();
}

/// r3 §5.3-9 and G4C1R1-M8. App fake: a retired `_rf/chatgpt/*` notification turns connection
/// features off and stops the engine child (confirmed gone), keeping the incompatible notice.
/// Engine: the v2 engine never sends one, so the same steps end in its own fixed failure and the
/// connection features stay on (the notification handling itself is covered by the app fake and
/// the client's wire tests).
#[test]
#[ignore = "needs the built C1 engine; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1r1_retired_chatgpt_notification_turns_connection_features_off() {
    let mut app = Harness::new();
    app.ready();
    app.input(Input::Connect(ConnectTarget::ClaudeCode { model: Some(DEPRECATED_MODEL.into()) }));
    match engine() {
        Engine::AppFake => {
            app.until("the incompatible engine", |s| s.capabilities() == &Capabilities::Incompatible);
            app.settle(Duration::from_millis(200));
            // M8: the run is stopped and its child confirmed gone; the notice stays.
            assert_eq!(app.state.phase(), &EnginePhase::Failed(Failure::Incompatible));
            assert_eq!(app.stopped, Some(Some(0)), "the child was shut down and exited");
            assert!(!app.state.engine_running(), "the shutdown was confirmed");
            let info = app.info();
            for p in Provider::ALL {
                assert!(!info.can_sign_in(p) && !info.can_check(p), "{p:?}");
                assert_eq!(info.status_text(p), INCOMPATIBLE);
            }
            app.input(Input::SignIn(Provider::ClaudeCode));
            app.input(Input::CheckCodex);
            assert_eq!(app.state.connection_task(), ConnectionTask::Idle, "nothing starts on this engine");
        }
        Engine::Engine => {
            app.until("the connect to end", |s| s.connection_task() == ConnectionTask::Idle);
            assert_eq!(
                app.outcome(),
                Some(ConnectionOutcome::Failed {
                    action: ConnectionAction::Connect(Provider::ClaudeCode),
                    failure: ConnectionFailure::Code("unsupported".into()),
                }),
                "the engine's own fixed failure, not an incompatible engine"
            );
            // Give the engine every C1 Codex path a retired notification could follow: a check,
            // then a quiet wait (C1 r8: Codex has no sign-in to start).
            app.settle(Duration::from_millis(500));
            assert_eq!(app.check_codex(), CodexAuth::SignedOut);
            app.settle(Duration::from_millis(300));
            assert!(matches!(app.state.capabilities(), Capabilities::Known(_)), "connection features stay on");
            assert!(!app.seen.contains("ConnectionIncompatible"), "no incompatible event from a v2 engine");
            let stdout = fs::read_to_string(var("RF_C1_E2E_STDOUT")).expect("engine stdout log");
            assert!(!stdout.contains("_rf/chatgpt/"), "the v2 engine sends no retired notification");
            let info = app.info();
            assert!(!info.can_sign_in(Provider::Codex) && info.can_check(Provider::Codex));
            assert_eq!(app.state.phase(), &EnginePhase::Ready, "a v2 engine keeps running");
        }
    }
    assert!(!app.state.can_send(), "Send is blocked");
    app.finish();
}
