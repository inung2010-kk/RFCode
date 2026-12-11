//! G4-C1 Settings › Connection: what the window shows, read from the state, and its English text.
//!
//! GPUI-free so the words and the enable rules are unit tested. The engine is the only source of
//! truth: a provider is "Connected" only while the engine's active status is ready for it; a
//! finished sign-in is not a connection. Nothing here is a secret: the app never receives one.

use rf_code_state::{
    Account, AppState, Capabilities, ConnectionAction, ConnectionFailure, ConnectionOutcome, ConnectionState,
    ConnectionStatus, ConnectionTask, ExecutionPolicy, KindCapability, KindInfo, Provider, is_known_code,
};

/// Everything Settings › Connection draws. Compared between changes so the Settings window is
/// redrawn only when this changed.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionInfo {
    /// A folder is chosen (connection work needs its engine).
    pub folder: bool,
    /// Buttons may act: the engine runs in the bound folder, nothing else switches.
    pub can_change: bool,
    pub task: ConnectionTask,
    pub active: Option<ConnectionStatus>,
    pub capabilities: Capabilities,
    pub kinds: Vec<KindInfo>,
    pub accounts: Option<Vec<Account>>,
    pub outcome: Option<ConnectionOutcome>,
}

impl ConnectionInfo {
    pub fn of(state: &AppState) -> Self {
        Self {
            folder: state.folder().is_some(),
            can_change: state.can_change_connection(),
            task: state.connection_task(),
            active: state.connection().cloned(),
            capabilities: state.capabilities().clone(),
            kinds: state.connection_kinds().to_vec(),
            accounts: state.accounts().map(<[_]>::to_vec),
            outcome: state.connection_outcome().cloned(),
        }
    }

    pub fn capability(&self, provider: Provider) -> Option<&KindCapability> {
        self.capabilities.of(provider.wire())
    }

    /// The engine's active status is for this provider.
    pub fn is_active(&self, provider: Provider) -> bool {
        self.active.as_ref().is_some_and(|s| s.kind.as_deref() == Some(provider.wire()))
    }

    /// The engine lists the provider as not available in this build (`release_gate`).
    pub fn locked(&self, provider: Provider) -> bool {
        self.kinds.iter().any(|k| k.kind == provider.wire() && !k.available)
    }

    /// Start a sign-in, check or switch: nothing else runs, the engine has the provider and it is
    /// not locked (BUG-G4C1-4: a locked provider's Check connection only fails).
    pub fn can_start(&self, provider: Provider) -> bool {
        self.can_change
            && self.task == ConnectionTask::Idle
            && self.capability(provider).is_some()
            && !self.locked(provider)
    }

    /// Why the provider's buttons are off, for `AXHelp` (only the reason the window can name).
    pub fn start_help(&self, provider: Provider) -> Option<&'static str> {
        self.locked(provider).then_some(LOCKED)
    }

    /// The last result's line. A sign-in says it is still checking only while the check it
    /// started runs (BUG-G4C1-5); the provider's status line then shows the engine's answer.
    pub fn outcome_line(&self) -> Option<String> {
        let outcome = self.outcome.as_ref()?;
        Some(match outcome {
            ConnectionOutcome::SignedIn(provider) if self.task != ConnectionTask::Checking => {
                format!("Signed in to {}.", provider_name(*provider))
            }
            other => outcome_text(other),
        })
    }

    pub fn can_sign_in(&self, provider: Provider) -> bool {
        self.can_start(provider) && self.capability(provider).is_some_and(|c| c.can_login)
    }

    /// Cancel shows only for the provider whose sign-in runs.
    pub fn signing_in(&self, provider: Provider) -> bool {
        self.task == ConnectionTask::SigningIn(provider)
    }

    pub fn can_disconnect(&self, provider: Provider) -> bool {
        self.can_change
            && self.task == ConnectionTask::Idle
            && self.is_active(provider)
            && self.active.as_ref().is_some_and(|s| s.state != ConnectionState::None)
    }

    /// The account rows may act (rename does not wait for the connection task).
    pub fn can_manage_accounts(&self) -> bool {
        self.can_change && self.task == ConnectionTask::Idle
    }

    /// One line under the provider's name.
    pub fn status_text(&self, provider: Provider) -> String {
        if !self.folder {
            return "Open a folder to connect a provider".into();
        }
        if self.signing_in(provider) {
            return match provider {
                Provider::ClaudeCode => "Signing in with Claude Code\u{2026}".into(),
                Provider::ChatGpt => "Finish signing in in your browser\u{2026}".into(),
            };
        }
        match &self.capabilities {
            Capabilities::Unknown => return "Checking\u{2026}".into(),
            Capabilities::Unavailable => return "Not available with this engine".into(),
            Capabilities::Known(_) if self.capability(provider).is_none() => {
                return "Not available with this engine".into();
            }
            Capabilities::Known(_) => {}
        }
        let Some(status) = self.active.as_ref().filter(|_| self.is_active(provider)) else {
            return match self.kinds.iter().find(|k| k.kind == provider.wire()) {
                Some(kind) if !kind.available => LOCKED.into(),
                _ => "Not connected".into(),
            };
        };
        let test = self.capability(provider).is_some_and(|c| c.policy == ExecutionPolicy::Fixture);
        let chat = self.capability(provider).is_some_and(|c| c.can_chat && c.policy != ExecutionPolicy::Disabled);
        match status.state {
            ConnectionState::Ready if !chat => "Connected, but this build cannot send messages with it".into(),
            ConnectionState::Ready => {
                let mut text = String::from(if test { "Test connection" } else { "Connected" });
                if let Some(account) = &status.account {
                    text.push_str(&format!(" \u{b7} {account}"));
                }
                if let Some(model) = &status.model {
                    text.push_str(&format!(" \u{b7} {model}"));
                }
                text
            }
            ConnectionState::Error => format!("Not connected: {}", code_text(status.code.as_deref())),
            ConnectionState::None => "Not connected".into(),
        }
    }
}

