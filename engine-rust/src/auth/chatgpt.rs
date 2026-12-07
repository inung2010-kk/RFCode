//! Sign in with ChatGPT, step 1 (ADR-0003 §3.1-3.3): one authorization attempt. Fresh `state`,
//! `nonce` and PKCE verifier, the authorize URL, and the checks on the loopback callback query.
//! No network here: the listener, code exchange and ID token checks come in the next PRs.
//!
//! Nothing secret leaves through `Debug` or errors: errors are codes only (ADR-0003 §7).

use sha2::{Digest, Sha256};
use std::fmt;
use zeroize::Zeroizing;

/// The registration entry point. Never stored or used as an issued client ID (ADR-0003 T3).
pub const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
/// `agent_name_hint`, sent on first registration only (ADR-0003 §3.1, CEO to confirm).
pub const AGENT_NAME: &str = "RF Code";
pub const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const CALLBACK_PATH: &str = "/auth/callback";
/// Upper bound on any one callback value we keep (code, client ID).
pub const MAX_VALUE_BYTES: usize = 4096;

/// A value that must not be printed: `Debug` shows `***`, memory is wiped on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    /// The OS random source failed. No attempt is made.
    Random,
    /// `state` missing or not ours: answer 400 and keep waiting (ADR-0003 §3.3).
    StateMismatch,
    /// `error=access_denied` with our `state`: stop, exchange nothing.
    ConsentDeclined,
    /// Any other OAuth `error`, or a callback without a usable `code`.
    Failed,
    /// A new registration came back without an issued client ID.
    RegistrationIncomplete,
    /// The callback names a client ID other than the one this attempt is for.
    ClientMismatch,
    /// The query repeats a name, or is not valid form encoding.
    Malformed,
}

/// Who the attempt is for.
#[derive(Debug, Clone)]
pub enum Account {
    /// A new ChatGPT account: first-time dynamic registration.
    New,
    /// A registered account: its issued client ID and, if known, its email as `login_hint`.
    Returning { client_id: String, email: Option<String> },
}

/// One authorization attempt. Build a new one for every try (ADR-0003 T1).
#[derive(Debug)]
pub struct Attempt {
    account: Account,
    host_id: String,
    redirect_uri: String,
    state: Secret,
    nonce: Secret,
    verifier: Secret,
}

/// What the code exchange needs from a good callback.
#[derive(Debug)]
pub struct Callback {
    pub code: Secret,
    /// Always an issued ID, never `dynamic_agent_client`.
    pub client_id: String,
}

impl Attempt {
    /// `port`: the loopback listener's, bound before the browser opens. `host_id`: `ext_agent_host_id`.
    pub fn new(account: Account, host_id: &str, port: u16) -> Result<Self, AuthError> {
        Ok(Self {
            account,
            host_id: host_id.to_owned(),
            redirect_uri: format!("{}://127.0.0.1:{port}{CALLBACK_PATH}", "http"),
            state: random_token()?,
            nonce: random_token()?,
            verifier: random_token()?,
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn nonce(&self) -> &Secret {
        &self.nonce
    }

    pub fn verifier(&self) -> &Secret {
        &self.verifier
    }

    /// The URL the app opens in the system browser. No token is ever in it (no `id_token_hint`,
    /// ADR-0003 §3.2), but it carries `state`, so it is not logged either.
    pub fn authorize_url(&self, authorize_endpoint: &str) -> String {
        let challenge = s256(self.verifier.expose());
        let mut q: Vec<(&str, &str)> = Vec::new();
        match &self.account {
            Account::New => q.extend([("client_id", DYNAMIC_CLIENT), ("agent_name_hint", AGENT_NAME)]),
            Account::Returning { client_id, email } => {
                q.push(("client_id", client_id));
                if let Some(email) = email {
                    q.push(("login_hint", email));
                }
            }
        }
        q.extend([
            ("ext_agent_host_id", self.host_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", &self.redirect_uri),
            ("scope", SCOPE),
            ("resource", RESOURCE),
            ("state", self.state.expose()),
            ("nonce", self.nonce.expose()),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        let query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        format!("{authorize_endpoint}?{}", query.join("&"))
    }

    /// Checks the callback's query string (the part after `?`). `state` first, then `error`,
    /// then the client ID rules of the official sign-in page, then `code`.
    pub fn finish(&self, query: &str) -> Result<Callback, AuthError> {
        let pairs = decode_query(query)?;
        let get = |name: &str| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        let state = get("state").ok_or(AuthError::StateMismatch)?;
        if !ct_eq(state.as_bytes(), self.state.expose().as_bytes()) {
            return Err(AuthError::StateMismatch);
        }
        match get("error") {
            Some("access_denied") => return Err(AuthError::ConsentDeclined),
            Some(_) => return Err(AuthError::Failed),
            None => {}
        }
        let given = get("client_id").filter(|v| !v.is_empty());
        let client_id = match (&self.account, given) {
            (Account::New, Some(id)) if id != DYNAMIC_CLIENT && plain(id) => id.to_owned(),
            (Account::New, _) => return Err(AuthError::RegistrationIncomplete),
            (Account::Returning { client_id, .. }, None) => client_id.clone(),
            (Account::Returning { client_id, .. }, Some(id)) if id == client_id => id.to_owned(),
            (Account::Returning { .. }, Some(_)) => return Err(AuthError::ClientMismatch),
        };
        match get("code") {
            Some(code) if plain(code) => Ok(Callback { code: Secret(Zeroizing::new(code.to_owned())), client_id }),
            _ => Err(AuthError::Failed),
        }
    }
}

/// PKCE `S256`: base64url(SHA-256(verifier)) without padding (RFC 7636 §4.2).
pub fn s256(verifier: &str) -> String {
    b64url(&Sha256::digest(verifier.as_bytes()))
}

/// 32 random bytes as 43 base64url characters: fits `state`, `nonce` and a PKCE verifier.
fn random_token() -> Result<Secret, AuthError> {
    let mut b = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut b[..]).map_err(|_| AuthError::Random)?;
    Ok(Secret(Zeroizing::new(b64url(&b[..]))))
}

fn b64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub(crate) fn encode(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Form-decodes a query. A repeated name is refused: we never pick one of two `state`s.
fn decode_query(q: &str) -> Result<Vec<(String, String)>, AuthError> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let (k, v) = (unescape(k)?, unescape(v)?);
        if out.iter().any(|(seen, _)| *seen == k) {
            return Err(AuthError::Malformed);
        }
        out.push((k, v));
    }
    Ok(out)
}

fn unescape(s: &str) -> Result<String, AuthError> {
    let mut out = Vec::with_capacity(s.len());
    let mut it = s.bytes();
    while let Some(b) = it.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => match [it.next(), it.next()].map(|h| h.and_then(|h| (h as char).to_digit(16))) {
                [Some(hi), Some(lo)] => (hi * 16 + lo) as u8,
                _ => return Err(AuthError::Malformed),
            },
            b => b,
        });
    }
    String::from_utf8(out).map_err(|_| AuthError::Malformed)
}

/// Printable ASCII, no space, at most `MAX_VALUE_BYTES`.
fn plain(v: &str) -> bool {
    !v.is_empty() && v.len() <= MAX_VALUE_BYTES && v.bytes().all(|b| b.is_ascii_graphic())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
