//! G4C1-H1 regression (GUARD3 G4-C1 review §6-1): the real `rf-engine-c1-test` child, the app's
//! own `EngineClient`, the real `AppState` reducer and `open_url::open_reduced_sign_in_page_with`,
//! wired the way `AppView` runs them (each `OpenSignInPage` right after its reduce; a `Reject`
//! becomes `RejectSignInLink` for that attempt). Synthetic only: the fixture engine keeps
//! accounts in memory, opens no browser and touches no network, Keychain or real account.
//!
//! Run with `crates/rf-code-app/tests/c1_e2e.sh`, which builds the engine, points HOME and the
//! project folder at an empty work area outside the temp folder and copies the engine's stdout
//! to a log for the canary check. Without it these tests are ignored, like `real_engine.sh`.

use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rf_code_state::{AppState, Command, ConnectionOutcome, ExecutionPolicy, Input, Provider};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits, EventReceiver};

use crate::open_url::{OpenUrlDecision, open_reduced_sign_in_page_with};

const CANARY: &str = "rfct_";
const WAIT: Duration = Duration::from_secs(15);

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

/// The app loop without a window: reducer, engine worker and the sign-in page effect.
struct Harness {
    helper: PathBuf,
    state: AppState,
    client: Option<EngineClient>,
    events: Option<EventReceiver>,
    /// Every decision of `open_reduced_sign_in_page_with`, in order.
    decisions: Vec<OpenUrlDecision>,
    /// Times the injected system opener ran (must stay 0 for fixture policy).
    browser_calls: usize,
    /// Debug text of every engine event and the raw text of every sign-in URL the app saw.
    seen: String,
}

impl Harness {
    fn new() -> Self {
        Self {
            helper: var("RF_C1_E2E_HELPER"),
            state: AppState::new(),
            client: None,
            events: None,
            decisions: Vec::new(),
            browser_calls: 0,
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
                    .expect("spawn rf-engine-c1-test");
                self.events = client.take_events();
                self.client = Some(client);
            }
            // Same as AppView::app_command: the effect runs at once, after its reduce.
            Command::OpenSignInPage { attempt, url } => {
                self.seen.push_str(url.expose());
                let mut calls = 0;
                let decision = open_reduced_sign_in_page_with(&self.state, &attempt, &url, |_| calls += 1);
                self.browser_calls += calls;
                self.decisions.push(decision);
                if decision == OpenUrlDecision::Reject {
                    queue.push_back(Input::RejectSignInLink { attempt });
                }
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

    /// Feed engine events into the reducer until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(&self.state) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.as_ref().expect("engine running").recv_timeout(left);
            let event = event.unwrap_or_else(|_| panic!("timed out waiting for {what}; outcome {:?}", self.outcome()));
            self.seen.push_str(&format!("{event:?}\n"));
            self.input(event);
        }
    }

    fn outcome(&self) -> Option<ConnectionOutcome> {
        self.state.connection_outcome().cloned()
    }

    /// Open the project folder and wait for the bound engine and its connection snapshot.
    fn ready(&mut self) {
        let folder = crate::folders::validate(&var("RF_C1_E2E_PROJECT"), &var("RF_C1_E2E_HOME"))
            .expect("the work-area project folder passes the folder policy");
        self.input(Input::OpenFolder { folder, now_ms: 0 });
        self.until("a bound engine with capabilities", |s| {
            s.can_change_connection() && s.capabilities().of(Provider::ClaudeCode.wire()).is_some()
        });
        for provider in [Provider::ChatGpt, Provider::ClaudeCode] {
            let cap = self.state.capabilities().of(provider.wire()).expect("fixture capability");
            assert!(cap.can_login && !cap.can_chat && cap.policy == ExecutionPolicy::Fixture, "{provider:?}");
        }
        assert!(!self.state.can_send());
    }

    /// Sign in and wait for the attempt to end (signed in, cancelled or failed).
    fn sign_in(&mut self, provider: Provider, local_id: Option<String>) -> Option<ConnectionOutcome> {
        let pages = self.decisions.len();
        self.input(Input::SignIn { provider, local_id });
        assert_eq!(self.state.signing_in(), Some(provider), "the sign-in started");
        self.until("the sign-in to end", |s| s.signing_in().is_none());
        if provider == Provider::ChatGpt {
            assert_eq!(self.decisions.len(), pages + 1, "one sign-in page per ChatGPT attempt");
        } else {
            assert_eq!(self.decisions.len(), pages, "Claude Code sends no sign-in page");
        }
        self.outcome()
    }

