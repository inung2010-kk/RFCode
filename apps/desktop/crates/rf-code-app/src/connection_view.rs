//! G4-C1 Settings › Connection: what the window shows, read from the state, and its English text.
//!
//! GPUI-free so the words and the enable rules are unit tested. The engine is the only source of
//! truth: a provider is "Connected" only while the engine's active status is ready for it; a
//! finished sign-in or a Codex CLI check is not a connection. The user signs the installed Codex
//! CLI in with `codex login` in Terminal (C1 r8): RF Code only checks it (Check connection) and has
//! no Codex sign-in or cancel, account list, rename, sign-out or sign-in page.

use rf_code_state::{
    AppState, CONSENT_TEXT, Capabilities, CodexAuth, CodexConsent, ConnectionAction, ConnectionFailure,
    ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, ConsentTuple, ExecutionPolicy,
    KindCapability, KindInfo, Provider, is_known_code,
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
    /// The last Codex CLI check of this engine generation (never a connection, never polled).
    pub codex: CodexAuth,
    pub outcome: Option<ConnectionOutcome>,
    /// G4-C2: this engine's Codex consent (v6).
    pub consent: CodexConsent,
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
            codex: state.codex_auth(),
            outcome: state.connection_outcome().cloned(),
            consent: state.codex_consent().clone(),
        }
    }

    pub fn capability(&self, provider: Provider) -> Option<&KindCapability> {
        self.capabilities.of(provider.wire())
    }

    /// r3 §3.1: capabilities other than v2, or a deprecated `_rf/chatgpt/*` notification.
    pub fn incompatible(&self) -> bool {
        self.capabilities == Capabilities::Incompatible
    }

    /// The engine's active status is for this provider.
    pub fn is_active(&self, provider: Provider) -> bool {
        self.active.as_ref().is_some_and(|s| s.kind.as_deref() == Some(provider.wire()))
    }

    /// The engine lists the provider as not available in this build (`release_gate`).
    pub fn locked(&self, provider: Provider) -> bool {
        self.kinds.iter().any(|k| k.kind == provider.wire() && !k.available)
    }

    /// Start a sign-in or check: nothing else runs, the engine has the provider (v2) and it is
    /// not locked (BUG-G4C1-4: a locked provider's Check connection only fails).
    pub fn can_start(&self, provider: Provider) -> bool {
        self.can_change
            && self.task == ConnectionTask::Idle
            && self.capability(provider).is_some()
            && !self.locked(provider)
    }

    /// "Check connection": Claude Code switches to it; Codex only asks `_rf/codex/status`.
    pub fn can_check(&self, provider: Provider) -> bool {
        self.can_start(provider)
    }

    /// Why the provider's buttons are off, for `AXHelp` (only the reason the window can name).
    pub fn start_help(&self, provider: Provider) -> Option<&'static str> {
        if self.incompatible() {
            return Some(INCOMPATIBLE);
        }
        self.locked(provider).then_some(LOCKED)
    }

    /// Why Codex Check connection is off, shown on screen and as `AXHelp` (G4C1R1-M9, C1 r8): no
    /// folder means no engine to ask, so Check is off and says so (never a silent no-op).
    pub fn codex_check_help(&self) -> Option<&'static str> {
        if !self.folder {
            return Some(CODEX_NO_FOLDER);
        }
        self.start_help(Provider::Codex)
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

    /// Claude Code only: RF Code never signs the Codex CLI in (C1 r8, `codex login` in Terminal).
    pub fn can_sign_in(&self, provider: Provider) -> bool {
        provider == Provider::ClaudeCode
            && self.can_start(provider)
            && self.capability(provider).is_some_and(|c| c.can_login)
    }

    /// Cancel shows only for the provider whose sign-in runs.
    pub fn signing_in(&self, provider: Provider) -> bool {
        self.task == ConnectionTask::SigningIn(provider)
    }

    /// Disconnect ends RF's own connection only (never a CLI logout). Shown while the engine's
    /// active status is this provider's.
    pub fn can_disconnect(&self, provider: Provider) -> bool {
        self.can_change
            && self.task == ConnectionTask::Idle
            && self.is_active(provider)
            && self.active.as_ref().is_some_and(|s| s.state != ConnectionState::None)
    }

    /// G4-C2: the engine can run Codex chat (`canChat`, policy `codex_passthrough`), so the consent
    /// shows. It is its own panel, apart from Check connection.
    pub fn consent_shown(&self) -> bool {
        self.folder
            && !self.incompatible()
            && self
                .capability(Provider::Codex)
                .is_some_and(|c| c.can_chat && c.policy == ExecutionPolicy::CodexPassthrough)
    }

    /// The consent's state in words.
    pub fn consent_status(&self) -> &'static str {
        match &self.consent {
            _ if self.consent.accepted() => CONSENT_ON,
            CodexConsent::Unknown => "Reading the Codex consent\u{2026}",
            CodexConsent::Required(_) => CONSENT_OFF,
            CodexConsent::Accepted(_) | CodexConsent::Incompatible => CONSENT_OTHER,
            CodexConsent::Failed => "The Codex consent could not be read. Codex chat stays off.",
            CodexConsent::Unsupported => {
                "This Codex version is not supported yet. Codex chat stays off. Connection checks still work."
            }
        }
    }

    /// The exact text and its tuple: shown only for a tuple this build accepts.
    pub fn consent_tuple(&self) -> Option<&ConsentTuple> {
        match &self.consent {
            // The reducer stores these only for the expected tuple.
            CodexConsent::Required(tuple) | CodexConsent::Accepted(tuple) => Some(tuple),
            _ => None,
        }
    }

    /// Continue: the current tuple waits for consent and nothing else changes the connection.
    pub fn can_consent(&self) -> bool {
        self.can_change && matches!(self.consent, CodexConsent::Required(_))
    }

    /// Withdraw: consent was given for the current tuple.
    pub fn can_withdraw(&self) -> bool {
        self.can_change && self.consent.accepted()
    }

    /// Fixed notes under the provider's name (r3 §1.2, §3.2).
    pub fn notes(&self, provider: Provider) -> Vec<&'static str> {
        match provider {
            Provider::ClaudeCode => vec![CLAUDE_NOTE],
            Provider::Codex => {
                let mut notes = vec![CODEX_NOTE, CODEX_MANAGE];
                if self.capability(provider).is_some_and(|c| !c.can_chat) {
                    notes.push(CODEX_CHAT_UNSUPPORTED);
                }
                if self.codex == CodexAuth::SignedOut {
                    notes.push(CODEX_LOGIN_IN_TERMINAL);
                }
                notes
            }
        }
    }

    /// One line under the provider's name.
    pub fn status_text(&self, provider: Provider) -> String {
        if !self.folder {
            return NO_FOLDER.into();
        }
        if provider == Provider::ClaudeCode && self.signing_in(provider) {
            return "Signing in with Claude Code\u{2026}".into();
        }
        match &self.capabilities {
            Capabilities::Unknown => return "Checking\u{2026}".into(),
            Capabilities::Unavailable => return "Not available with this engine".into(),
            Capabilities::Incompatible => return INCOMPATIBLE.into(),
            Capabilities::Known(_) if self.capability(provider).is_none() => {
                return "Not available with this engine".into();
            }
            Capabilities::Known(_) => {}
        }
        let Some(status) = self.active.as_ref().filter(|_| self.is_active(provider)) else {
            return match self.kinds.iter().find(|k| k.kind == provider.wire()) {
                Some(kind) if !kind.available => LOCKED.into(),
                _ if provider == Provider::Codex => codex_text(self.codex).into(),
                _ => "Not connected".into(),
            };
        };
        let test = self.capability(provider).is_some_and(|c| c.policy == ExecutionPolicy::Fixture);
        // G4-C2: Codex chat is pass-through with the current v6 consent; nothing else sends.
        let chat = match provider {
            Provider::Codex => self.consent_shown() && self.consent.accepted(),
            Provider::ClaudeCode => self.capability(provider).is_some_and(|c| {
                c.can_chat && matches!(c.policy, ExecutionPolicy::Fixture | ExecutionPolicy::TextOnly)
            }),
        };
        match status.state {
            ConnectionState::Ready if !chat && provider == Provider::Codex && self.consent_shown() => {
                "Connected. Codex chat needs your consent below".into()
            }
            ConnectionState::Error if status.code.as_deref() == Some("codex_auth_expired") => CODEX_AUTH_EXPIRED.into(),
            ConnectionState::Ready if !chat => "Connected, but this build cannot send messages with it".into(),
            ConnectionState::Ready => {
                let mut text = String::from(if test { "Test connection" } else { "Connected" });
                if let Some(model) = &status.model {
                    text.push_str(&format!(" \u{b7} {model}"));
                }
                text
            }
            ConnectionState::Error => format!("Not connected: {}", code_text(status.code.as_deref())),
            ConnectionState::None if provider == Provider::Codex => codex_text(self.codex).into(),
            ConnectionState::None => "Not connected".into(),
        }
    }
}

