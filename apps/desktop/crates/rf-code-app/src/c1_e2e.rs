//! G4-C1-R1 E2E (r3 §5.3): a C1 engine child, the app's own `EngineClient` and the real
//! `AppState` reducer, wired the way `AppView` runs them, against a synthetic Codex CLI fake.
//! Until FORGE2's CLI-fake engine lands this runs the app-side fake (`examples/fake_engine.rs`):
//! one in-memory "CLI signed in" flag, no CLI, browser, network, HOME, Keychain or account.
//! The Codex sign-in has no page: RF Code opens nothing (the retired URL path is gone).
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
    ConnectionTask, ExecutionPolicy, Input, Provider,
};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits, EventReceiver};

use crate::connection_view::{CODEX_CANCELLED, ConnectionInfo, INCOMPATIBLE};

const CANARY: &str = "rfct_";
const WAIT: Duration = Duration::from_secs(15);
/// The fake's retired-notification trigger (`DEPRECATED_MODEL` in examples/fake_engine.rs).
const DEPRECATED_MODEL: &str = "fake-deprecated-notice";

/// Which C1 engine the script built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine {
    /// `examples/fake_engine.rs`: a Cancel comes after the CLI already saved its sign-in, and the
    /// `DEPRECATED_MODEL` connect sends a retired `_rf/chatgpt/*` notification.
    AppFake,
    /// `rf-engine-c1-test`: a Cancel stops the CLI before it saves anything (r3 §3.1 R2-H1), and
    /// the v2 engine has no retired notification at all.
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

/// The app loop without a window: reducer and engine worker.
struct Harness {
    helper: PathBuf,
    state: AppState,
    client: Option<EngineClient>,
    events: Option<EventReceiver>,
    /// Debug text of every engine event the app saw.
    seen: String,
}

impl Harness {
    fn new() -> Self {
        Self {
            helper: var("RF_C1_E2E_HELPER"),
            state: AppState::new(),
            client: None,
            events: None,
            seen: String::new(),
        }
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
        assert!(codex.can_login && !codex.can_chat, "C1 Codex never chats");
        // The app-side fake says `disabled`; rf-engine-c1-test says `fixture` (FORGE2 wire
        // appendix). Neither is a chat policy (never text_only/user_codex).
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
        let stdin = stdin_log();
        for retired in ["_rf/chatgpt/", "localId", "listAccounts", "logout"] {
            assert!(!stdin.contains(retired), "the app sent a retired request ({retired})");
        }
        for dir in [var("RF_C1_E2E_HOME"), var("RF_C1_E2E_PROJECT")] {
            let written = files(&dir);
            assert!(written.is_empty(), "the engine wrote {} file(s) under HOME or the project", written.len());
        }
    }
}