/// How the two providers differ (contract §1: shown in Settings).
pub const CLAUDE_NOTE: &str = "Uses the Claude Code app installed on this Mac. Claude Code signs in with its own \
                               account and keeps its own sign-in; RF Code never sees it.";
pub const CHATGPT_NOTE: &str = "Signs in through your browser. The RF Code engine keeps the sign-in on this Mac; \
                                this window never sees it.";
pub const NO_FOLDER: &str = "Open a folder to connect a provider";
pub const LOCKED: &str = "Locked in this version";

/// A fixed engine code in words. Unknown codes are a general error, never ready.
pub fn code_text(code: Option<&str>) -> String {
    let Some(code) = code.filter(|c| is_known_code(c)) else { return "the connection failed".into() };
    let text = match code {
        "connection_locked" => "this provider is locked in this version",
        "connection_busy" => "another connection change is in progress",
        "unsupported" => "this engine does not support it",
        "invalid_params" => "the request was not valid",
        "no_connection" => "no provider is connected",
        "storage_failed" => "the sign-in could not be stored",
        "tools_not_isolated" | "tool_execution_unavailable" => "tools are not available in this version",
        "chatgpt_signin_required" | "chatgpt_auth_expired" => "sign in to ChatGPT again",
        "chatgpt_consent_declined" => "the sign-in was declined",
        "chatgpt_plan_disabled" | "chatgpt_not_eligible" => "this ChatGPT plan cannot be used here",
        "chatgpt_account_mismatch" => "a different account signed in",
        "chatgpt_usage_limit" => "the ChatGPT usage limit is reached",
        "chatgpt_login_cancelled" | "claude_code_login_cancelled" => "the sign-in was cancelled",
        "chatgpt_login_timeout" | "claude_code_login_timeout" => "the sign-in took too long",
        "claude_code_not_installed" => "Claude Code is not installed on this Mac",
        "claude_code_signin_required" | "claude_code_not_signed_in" => "sign in to Claude Code first",
        c if c.starts_with("claude_code_") => return format!("Claude Code reported a problem ({c})"),
        c => return format!("ChatGPT reported a problem ({c})"),
    };
    text.into()
}

fn action_text(action: ConnectionAction) -> &'static str {
    match action {
        ConnectionAction::Check => "Checking the connection failed",
        ConnectionAction::SignIn(Provider::ClaudeCode) => "Signing in to Claude Code failed",
        ConnectionAction::SignIn(Provider::ChatGpt) => "Signing in with ChatGPT failed",
        ConnectionAction::Connect(_) => "Connecting failed",
        ConnectionAction::UseAccount => "Switching the account failed",
        ConnectionAction::Rename => "Renaming failed",
        ConnectionAction::SignOut => "Signing out failed",
        ConnectionAction::Disconnect(_) => "Disconnecting failed",
        ConnectionAction::Accounts => "Listing the accounts failed",
    }
}