/// The Codex CLI check result in words. A check is not a connection and says nothing about
/// plan, model access or the network (r3 §3.2).
fn codex_text(auth: CodexAuth) -> &'static str {
    match auth {
        CodexAuth::Unchecked => "Not checked",
        CodexAuth::SignedOut => "Not signed in to the Codex CLI",
        CodexAuth::SignedIn => "Signed in to the Codex CLI",
    }
}

/// How the providers differ (contract §1: shown in Settings).
pub const CLAUDE_NOTE: &str = "Uses the Claude Code app installed on this Mac. Claude Code signs in with its own \
                               account and keeps its own sign-in; RF Code never sees it.";
pub const CODEX_NOTE: &str = "Uses the Codex CLI installed on this Mac. The Codex CLI signs in with ChatGPT and \
                              keeps its own sign-in; RF Code never sees it.";
/// r3 §1.2 and C1 r8 fixed texts.
pub const CODEX_LOGIN_IN_TERMINAL: &str = "Run codex login in Terminal, then choose Check connection.";
pub const CODEX_NO_FOLDER: &str = "Open a project folder to check the Codex CLI.";
pub const CODEX_MANAGE: &str = "Manage this sign-in in the installed Codex CLI.";
pub const CODEX_INSTALL: &str = "RF Code supports Codex CLI installed with Homebrew or npm.";
pub const CODEX_CHAT_UNSUPPORTED: &str = "This Codex CLI version is not supported for chat yet. Connection checks \
                                          still work. Update RF Code when support is available.";
