//! Provider connection (ADR 0005, G4-C contract §2-3). The engine is the only source of truth for
//! the active connection; the app keeps its own task state (checking, signing in, switching,
//! disconnecting) and never turns a sign-in, a capability or an unknown code into "ready".
//!
//! No secret crosses this module: no password, OTP, API key, token, PKCE verifier or authorization
//! code has a type here. The one sensitive value, the ChatGPT authorize URL (it carries `state` and
//! a PKCE challenge, never a token), lives in [`SignInUrl`], whose `Debug` hides it.

use std::fmt;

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
    /// BYOK only: the key's last 4 characters, absent for short keys. Never more than that.
    pub key_hint: Option<String>,
    /// G4-C §3.2: the account's display label only (no token, client id or subject).
    pub account: Option<String>,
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
    /// Sign in with ChatGPT; the engine owns the tokens (ADR 0003).
    ChatGpt,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::ClaudeCode, Provider::ChatGpt];

    pub fn wire(self) -> &'static str {
        match self {
            Provider::ClaudeCode => "claude_code",
            Provider::ChatGpt => "codex_app_server",
        }
    }

    pub fn from_wire(kind: &str) -> Option<Self> {
        Provider::ALL.into_iter().find(|p| p.wire() == kind)
    }
}

/// `_rf/setConnection` params (contract §3.1). BYOK and presets have no UI in G4-C.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectTarget {
    ClaudeCode { model: Option<String> },
    ChatGpt { local_id: String, model: Option<String> },
}

impl ConnectTarget {
    pub fn provider(&self) -> Provider {
        match self {
            ConnectTarget::ClaudeCode { .. } => Provider::ClaudeCode,
            ConnectTarget::ChatGpt { .. } => Provider::ChatGpt,
        }
    }
}

/// `capabilities.kinds[].executionPolicy`. `tools` is never issued in C1/C2; anything else than
/// these three makes the whole snapshot unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExecutionPolicy {
    Disabled,
    /// A debug test build only: the screen says "Test connection".
    Fixture,
    TextOnly,
}

/// One row of `_rf/connection/capabilities` v1.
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
    /// ChatGPT only: an account is signed in. Never a reason for Send.
    pub signed_in: Option<bool>,
}

/// One `_rf/chatgpt/accounts/list` entry: the engine's metadata only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub local_id: String,
    pub label: String,
    pub email: Option<String>,
    pub plan_enabled: bool,
    pub active: bool,
}

/// A sign-in attempt id: `a_` and 32 lowercase hex digits (contract §3.2).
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

/// The ChatGPT authorize URL from `_rf/chatgpt/openUrl`. It carries `state` and a PKCE challenge,
/// so it is never printed, logged, saved or shown; `Debug` hides it. The state opens it only once
/// [`SignInUrl::is_allowed`] passed, and only in the system browser.
#[derive(Clone, PartialEq, Eq)]
pub struct SignInUrl(String);

impl fmt::Debug for SignInUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignInUrl(***)")
    }
}

/// Longest authorize URL the app opens (ADR 0003 app scope §3: 8 KiB).
pub const SIGN_IN_URL_MAX: usize = 8 * 1024;
// ADR 0003 query policy lives here once; the GPUI effect also calls SignInUrl::is_allowed.
const AUTHORIZE_SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const QUERY_REQUIRED: [&str; 10] = [
    "client_id",
    "ext_agent_host_id",
    "response_type",
    "redirect_uri",
    "scope",
    "resource",
    "state",
    "nonce",
    "code_challenge_method",
    "code_challenge",
];
const QUERY_OPTIONAL: [&str; 2] = ["agent_name_hint", "login_hint"];

impl SignInUrl {
    /// Wrap what the engine sent. Not checked yet: see [`SignInUrl::is_allowed`].
    pub fn new(raw: String) -> Self {
        SignInUrl(raw)
    }