/// The last action's result, shown as the engine said it. `local_deleted == false` is never
/// "Signed out".
pub fn outcome_text(outcome: &ConnectionOutcome) -> String {
    match outcome {
        ConnectionOutcome::Failed { action, failure } => {
            let why = match failure {
                ConnectionFailure::Code(code) => code_text(Some(code)),
                ConnectionFailure::BadSignInLink => "the sign-in page was not the expected ChatGPT page".into(),
                ConnectionFailure::Timeout => "the engine did not answer in time".into(),
                ConnectionFailure::Closed => "the engine stopped".into(),
                ConnectionFailure::General => "the connection failed".into(),
            };
            format!("{}: {why}.", action_text(*action))
        }
        ConnectionOutcome::SignedIn(provider) => {
            format!("Signed in to {}. Checking the connection\u{2026}", provider_name(*provider))
        }
        ConnectionOutcome::SignInCancelled(_) => "Sign-in cancelled.".into(),
        ConnectionOutcome::SignedOut { remote_revoked, local_deleted } => match (remote_revoked, local_deleted) {
            (true, true) => "Signed out.".into(),
            (false, true) => "Signed out on this Mac. The account could not be signed out on the server.".into(),
            (_, false) => "Sign-out did not finish: the sign-in could not be removed from this Mac. \
                           This account cannot be used until it is."
                .into(),
        },
        ConnectionOutcome::Renamed => "Renamed.".into(),
    }
}

pub fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::ClaudeCode => "Claude Code",
        Provider::ChatGpt => "ChatGPT",
    }
}