/// C2 r8.1: `codex_auth_expired` (never an automatic sign-in).
pub const CODEX_AUTH_EXPIRED: &str = "Codex is not signed in for this environment. Run codex login in Terminal.";
/// G4-C2 consent panel.
pub const CONSENT_TITLE: &str = "Codex chat consent";
pub const CONSENT_ON: &str = "You consented. Codex chat is on.";
pub const CONSENT_OFF: &str = "Not consented. Codex chat is off until you choose Continue.";
pub const CONSENT_OTHER: &str =
    "This engine asks for a consent this version of RF Code does not have. Codex chat stays off.";
pub const CONSENT_SCHEMA_UNVERIFIED: &str = "unverified";
/// The consent text, byte for byte.
pub const CONSENT_BODY: &str = CONSENT_TEXT;
pub const INCOMPATIBLE: &str = "This engine uses a connection protocol this version of RF Code does not support. \
                                Connection features are off.";
pub const NO_FOLDER: &str = "Open a folder to connect a provider";
pub const LOCKED: &str = "Locked in this version";

/// A fixed engine code in words. Unknown codes (the old `chatgpt_*` too) are a general error,
/// never ready.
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
        "codex_not_found" => "the Codex CLI was not found",
        "codex_unsafe" => "the Codex CLI did not pass RF Code's checks",
        "codex_version_unsupported" => "this Codex CLI version is not supported",
        "codex_signin_required" => "the Codex CLI is not signed in",
        "codex_auth_method_unsupported" => "the Codex CLI is signed in without ChatGPT",
        "codex_login_interaction_required" => "the Codex CLI needs you to sign in there",
        "codex_unavailable" => "the Codex CLI could not be checked",
        "codex_auth_expired" => "Codex is not signed in for this environment",
        "codex_usage_limit" => "the ChatGPT usage limit is reached",
        "codex_consent_required" => "chat with the Codex CLI needs your consent",
        "codex_policy_overridden" => "the Codex CLI settings override RF Code's policy",
        "codex_project_required" => "open a project folder to check the Codex CLI",
        "codex_protocol_incompatible" => "this Codex CLI protocol is not supported",
        "claude_code_login_cancelled" => "the sign-in was cancelled",
        "claude_code_login_timeout" => "the sign-in took too long",
        "claude_code_not_installed" => "Claude Code is not installed on this Mac",
        "claude_code_signin_required" | "claude_code_not_signed_in" => "sign in to Claude Code first",
        c if c.starts_with("claude_code_") => return format!("Claude Code reported a problem ({c})"),
        _ => "the connection failed",
    };
    text.into()
}

