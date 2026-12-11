//! Provider connection (ADR 0005, G4-C contract §2-3). The engine is the only source of truth for
//! the active connection; the app keeps its own task state (checking, signing in, switching,
//! disconnecting) and never turns a sign-in, a capability or an unknown code into "ready".
//!
//! No secret crosses this module: no password, OTP, API key, token, account or sign-in URL has a
//! type here. Codex signs in with the user's installed Codex CLI (`codex login`, r3 §1); RF Code
//! only asks the engine whether that CLI is signed in.

/// ADR 0005 §2.3 `Status`, as RFEngineKit `ConnectionStatus`: the engine is the only source of
/// truth; the app draws these values and nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionStatus {
    /// Grows across one engine run; a status not newer than the last one seen is stale (§2.2).
    pub seq: u64,
    /// `byok`, `codex_app_server`, `claude_code`, or `None`. Kept as text so a new kind still loads.
    pub kind: Option<String>,
    pub state: ConnectionState,
    /// Only with `state == Error`. Unknown codes are shown as a general error.
    pub code: Option<String>,
    pub model: Option<String>,
    /// BYOK only: the key's last 4 characters, absent for short keys. Never more than that, and
    /// never for Codex (r3 §3.1).
    pub key_hint: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    None,
    Ready,
    Error,
}

/// The two providers of G4-C. Their wire kind names are the engine's (`_rf/setConnection`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    /// The installed Claude Code CLI; it owns its own sign-in and credentials.
    ClaudeCode,
    /// The installed Codex CLI (shown as "Codex CLI (ChatGPT)"); it owns its own sign-in (r3 §1).
    Codex,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::ClaudeCode, Provider::Codex];

    pub fn wire(self) -> &'static str {
        match self {
            Provider::ClaudeCode => "claude_code",
            Provider::Codex => "codex_app_server",
        }
    }

    pub fn from_wire(kind: &str) -> Option<Self> {
        Provider::ALL.into_iter().find(|p| p.wire() == kind)
    }
}

/// `_rf/setConnection` params (r3 §3.1: no `localId`). BYOK and presets have no UI in G4-C.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectTarget {
    ClaudeCode { model: Option<String> },
    Codex { model: Option<String> },
}

impl ConnectTarget {
    pub fn provider(&self) -> Provider {
        match self {
            ConnectTarget::ClaudeCode { .. } => Provider::ClaudeCode,
            ConnectTarget::Codex { .. } => Provider::Codex,
        }
    }
}

/// `capabilities.kinds[].executionPolicy` (v2). `tools` is never issued in C1/C2; anything else
/// than these four makes the whole snapshot unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExecutionPolicy {
    Disabled,
    /// A debug test build only: the screen says "Test connection".
    Fixture,
    TextOnly,
    /// r8.3 C2 (`codex_passthrough`): the user's own Codex runs the turn with the user's Codex
    /// settings. Send also needs the current v6 consent.
    CodexPassthrough,
}

/// One row of `_rf/connection/capabilities` v2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KindCapability {
    pub kind: String,
    pub can_login: bool,
    pub can_chat: bool,
    pub policy: ExecutionPolicy,
}

/// What this engine build and policy allow. Valid only for the generation it came from.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Capabilities {
    /// Not answered yet: nothing is allowed.
    #[default]
    Unknown,
    /// The engine does not have the method (`-32601`, an engine before G4-C) or answered an
    /// error: nothing is allowed.
    Unavailable,
    /// r3 §3.1: a capabilities version other than 2, or a deprecated `_rf/chatgpt/*`
    /// notification. Connection features stay off for this engine (no fallback).
    Incompatible,
    Known(Vec<KindCapability>),
}

impl Capabilities {
    pub fn of(&self, kind: &str) -> Option<&KindCapability> {
        match self {
            Capabilities::Known(kinds) => kinds.iter().find(|k| k.kind == kind),
            _ => None,
        }
    }
}

/// One row of `_rf/listConnections` `kinds` (ADR 0005 §2.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KindInfo {
    pub kind: String,
    pub label: String,
    pub available: bool,
    /// Why it is not available (`release_gate`).
    pub locked: Option<String>,
    /// Codex only: the engine's last check cache. Never a reason for Send.
    pub signed_in: Option<bool>,
}

/// A sign-in attempt id: `a_` and 32 lowercase hex digits (r3 §3.1).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AttemptId(String);

impl AttemptId {
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("a_")?;
        (hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| AttemptId(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The app's last observation of the installed Codex CLI sign-in (r3 §3.2-3.3), for this
/// engine generation only: unchecked at start, after an engine restart, a folder switch, a
/// Disconnect and after any failed check. Never a reason for Send, never polled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CodexAuth {
    #[default]
    Unchecked,
    /// `_rf/codex/status` answered `{signedIn:false, authMethod:"none"}`.
    SignedOut,
    /// `{signedIn:true, authMethod:"chatgpt"}` or a successful sign-in end. Not a connection.
    SignedIn,
}

/// What the app is doing about the connection (contract §2). The wire state stays
/// `none|ready|error`; this is only the app's own work in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionTask {
    Idle,
    /// `_rf/listConnections`, `_rf/connection/capabilities` or `_rf/codex/status` asked, not
    /// answered.
    Checking,
    /// A sign-in attempt runs (from the request until its end, cancel or failure).
    SigningIn(Provider),
    /// `_rf/setConnection` asked.
    Switching,
    /// `_rf/disconnect` asked.
    Disconnecting,
}

/// Why Send is off for the connection, worded in English (contract §2). The folder reasons are
/// [`crate::SendBlock`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionBlock {
    /// No active connection (or no snapshot from this engine yet).
    NoProvider,
    SigningIn,
    Checking,
    /// Switching or disconnecting.
    Busy,
    /// The active connection is in error, or this build/policy does not allow chat with it.
    Unavailable,
    /// G4-C2: Codex runs only after the v6 consent in Settings.
    CodexConsent,
}