#[test]
#[ignore = "needs the built C1 engine; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1r1_codex_check_sign_in_and_check_again_never_make_send_ready() {
    let mut app = Harness::new();
    app.ready();
    assert_eq!(app.check_codex(), CodexAuth::SignedOut);
    assert_eq!(app.info().status_text(Provider::Codex), "Not signed in to the Codex CLI");
    app.input(Input::SignIn(Provider::Codex));
    assert_eq!(app.state.signing_in(), Some(Provider::Codex), "the sign-in started");
    app.until("the sign-in to end", |s| s.signing_in().is_none());
    assert_eq!(app.outcome(), Some(ConnectionOutcome::SignedIn(Provider::Codex)));
    app.until("the refresh after the sign-in", |s| s.connection_task() == ConnectionTask::Idle);
    assert_eq!(app.state.codex_auth(), CodexAuth::SignedIn);
    assert_eq!(app.check_codex(), CodexAuth::SignedIn);
    assert_eq!(app.outcome(), Some(ConnectionOutcome::CodexChecked));
    let info = app.info();
    assert_eq!(info.status_text(Provider::Codex), "Signed in to the Codex CLI");
    assert!(!info.can_disconnect(Provider::Codex), "a CLI sign-in is not an RF connection");
    assert!(!app.state.can_send(), "a Codex sign-in or check never makes Send ready");
    // Disconnect releases RF's own connection only: the CLI keeps its sign-in.
    app.input(Input::Disconnect(Provider::ClaudeCode));
    assert_eq!(app.state.codex_auth(), CodexAuth::Unchecked, "Disconnect drops the cache, nothing more");
    app.until("the disconnect", |s| s.connection_task() == ConnectionTask::Idle);
    assert_eq!(app.check_codex(), CodexAuth::SignedIn);
    let stdin = stdin_log();
    assert!(stdin.contains(r#""method":"_rf/codex/status","params":{}"#), "exact empty status params");
    assert!(stdin.contains(r#""kind":"codex_app_server""#));
    assert!(!app.state.can_send());
    app.finish();
}

#[test]
#[ignore = "needs the built C1 engine; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1r1_codex_cancel_ignores_the_late_end_and_never_claims_to_undo_the_cli() {
    let mut app = Harness::new();
    app.ready();
    app.input(Input::SignIn(Provider::Codex));
    app.until("the sign-in ack", |s| s.current_login_attempt().is_some());
    app.input(Input::CancelSignIn);
    app.until("the cancel to end RF's attempt", |s| s.signing_in().is_none());
    assert_eq!(app.outcome(), Some(ConnectionOutcome::SignInCancelled(Provider::Codex)));
    // Whatever end the engine still sends for the old attempt (app fake: a late ok:true from a
    // CLI that already saved; engine: the cancelled end) changes nothing.
    app.settle(Duration::from_millis(500));
    assert_eq!(app.outcome(), Some(ConnectionOutcome::SignInCancelled(Provider::Codex)), "late end ignored");
    assert_eq!(app.state.codex_auth(), CodexAuth::Unchecked, "a cancelled attempt commits nothing");
    assert_eq!(app.info().outcome_line().as_deref(), Some(CODEX_CANCELLED));
    // Only a new Check observes what the CLI kept: the app fake's CLI had saved its sign-in; the
    // engine's runner was stopped before it saved anything.
    let kept = match engine() {
        Engine::AppFake => CodexAuth::SignedIn,
        Engine::Engine => CodexAuth::SignedOut,
    };
    assert_eq!(app.check_codex(), kept);
    let stdin = stdin_log();
    assert!(stdin.contains(r#""method":"_rf/codex/login/cancel""#), "Codex cancel in its own namespace");
    assert!(!stdin.contains("_rf/claude/login/cancel"), "no cross-namespace cancel");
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

/// r3 §5.3-9. App fake: a retired `_rf/chatgpt/*` notification turns connection features off.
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
            let info = app.info();
            for p in Provider::ALL {
                assert!(!info.can_sign_in(p) && !info.can_check(p), "{p:?}");
                assert_eq!(info.status_text(p), INCOMPATIBLE);
            }
            app.input(Input::SignIn(Provider::Codex));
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
            // Give the engine every C1 path a retired notification could follow: sign-in, cancel,
            // a check, then a quiet wait.
            app.input(Input::SignIn(Provider::Codex));
            app.until("the sign-in ack", |s| s.current_login_attempt().is_some());
            app.input(Input::CancelSignIn);
            app.until("the cancel", |s| s.signing_in().is_none());
            app.settle(Duration::from_millis(500));
            assert_eq!(app.check_codex(), CodexAuth::SignedOut);
            app.settle(Duration::from_millis(300));
            assert!(matches!(app.state.capabilities(), Capabilities::Known(_)), "connection features stay on");
            assert!(!app.seen.contains("ConnectionIncompatible"), "no incompatible event from a v2 engine");
            let stdout = fs::read_to_string(var("RF_C1_E2E_STDOUT")).expect("engine stdout log");
            assert!(!stdout.contains("_rf/chatgpt/"), "the v2 engine sends no retired notification");
            let info = app.info();
            assert!(info.can_sign_in(Provider::Codex) && info.can_check(Provider::Codex));
        }
    }
    assert!(!app.state.can_send(), "Send is blocked");
    app.finish();
}