/// The fixed next step for a Codex code (r3 §1.2), shown after the failure.
pub fn code_guidance(code: &str) -> Option<&'static str> {
    match code {
        "codex_not_found" => Some(CODEX_INSTALL),
        "codex_login_interaction_required" | "codex_signin_required" => Some(CODEX_LOGIN_IN_TERMINAL),
        "codex_auth_expired" => Some("Run codex login in Terminal."),
        "codex_auth_method_unsupported" => Some(CODEX_MANAGE),
        _ => None,
    }
}

fn action_text(action: ConnectionAction) -> &'static str {
    match action {
        ConnectionAction::Check => "Checking the connection failed",
        ConnectionAction::CheckCodex => "Checking the Codex CLI sign-in failed",
        // Only Claude Code signs in through RF Code (C1 r8).
        ConnectionAction::SignIn(_) => "Signing in to Claude Code failed",
        ConnectionAction::Connect(_) => "Connecting failed",
        ConnectionAction::Disconnect(_) => "Disconnecting failed",
        ConnectionAction::Consent => "Saving the Codex chat consent failed",
    }
}

/// The last action's result, shown as the engine said it.
pub fn outcome_text(outcome: &ConnectionOutcome) -> String {
    match outcome {
        ConnectionOutcome::Failed { action, failure } => {
            let why = match failure {
                ConnectionFailure::Code(code) => code_text(Some(code)),
                ConnectionFailure::Timeout => "the engine did not answer in time".into(),
                ConnectionFailure::Closed => "the engine stopped".into(),
                ConnectionFailure::General => "the connection failed".into(),
            };
            let mut text = format!("{}: {why}.", action_text(*action));
            if let Some(next) = failure.known_code().and_then(code_guidance) {
                text.push(' ');
                text.push_str(next);
            }
            text
        }
        ConnectionOutcome::SignedIn(provider) => {
            format!("Signed in to {}. Checking the connection\u{2026}", provider_name(*provider))
        }
        ConnectionOutcome::SignInCancelled(_) => "Sign-in cancelled.".into(),
        ConnectionOutcome::CodexChecked => "Checked the Codex CLI sign-in.".into(),
    }
}