    /// For the one place that hands it to the system browser.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Shared ADR 0003 policy, with no I/O or dependencies. Strict component grammar prevents
    /// normalization aliases in the state; the effect additionally uses the real URL parser.
    /// Neither this method nor its caller logs the URL or includes it in diagnostics.
    pub fn is_allowed(&self) -> bool {
        let raw = self.0.as_str();
        if raw.is_empty()
            || raw.len() > SIGN_IN_URL_MAX
            || !raw.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#'))
        {
            return false;
        }
        // Exact components, never an allowed-URL prefix comparison. No port, userinfo,
        // uppercase/encoded host, dot segments or alternate spelling can match this grammar.
        let Some((scheme, rest)) = raw.split_once("://") else { return false };
        let Some((authority, path_query)) = rest.split_once('/') else { return false };
        let Some((path, query)) = path_query.split_once('?') else { return false };
        if scheme != "https" || authority != "auth.openai.com" || path != "api/accounts/authorize" {
            return false;
        }
        let mut pairs: Vec<(&str, String)> = Vec::new();
        for pair in query.split('&') {
            let Some((name, encoded)) = pair.split_once('=') else { return false };
            if (!QUERY_REQUIRED.contains(&name) && !QUERY_OPTIONAL.contains(&name))
                || pairs.iter().any(|(key, _)| *key == name)
            {
                return false;
            }
            let Some(decoded) = percent_decode(encoded) else { return false };
            if decoded.is_empty() || decoded.chars().any(|c| c.is_control() || c == '\u{fffd}') {
                return false;
            }
            pairs.push((name, decoded));
        }
        if !QUERY_REQUIRED.iter().all(|required| pairs.iter().any(|(key, _)| key == required)) {
            return false;
        }
        let value = |key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| value.as_str());
        if value("response_type") != Some("code")
            || value("code_challenge_method") != Some("S256")
            || value("scope") != Some(AUTHORIZE_SCOPE)
            || value("resource") != Some("https://api.openai.com/v1")
            || !value("redirect_uri").is_some_and(loopback_callback)
        {
            return false;
        }
        match value("client_id") {
            Some("dynamic_agent_client") => {
                value("agent_name_hint") == Some("RF Code") && value("login_hint").is_none()
            }
            Some(id) => {
                id.strip_prefix("oaiapp_").is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                }) && value("agent_name_hint").is_none()
            }
            None => false,
        }
    }
}

/// Exact loopback grammar, including a nonzero, canonical decimal explicit port.
fn loopback_callback(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once("://") else { return false };
    let Some((authority, path)) = rest.split_once('/') else { return false };
    let Some((host, port)) = authority.split_once(':') else { return false };
    scheme == "http"
        && host == "127.0.0.1"
        && path == "auth/callback"
        && port.parse::<u16>().is_ok_and(|p| p > 0 && p.to_string() == port)
}

/// Strict UTF-8 form decoding. `+` is a space, as in the URL crate's query_pairs decoder.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let text = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
            i += 3;
        } else {
            out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What the app is doing about the connection (contract §2). The wire state stays
/// `none|ready|error`; this is only the app's own work in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionTask {
    Idle,
    /// `_rf/listConnections` or `_rf/connection/capabilities` asked, not answered.
    Checking,
    /// A sign-in attempt runs (from the request until its end, cancel or failure).
    SigningIn(Provider),
    /// `_rf/setConnection` or `accounts/setActive` asked.
    Switching,
    /// `_rf/disconnect` or `accounts/signOut` asked.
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
}

impl ConnectionBlock {
    pub fn text(self) -> &'static str {
        match self {
            ConnectionBlock::NoProvider => "Connect a provider",
            ConnectionBlock::SigningIn => "Sign-in in progress",
            ConnectionBlock::Checking => "Checking connection",
            ConnectionBlock::Busy => "Connection change in progress",
            ConnectionBlock::Unavailable => "Connection unavailable",
        }
    }
}

/// The connection action a failure or result belongs to (shown next to it, never as the Status).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionAction {
    Check,
    SignIn(Provider),
    Connect(Provider),
    UseAccount,
    Rename,
    SignOut,
    Disconnect(Provider),
    Accounts,
}

/// How one connection request failed. Codes are the engine's fixed tokens; an unknown one is a
/// general error, never ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionFailure {
    Code(String),
    /// The app refused the sign-in link (not the expected ChatGPT page).
    BadSignInLink,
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
    SignInCancelled(Provider),
    /// `accounts/signOut`: shown exactly as the engine said. `local_deleted == false` is not a
    /// sign-out.
    SignedOut {
        remote_revoked: bool,
        local_deleted: bool,
    },
    Renamed,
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
pub const CHATGPT_CODES: [&str; 15] = [
    "chatgpt_signin_required",
    "chatgpt_consent_declined",
    "chatgpt_plan_disabled",
    "chatgpt_account_mismatch",
    "chatgpt_not_eligible",
    "chatgpt_usage_limit",
    "chatgpt_unavailable",
    "chatgpt_auth_expired",
    "chatgpt_client_invalid",
    "chatgpt_storage_failed",
    "chatgpt_unsupported",
    "chatgpt_login_cancelled",
    "chatgpt_login_timeout",
    "codex_unavailable",
    "codex_version_unsupported",
];