impl ConnectionBlock {
    pub fn text(self) -> &'static str {
        match self {
            ConnectionBlock::NoProvider => "Connect a provider",
            ConnectionBlock::SigningIn => "Sign-in in progress",
            ConnectionBlock::Checking => "Checking connection",
            ConnectionBlock::Busy => "Connection change in progress",
            ConnectionBlock::Unavailable => "Connection unavailable",
            ConnectionBlock::CodexConsent => "Codex needs your consent in Settings",
        }
    }
}

/// The connection action a failure or result belongs to (shown next to it, never as the Status).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionAction {
    Check,
    /// `_rf/codex/status` ("Check connection" for Codex).
    CheckCodex,
    SignIn(Provider),
    Connect(Provider),
    Disconnect(Provider),
    /// G4-C2 consent get/set.
    Consent,
}

/// How one connection request failed. Codes are the engine's fixed tokens; an unknown one is a
/// general error, never ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionFailure {
    Code(String),
    Timeout,
    Closed,
    General,
}

impl ConnectionFailure {
    /// The fixed code, when it is one of the contract's.
    pub fn known_code(&self) -> Option<&str> {
        match self {
            ConnectionFailure::Code(code) if is_known_code(code) => Some(code),
            _ => None,
        }
    }
}

/// The last thing a connection action did that the screen reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionOutcome {
    Failed {
        action: ConnectionAction,
        failure: ConnectionFailure,
    },
    /// The provider says the sign-in worked. Not a ready connection by itself.
    SignedIn(Provider),
    /// RF stopped its Claude Code attempt. Codex has no RF sign-in attempt (C1 r8).
    SignInCancelled(Provider),
    /// `_rf/codex/status` answered (the cache holds which).
    CodexChecked,
}

/// Contract §3.2 fixed codes. `claude_code_*` is a family: any `claude_code_` code with the
/// allowed characters is the provider's own.
pub const COMMON_CODES: [&str; 8] = [
    "connection_locked",
    "connection_busy",
    "unsupported",
    "invalid_params",
    "no_connection",
    "storage_failed",
    "tools_not_isolated",
    "tool_execution_unavailable",
];
/// C1 r8 RF fixed Codex codes (not CLI text). Retired `chatgpt_*` and Codex login
/// cancelled/timeout codes get a general failure; only Claude Code has RF sign-in attempts.
pub const CODEX_CODES: [&str; 13] = [
    "codex_not_found",
    "codex_unsafe",
    "codex_version_unsupported",
    "codex_signin_required",
    "codex_auth_method_unsupported",
    "codex_login_interaction_required",
    "codex_project_required",
    "codex_protocol_incompatible",
    "codex_unavailable",
    "codex_auth_expired",
    "codex_usage_limit",
    "codex_consent_required",
    "codex_policy_overridden",
];

/// Lowercase letters, digits and `_`, 1..=64: the only shape a code is kept in.
pub fn is_code_token(code: &str) -> bool {
    !code.is_empty() && code.len() <= 64 && code.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

pub fn is_known_code(code: &str) -> bool {
    COMMON_CODES.contains(&code)
        || CODEX_CODES.contains(&code)
        || (code.len() > "claude_code_".len() && code.starts_with("claude_code_") && is_code_token(code))
}

/// Longest label or model the app sends or shows (contract §3.1: 256 bytes, no control chars).
pub const LABEL_MAX_BYTES: usize = 256;

pub fn is_label(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= LABEL_MAX_BYTES && !text.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g4c_attempt_id_shape() {
        assert!(AttemptId::parse(&format!("a_{}", "0123456789abcdef".repeat(2))).is_some());
        for bad in [
            format!("a_{}", "0123456789ABCDEF".repeat(2)),
            format!("a_{}", "0".repeat(31)),
            format!("a_{}", "0".repeat(33)),
            format!("b_{}", "0".repeat(32)),
            format!("a_{}g", "0".repeat(31)),
            String::new(),
        ] {
            assert!(AttemptId::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn g4c_codes_are_fixed_tokens() {
        assert!(is_known_code("connection_locked"));
        assert!(is_known_code("codex_project_required"));
        assert!(is_known_code("codex_protocol_incompatible"));
        assert!(is_known_code("codex_not_found"));
        for old in [
            "chatgpt_login_timeout",
            "chatgpt_signin_required",
            "chatgpt_usage_limit",
            "codex_home_unsupported",
            "codex_login_cancelled",
            "codex_login_timeout",
        ] {
            assert!(!is_known_code(old), "{old} is no longer a contract code");
        }
        assert!(is_known_code("claude_code_login_cancelled"));
        assert!(is_known_code("claude_code_login_timeout"));
        assert!(is_known_code("claude_code_not_installed"));
        assert!(!is_known_code("ready"));
        assert!(!is_known_code("claude_code_"));
        assert!(!is_known_code("claude_code_Bad"));
        assert!(!is_code_token("a b"));
        assert_eq!(ConnectionFailure::Code("mystery".into()).known_code(), None);
    }
}