    /// Wait for the accounts list that a ChatGPT sign-in refreshes.
    fn accounts(&mut self, count: usize) -> Vec<rf_code_state::Account> {
        self.until("the accounts list", |s| s.accounts().is_some_and(|a| a.len() == count));
        self.state.accounts().expect("listed").to_vec()
    }

    /// BUG-G4C1-5: once the check the sign-in started has answered, Settings' result line no
    /// longer says it is checking.
    fn settled_line(&mut self) -> String {
        self.until("the sign-in's check to answer", |s| s.connection_task() == rf_code_state::ConnectionTask::Idle);
        crate::connection_view::ConnectionInfo::of(&self.state).outcome_line().expect("a result line")
    }

    /// Shut the engine down, then check every output and the disk.
    fn finish(mut self) {
        if let Some(mut client) = self.client.take() {
            let report = client.shutdown(Duration::from_secs(2));
            assert_eq!(report.exit_code, Some(0), "{report:?}");
        }
        assert_eq!(self.browser_calls, 0, "the fixture never reaches the system browser");
        assert!(!self.seen.contains(CANARY), "a synthetic secret reached the app's events");
        let stdout = fs::read_to_string(var("RF_C1_E2E_STDOUT")).expect("engine stdout log");
        assert!(stdout.contains("\"jsonrpc\""), "the stdout copy holds the engine's wire");
        assert!(!stdout.contains(CANARY), "a synthetic secret reached the engine's stdout");
        for dir in [var("RF_C1_E2E_HOME"), var("RF_C1_E2E_PROJECT")] {
            let written = files(&dir);
            assert!(written.is_empty(), "the engine wrote {} file(s) under HOME or the project", written.len());
        }
    }
}

#[test]
#[ignore = "needs the built rf-engine-c1-test; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1_chatgpt_new_sign_in_ignores_the_page_and_lists_one_account() {
    let mut app = Harness::new();
    app.ready();
    let outcome = app.sign_in(Provider::ChatGpt, None);
    assert_eq!(app.decisions, vec![OpenUrlDecision::Ignore], "fixture page: Ignore, never Reject or Open");
    assert_eq!(outcome, Some(ConnectionOutcome::SignedIn(Provider::ChatGpt)));
    let accounts = app.accounts(1);
    assert!(accounts[0].active && accounts[0].plan_enabled);
    assert_eq!(app.settled_line(), "Signed in to ChatGPT.");
    assert!(!app.state.can_send(), "a sign-in alone never makes Send ready");
    app.finish();
}

#[test]
#[ignore = "needs the built rf-engine-c1-test; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1_chatgpt_reauthorization_ignores_the_returning_page() {
    let mut app = Harness::new();
    app.ready();
    assert_eq!(app.sign_in(Provider::ChatGpt, None), Some(ConnectionOutcome::SignedIn(Provider::ChatGpt)));
    let local_id = app.accounts(1)[0].local_id.clone();
    // Returning account: the engine's page uses an issued `oaiapp_*` client id.
    let outcome = app.sign_in(Provider::ChatGpt, Some(local_id.clone()));
    assert_eq!(app.decisions, vec![OpenUrlDecision::Ignore; 2], "both pages: Ignore, never Reject or Open");
    assert_eq!(outcome, Some(ConnectionOutcome::SignedIn(Provider::ChatGpt)));
    let accounts = app.accounts(1);
    assert_eq!(accounts[0].local_id, local_id, "re-authorizing keeps the one account");
    assert!(!app.state.can_send());
    app.finish();
}

#[test]
#[ignore = "needs the built rf-engine-c1-test; run crates/rf-code-app/tests/c1_e2e.sh"]
fn c1_claude_code_sign_in_has_no_page() {
    let mut app = Harness::new();
    app.ready();
    let outcome = app.sign_in(Provider::ClaudeCode, None);
    assert!(app.decisions.is_empty());
    assert_eq!(outcome, Some(ConnectionOutcome::SignedIn(Provider::ClaudeCode)));
    assert_eq!(app.settled_line(), "Signed in to Claude Code.");
    assert!(!app.state.can_send());
    app.finish();
}