/// Lowercase letters, digits and `_`, 1..=64: the only shape a code is kept in.
pub fn is_code_token(code: &str) -> bool {
    !code.is_empty() && code.len() <= 64 && code.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

pub fn is_known_code(code: &str) -> bool {
    COMMON_CODES.contains(&code)
        || CHATGPT_CODES.contains(&code)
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

    const GOOD: &str = "https://auth.openai.com/api/accounts/authorize?client_id=dynamic_agent_client&agent_name_hint=RF%20Code&ext_agent_host_id=h_1&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback&scope=openid%20profile%20email%20offline_access%20resource.invoke%20chatgpt.tokens.use.direct&resource=https%3A%2F%2Fapi.openai.com%2Fv1&state=abcDEF-_1&nonce=n0nce&code_challenge_method=S256&code_challenge=ch4llenge";

    fn allowed(url: &str) -> bool {
        SignInUrl::new(url.to_owned()).is_allowed()
    }

    #[test]
    fn g4c_sign_in_url_accepts_the_engine_shape_only() {
        assert!(allowed(GOOD));
        let bad = [
            GOOD.replacen("https://", "http://", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com.evil.example", 1),
            GOOD.replacen("auth.openai.com", "AUTH.openai.com", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com:443", 1),
            GOOD.replacen("auth.openai.com", "user@auth.openai.com", 1),
            GOOD.replacen("auth.openai.com", "evil.example@auth.openai.com", 1),
            GOOD.replacen("/api/accounts/authorize", "/api/accounts/authorize/", 1),
            GOOD.replacen("/api/accounts/authorize", "/api/accounts/../authorize", 1),
            GOOD.replacen("/api/accounts/authorize", "/oauth/authorize", 1),
            format!("{GOOD}#frag"),
            format!("{GOOD}&code=abc"),
            format!("{GOOD}&id_token_hint=x"),
            format!("{GOOD}&state=again"),
            GOOD.replacen("response_type=code", "response_type=token", 1),
            GOOD.replacen("code_challenge_method=S256", "code_challenge_method=plain", 1),
            GOOD.replacen("http%3A%2F%2F127.0.0.1%3A1455", "http%3A%2F%2Fevil.example%3A1455", 1),
            GOOD.replacen("http%3A%2F%2F127.0.0.1%3A1455", "https%3A%2F%2F127.0.0.1%3A1455", 1),
            GOOD.replacen("&state=abcDEF-_1", "", 1),
            GOOD.replacen("state=abcDEF-_1", "state=", 1),
            GOOD.replacen("nonce=n0nce", "nonce=%ZZ", 1),
            GOOD.replacen("nonce=n0nce", "nonce=%0A", 1),
            GOOD.replacen("nonce=n0nce", "nonce=a b", 1),
            GOOD.replacen("nonce=n0nce", "nonce", 1),
            "javascript:alert(1)".to_owned(),
            String::new(),
            format!("{GOOD}&login_hint={}", "a".repeat(SIGN_IN_URL_MAX)),
        ];
        for (i, url) in bad.iter().enumerate() {
            assert!(!allowed(url), "case {i} accepted");
        }
    }

    #[test]
    fn g4c_sign_in_url_debug_hides_it() {
        let url = SignInUrl::new(GOOD.to_owned());
        assert_eq!(format!("{url:?}"), "SignInUrl(***)");
    }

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
        assert!(is_known_code("chatgpt_login_timeout"));
        assert!(is_known_code("claude_code_login_cancelled"));
        assert!(is_known_code("claude_code_not_installed"));
        assert!(!is_known_code("ready"));
        assert!(!is_known_code("claude_code_"));
        assert!(!is_known_code("claude_code_Bad"));
        assert!(!is_code_token("a b"));
        assert_eq!(ConnectionFailure::Code("mystery".into()).known_code(), None);
    }
}