/// Tests: answer the bootstrap connection requests in `out` with a ready Claude Code test
/// connection, so Send can run (G4-C: Send waits for the engine's connection).
#[cfg(test)]
pub(crate) fn connect_for_tests(
    state: &mut AppState,
    generation: rf_code_state::Generation,
    out: &[rf_code_state::Command],
) {
    use rf_code_state::{Command, EngineEvent, Input, ReplyBody};
    for command in out {
        let (op, body) = match command {
            Command::ListConnections { op, .. } => (
                *op,
                ReplyBody::Connections {
                    kinds: vec![],
                    active: ConnectionStatus {
                        seq: 0,
                        kind: Some("claude_code".into()),
                        state: ConnectionState::Ready,
                        code: None,
                        model: None,
                        key_hint: None,
                        account: None,
                    },
                },
            ),
            Command::ConnectionCapabilities { op, .. } => (
                *op,
                ReplyBody::Capabilities(vec![KindCapability {
                    kind: "claude_code".into(),
                    can_login: true,
                    can_chat: true,
                    policy: ExecutionPolicy::Fixture,
                }]),
            ),
            _ => continue,
        };
        state.reduce(Input::Engine { generation, event: EngineEvent::Reply { op, result: Ok(body) } });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> ConnectionInfo {
        ConnectionInfo {
            folder: true,
            can_change: true,
            task: ConnectionTask::Idle,
            active: Some(ConnectionStatus {
                seq: 0,
                kind: Some("claude_code".into()),
                state: ConnectionState::Ready,
                code: None,
                model: None,
                key_hint: None,
                account: None,
            }),
            capabilities: Capabilities::Known(vec![
                KindCapability {
                    kind: "claude_code".into(),
                    can_login: true,
                    can_chat: true,
                    policy: ExecutionPolicy::Fixture,
                },
                KindCapability {
                    kind: "codex_app_server".into(),
                    can_login: true,
                    can_chat: true,
                    policy: ExecutionPolicy::TextOnly,
                },
            ]),
            kinds: vec![],
            accounts: None,
            outcome: None,
        }
    }

    #[test]
    fn g4c_no_folder_says_so_and_nothing_acts() {
        let mut i = info();
        i.folder = false;
        i.can_change = false;
        for p in Provider::ALL {
            assert_eq!(i.status_text(p), NO_FOLDER);
            assert!(!i.can_start(p) && !i.can_sign_in(p) && !i.can_disconnect(p));
        }
    }

    #[test]
    fn g4c_fixture_policy_is_a_test_connection() {
        let i = info();
        assert_eq!(i.status_text(Provider::ClaudeCode), "Test connection");
        assert_eq!(i.status_text(Provider::ChatGpt), "Not connected");
        assert!(i.can_disconnect(Provider::ClaudeCode));
        assert!(!i.can_disconnect(Provider::ChatGpt));
    }

    #[test]
    fn g4c_a_task_disables_starting_another() {
        let mut i = info();
        i.task = ConnectionTask::SigningIn(Provider::ChatGpt);
        assert!(i.signing_in(Provider::ChatGpt) && !i.signing_in(Provider::ClaudeCode));
        for p in Provider::ALL {
            assert!(!i.can_start(p) && !i.can_disconnect(p));
        }
        assert_eq!(i.status_text(Provider::ChatGpt), "Finish signing in in your browser\u{2026}");
    }

    #[test]
    fn g4c_capabilities_decide_availability() {
        let mut i = info();
        i.capabilities = Capabilities::Unavailable;
        assert_eq!(i.status_text(Provider::ClaudeCode), "Not available with this engine");
        assert!(!i.can_start(Provider::ClaudeCode));
        i.capabilities = Capabilities::Unknown;
        assert_eq!(i.status_text(Provider::ClaudeCode), "Checking\u{2026}");
    }

    #[test]
    fn g4c_sign_out_words_follow_the_engine() {
        let text = |r, l| outcome_text(&ConnectionOutcome::SignedOut { remote_revoked: r, local_deleted: l });
        assert_eq!(text(true, true), "Signed out.");
        assert!(text(false, true).contains("could not be signed out on the server"));
        for remote in [true, false] {
            let t = text(remote, false);
            assert!(!t.starts_with("Signed out"), "{t}");
            assert!(t.contains("did not finish"), "{t}");
        }
    }

    #[test]
    fn g4c_unknown_codes_are_a_general_error() {
        assert_eq!(code_text(Some("made_up")), "the connection failed");
        assert_eq!(code_text(None), "the connection failed");
        assert_eq!(code_text(Some("claude_code_not_installed")), "Claude Code is not installed on this Mac");
        let failed = ConnectionOutcome::Failed {
            action: ConnectionAction::SignIn(Provider::ChatGpt),
            failure: ConnectionFailure::BadSignInLink,
        };
        assert_eq!(
            outcome_text(&failed),
            "Signing in with ChatGPT failed: the sign-in page was not the expected ChatGPT page."
        );
    }

    fn locked_claude() -> ConnectionInfo {
        let mut i = info();
        i.active = Some(ConnectionStatus {
            seq: 0,
            kind: None,
            state: ConnectionState::None,
            code: None,
            model: None,
            key_hint: None,
            account: None,
        });
        i.kinds = vec![KindInfo {
            kind: "claude_code".into(),
            label: "Claude Code".into(),
            available: false,
            locked: Some("release_gate".into()),
            signed_in: None,
        }];
        i
    }

    #[test]
    fn bug_g4c1_4_a_locked_provider_cannot_be_checked_and_says_why() {
        let i = locked_claude();
        assert_eq!(i.status_text(Provider::ClaudeCode), LOCKED);
        // Before: the capability alone enabled Check connection, which then only failed with
        // "this provider is locked in this version".
        assert!(!i.can_start(Provider::ClaudeCode), "Check connection is off");
        assert!(!i.can_sign_in(Provider::ClaudeCode));
        assert_eq!(i.start_help(Provider::ClaudeCode), Some(LOCKED));
        // The other, unlocked provider is not affected.
        assert!(i.can_start(Provider::ChatGpt));
        assert_eq!(i.start_help(Provider::ChatGpt), None);
    }

    #[test]
    fn bug_g4c1_5_signed_in_stops_saying_checking_when_the_check_ends() {
        let mut i = info();
        i.outcome = Some(ConnectionOutcome::SignedIn(Provider::ClaudeCode));
        i.task = ConnectionTask::Checking;
        assert_eq!(i.outcome_line().unwrap(), "Signed in to Claude Code. Checking the connection\u{2026}");
        i.task = ConnectionTask::Idle;
        assert_eq!(i.outcome_line().unwrap(), "Signed in to Claude Code.");
        i.outcome = Some(ConnectionOutcome::SignedIn(Provider::ChatGpt));
        assert_eq!(i.outcome_line().unwrap(), "Signed in to ChatGPT.");
        i.outcome = Some(ConnectionOutcome::SignInCancelled(Provider::ChatGpt));
        assert_eq!(i.outcome_line().unwrap(), "Sign-in cancelled.");
        i.outcome = None;
        assert_eq!(i.outcome_line(), None);
    }

    #[test]
    fn g4c_error_status_is_not_connected() {
        let mut i = info();
        i.active.as_mut().unwrap().state = ConnectionState::Error;
        i.active.as_mut().unwrap().code = Some("claude_code_not_installed".into());
        assert_eq!(i.status_text(Provider::ClaudeCode), "Not connected: Claude Code is not installed on this Mac");
    }
}
