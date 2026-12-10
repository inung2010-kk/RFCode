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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    None,
    Ready,
    Error,
}