pub fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::ClaudeCode => "Claude Code",
        Provider::Codex => "Codex CLI (ChatGPT)",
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

    fn status(kind: Option<&str>, state: ConnectionState) -> ConnectionStatus {
        ConnectionStatus { seq: 0, kind: kind.map(Into::into), state, code: None, model: None, key_hint: None }
    }

    fn info() -> ConnectionInfo {
        ConnectionInfo {
            folder: true,
            can_change: true,
            task: ConnectionTask::Idle,
            active: Some(status(Some("claude_code"), ConnectionState::Ready)),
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
                    can_chat: false,
                    policy: ExecutionPolicy::Disabled,
                },
            ]),
            kinds: vec![],
            codex: CodexAuth::Unchecked,
            outcome: None,
            consent: CodexConsent::Unknown,
        }
    }

    #[test]
    fn g4c_no_folder_says_so_and_nothing_acts() {
        let mut i = info();
        i.folder = false;
        i.can_change = false;
        for p in Provider::ALL {
            assert_eq!(i.status_text(p), NO_FOLDER);
            assert!(!i.can_start(p) && !i.can_sign_in(p) && !i.can_check(p) && !i.can_disconnect(p));
        }
    }

    #[test]
    fn g4c1r1_m9_no_folder_codex_check_is_off_and_says_why() {
        let mut i = info();
        i.folder = false;
        i.can_change = false;
        assert!(!i.can_check(Provider::Codex));
        assert_eq!(i.codex_check_help(), Some("Open a project folder to check the Codex CLI."));
        // With a folder the reason goes away (and the incompatible or locked reason still wins).
        let mut i = info();
        assert_eq!(i.codex_check_help(), None);
        i.capabilities = Capabilities::Incompatible;
        assert_eq!(i.codex_check_help(), Some(INCOMPATIBLE));
    }

    #[test]
    fn c1r8_codex_has_no_sign_in_and_a_signed_out_check_says_to_use_terminal() {
        let mut i = info();
        assert!(i.can_sign_in(Provider::ClaudeCode));
        assert!(!i.can_sign_in(Provider::Codex), "RF Code never runs codex login");
        assert!(i.can_check(Provider::Codex));
        assert!(!i.notes(Provider::Codex).contains(&CODEX_LOGIN_IN_TERMINAL), "not before a check");
        i.codex = CodexAuth::SignedOut;
        assert_eq!(CODEX_LOGIN_IN_TERMINAL, "Run codex login in Terminal, then choose Check connection.");
        assert!(!CODEX_LOGIN_IN_TERMINAL.contains('`'), "plain text: no backticks on screen");
        assert!(i.notes(Provider::Codex).contains(&CODEX_LOGIN_IN_TERMINAL));
        i.codex = CodexAuth::SignedIn;
        assert!(!i.notes(Provider::Codex).contains(&CODEX_LOGIN_IN_TERMINAL));
        assert!(!i.notes(Provider::ClaudeCode).contains(&CODEX_LOGIN_IN_TERMINAL));
    }

    #[test]
    fn g4c_fixture_policy_is_a_test_connection() {
        let i = info();
        assert_eq!(i.status_text(Provider::ClaudeCode), "Test connection");
        assert_eq!(i.status_text(Provider::Codex), "Not checked");
        assert!(i.can_disconnect(Provider::ClaudeCode));
        assert!(!i.can_disconnect(Provider::Codex));
    }

    #[test]
    fn g4c1r1_codex_is_named_for_the_cli_and_shows_the_fixed_notes() {
        let i = info();
        assert_eq!(provider_name(Provider::Codex), "Codex CLI (ChatGPT)");
        let notes = i.notes(Provider::Codex);
        assert!(notes.contains(&"Manage this sign-in in the installed Codex CLI."));
        assert!(notes.contains(
            &"This Codex CLI version is not supported for chat yet. Connection checks still work. Update RF Code when \
              support is available."
        ));
        for note in notes {
            for gone in ["browser", "account list", "Rename", "Sign Out", "auth.openai.com", "default", "CODEX_HOME"] {
                assert!(!note.contains(gone), "{note}");
            }
        }
    }

    #[test]
    fn g4c1r1_codex_check_result_is_never_a_connection() {
        let mut i = info();
        assert!(i.can_check(Provider::Codex) && !i.can_sign_in(Provider::Codex));
        i.codex = CodexAuth::SignedIn;
        assert_eq!(i.status_text(Provider::Codex), "Signed in to the Codex CLI");
        assert!(!i.can_disconnect(Provider::Codex), "a check is not an RF connection");
        i.codex = CodexAuth::SignedOut;
        assert_eq!(i.status_text(Provider::Codex), "Not signed in to the Codex CLI");
        // A ready Codex status says Connected only with pass-through and the v6 consent (C2).
        i.active = Some(status(Some("codex_app_server"), ConnectionState::Ready));
        for (can_chat, policy, text) in [
            (true, ExecutionPolicy::CodexPassthrough, "Connected. Codex chat needs your consent below"),
            (true, ExecutionPolicy::TextOnly, "Connected, but this build cannot send messages with it"),
            (false, ExecutionPolicy::CodexPassthrough, "Connected, but this build cannot send messages with it"),
        ] {
            i.capabilities = Capabilities::Known(vec![KindCapability {
                kind: "codex_app_server".into(),
                can_login: true,
                can_chat,
                policy,
            }]);
            assert_eq!(i.status_text(Provider::Codex), text, "{policy:?}");
        }
        assert!(i.can_disconnect(Provider::Codex), "Disconnect only ends RF's connection");
        i.active = Some(status(Some("codex_app_server"), ConnectionState::None));
        assert_eq!(i.status_text(Provider::Codex), "Not signed in to the Codex CLI");
        assert!(!i.can_disconnect(Provider::Codex));
    }

    #[test]
    fn g4c_a_task_disables_starting_another() {
        let mut i = info();
        i.task = ConnectionTask::SigningIn(Provider::ClaudeCode);
        assert!(i.signing_in(Provider::ClaudeCode) && !i.signing_in(Provider::Codex));
        for p in Provider::ALL {
            assert!(!i.can_start(p) && !i.can_check(p) && !i.can_disconnect(p));
        }
        assert_eq!(i.status_text(Provider::ClaudeCode), "Signing in with Claude Code\u{2026}");
        assert_eq!(i.status_text(Provider::Codex), "Not checked");
        i.task = ConnectionTask::Checking;
        assert!(!i.can_check(Provider::Codex) && !i.can_sign_in(Provider::Codex));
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
    fn g4c1r1_incompatible_engine_turns_every_connection_button_off_and_says_why() {
        let mut i = info();
        i.capabilities = Capabilities::Incompatible;
        for p in Provider::ALL {
            assert!(!i.can_start(p) && !i.can_sign_in(p) && !i.can_check(p), "{p:?}");
            assert_eq!(i.status_text(p), INCOMPATIBLE);
            assert_eq!(i.start_help(p), Some(INCOMPATIBLE));
        }
    }

    #[test]
    fn g4c1r1_cancel_never_claims_to_undo_a_sign_in() {
        let text = outcome_text(&ConnectionOutcome::SignInCancelled(Provider::ClaudeCode));
        assert_eq!(text, "Sign-in cancelled.");
        for claim in ["signed out", "Signed out", "removed", "undone", "reverted"] {
            assert!(!text.contains(claim), "{text}");
        }
    }

    #[test]
    fn g4c1r1_codex_codes_carry_their_fixed_guidance() {
        let failed = |action, code: &str| {
            outcome_text(&ConnectionOutcome::Failed { action, failure: ConnectionFailure::Code(code.into()) })
        };
        let check = ConnectionAction::CheckCodex;
        assert_eq!(
            failed(check, "codex_not_found"),
            "Checking the Codex CLI sign-in failed: the Codex CLI was not found. RF Code supports Codex CLI \
             installed with Homebrew or npm."
        );
        for code in ["codex_login_interaction_required", "codex_signin_required"] {
            assert!(failed(check, code).ends_with(CODEX_LOGIN_IN_TERMINAL), "{code}");
        }
        assert!(failed(ConnectionAction::CheckCodex, "codex_auth_method_unsupported").ends_with(CODEX_MANAGE));
        for code in rf_code_state::CODEX_CODES {
            assert_ne!(code_text(Some(code)), "the connection failed", "{code} has words");
        }
    }

    #[test]
    fn g4c_unknown_and_retired_codes_are_a_general_error() {
        assert_eq!(code_text(Some("made_up")), "the connection failed");
        assert_eq!(code_text(None), "the connection failed");
        for old in [
            "chatgpt_login_timeout",
            "chatgpt_signin_required",
            "chatgpt_usage_limit",
            "codex_login_cancelled",
            "codex_login_timeout",
        ] {
            assert_eq!(code_text(Some(old)), "the connection failed", "{old}");
            let text = outcome_text(&ConnectionOutcome::Failed {
                action: ConnectionAction::CheckCodex,
                failure: ConnectionFailure::Code(old.into()),
            });
            assert_eq!(text, "Checking the Codex CLI sign-in failed: the connection failed.");
        }
        assert_eq!(code_text(Some("claude_code_not_installed")), "Claude Code is not installed on this Mac");
        assert_eq!(code_text(Some("claude_code_login_cancelled")), "the sign-in was cancelled");
        assert_eq!(code_text(Some("claude_code_login_timeout")), "the sign-in took too long");
    }

    #[test]
    fn c1r1_fix2_project_and_protocol_errors_have_specific_words() {
        for (code, why) in [
            ("codex_project_required", "open a project folder to check the Codex CLI"),
            ("codex_protocol_incompatible", "this Codex CLI protocol is not supported"),
        ] {
            assert_eq!(code_text(Some(code)), why);
            assert_eq!(
                outcome_text(&ConnectionOutcome::Failed {
                    action: ConnectionAction::CheckCodex,
                    failure: ConnectionFailure::Code(code.into()),
                }),
                format!("Checking the Codex CLI sign-in failed: {why}."),
            );
        }
    }

    fn locked_claude() -> ConnectionInfo {
        let mut i = info();
        i.active = Some(status(None, ConnectionState::None));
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
        assert!(i.can_start(Provider::Codex));
        assert_eq!(i.start_help(Provider::Codex), None);
    }

    #[test]
    fn bug_g4c1_5_signed_in_stops_saying_checking_when_the_check_ends() {
        let mut i = info();
        i.outcome = Some(ConnectionOutcome::SignedIn(Provider::ClaudeCode));
        i.task = ConnectionTask::Checking;
        assert_eq!(i.outcome_line().unwrap(), "Signed in to Claude Code. Checking the connection\u{2026}");
        i.task = ConnectionTask::Idle;
        assert_eq!(i.outcome_line().unwrap(), "Signed in to Claude Code.");
        i.outcome = Some(ConnectionOutcome::CodexChecked);
        assert_eq!(i.outcome_line().unwrap(), "Checked the Codex CLI sign-in.");
        i.outcome = None;
        assert_eq!(i.outcome_line(), None);
    }

    fn passthrough() -> ConnectionInfo {
        let mut i = info();
        i.capabilities = Capabilities::Known(vec![KindCapability {
            kind: "codex_app_server".into(),
            can_login: true,
            can_chat: true,
            policy: ExecutionPolicy::CodexPassthrough,
        }]);
        i
    }

    fn current() -> ConsentTuple {
        ConsentTuple {
            consent_version: rf_code_state::CONSENT_VERSION.into(),
            consent_sha256: rf_code_state::CONSENT_SHA256.into(),
            exact_cli_version: rf_code_state::EXACT_CLI_VERSION.into(),
            schema_sha256: "0".repeat(64),
            contract_sha256: rf_code_state::CONTRACT_SHA256.into(),
        }
    }

    #[test]
    fn c2_consent_panel_shows_only_for_passthrough_and_defaults_to_off() {
        assert!(!info().consent_shown(), "no pass-through: no consent");
        let mut i = passthrough();
        assert!(i.consent_shown());
        assert!(!i.can_consent() && !i.can_withdraw(), "nothing to accept before the engine answers");
        i.consent = CodexConsent::Required(current());
        assert_eq!(i.consent_status(), CONSENT_OFF);
        assert!(i.can_consent() && !i.can_withdraw());
        assert_eq!(i.consent_tuple(), Some(&current()));
        i.consent = CodexConsent::Accepted(current());
        assert_eq!(i.consent_status(), CONSENT_ON);
        assert!(!i.can_consent() && i.can_withdraw());
        i.can_change = false;
        assert!(!i.can_withdraw());
        i.consent = CodexConsent::Incompatible;
        assert_eq!(i.consent_status(), CONSENT_OTHER);
        assert_eq!(i.consent_tuple(), None, "an old tuple's text is never shown as current");
        i.capabilities = Capabilities::Incompatible;
        assert!(!i.consent_shown());
    }

    #[test]
    fn c2_consent_text_is_the_pinned_bytes() {
        assert_eq!(
            CONSENT_BODY.as_bytes(),
            include_bytes!("../../rf-code-state/src/consent-codex-user-settings-passthrough-v6.txt")
        );
    }

    #[test]
    fn c2_chat_unsupported_and_auth_expired_texts() {
        assert_eq!(
            CODEX_CHAT_UNSUPPORTED,
            "This Codex CLI version is not supported for chat yet. Connection checks still work. Update RF Code when \
             support is available."
        );
        let mut i = passthrough();
        i.active = Some(status(Some("codex_app_server"), ConnectionState::Error));
        i.active.as_mut().unwrap().code = Some("codex_auth_expired".into());
        assert_eq!(
            i.status_text(Provider::Codex),
            "Codex is not signed in for this environment. Run codex login in Terminal."
        );
        assert!(!i.can_sign_in(Provider::Codex), "never an automatic or RF sign-in");
        let text = outcome_text(&ConnectionOutcome::Failed {
            action: ConnectionAction::CheckCodex,
            failure: ConnectionFailure::Code("codex_auth_expired".into()),
        });
        assert!(text.ends_with("Codex is not signed in for this environment. Run codex login in Terminal."), "{text}");
    }

    #[test]
    fn g4c_error_status_is_not_connected() {
        let mut i = info();
        i.active.as_mut().unwrap().state = ConnectionState::Error;
        i.active.as_mut().unwrap().code = Some("claude_code_not_installed".into());
        assert_eq!(i.status_text(Provider::ClaudeCode), "Not connected: Claude Code is not installed on this Mac");
    }
}
