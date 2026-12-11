//! G4-C connection wire (contract §3.1-3.2): exact request params, typed results and the three
//! notifications. Results and notifications are read strictly: duplicate keys, unknown fields,
//! wrong types, oversized or control-character strings and out-of-contract values are refused.
//! Wire v2 (Codex CLI amendment r3 §3.1, C1 r8): capabilities version 2 only and
//! `_rf/codex/status`; no account, URL or local id has a field here. Codex has no in-app sign-in:
//! `_rf/login` and its cancel are Claude Code's only, and `_rf/codex/login/*` is a removed family.

use std::collections::HashSet;
use std::fmt;

use rf_code_state::{
    AttemptId, ConnectTarget, ConnectionState, ConnectionStatus, ExecutionPolicy, KindCapability, KindInfo, Provider,
    ReplyBody, ReplyError, is_code_token,
};
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Value, json};

/// Longest text field the app keeps (contract §3.1: 256 bytes).
const FIELD_MAX: usize = 256;

// ── duplicate keys ──────────────────────────────────────────────────────────────────────────

/// A JSON value walked only to prove that no object repeats a key (serde's `Value` keeps the
/// last one silently).
struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor)
    }
}

struct UniqueVisitor;

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = UniqueKeys;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON without duplicate keys")
    }

    fn visit_bool<E>(self, _: bool) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }
    fn visit_i64<E>(self, _: i64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }
    fn visit_u64<E>(self, _: u64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }
    fn visit_f64<E>(self, _: f64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }
    fn visit_str<E>(self, _: &str) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }
    fn visit_unit<E>(self) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<UniqueKeys, A::Error> {
        while seq.next_element::<UniqueKeys>()?.is_some() {}
        Ok(UniqueKeys)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<UniqueKeys, A::Error> {
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key) {
                return Err(de::Error::custom("duplicate key"));
            }
            map.next_value::<UniqueKeys>()?;
        }
        Ok(UniqueKeys)
    }
}

/// True when `text` is JSON whose objects never repeat a key.
pub(crate) fn unique_keys(text: &str) -> bool {
    serde_json::from_str::<UniqueKeys>(text).is_ok()
}

/// The only key whose values are lists (`kinds` in list/capabilities).
const LIST_KEYS: [&str; 1] = ["kinds"];

/// True when every record is a JSON object (G4C1-SWIFT4-4): serde's derive would also read a
/// positional array into a struct. The root must be an object, and an array may only be the value
/// of a [`LIST_KEYS`] key, holding objects.
fn objects_only(value: &Value) -> bool {
    fn object(map: &serde_json::Map<String, Value>) -> bool {
        map.iter().all(|(key, value)| match value {
            Value::Object(inner) => object(inner),
            Value::Array(items) => {
                LIST_KEYS.contains(&key.as_str()) && items.iter().all(|item| item.as_object().is_some_and(object))
            }
            _ => true,
        })
    }
    value.as_object().is_some_and(object)
}

/// Strict typed read: unique keys and object shapes first, then the struct (unknown fields
/// refused by the type).
fn strict<'a, T: Deserialize<'a>>(text: &'a str) -> Option<T> {
    if !unique_keys(text) || !objects_only(&serde_json::from_str(text).ok()?) {
        return None;
    }
    serde_json::from_str(text).ok()
}

fn field(text: &str) -> bool {
    !text.is_empty() && text.len() <= FIELD_MAX && !text.chars().any(char::is_control)
}

fn opt_field(text: &Option<String>) -> bool {
    text.as_deref().is_none_or(field)
}

/// A key that must be present but may be `null`.
fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

// ── request params ──────────────────────────────────────────────────────────────────────────

/// `_rf/setConnection {kind, params:{model?}}` for both kinds (no `localId`).
pub(crate) fn set_connection_params(target: &ConnectTarget) -> Value {
    let (ConnectTarget::ClaudeCode { model } | ConnectTarget::Codex { model }) = target;
    let mut params = json!({});
    if let Some(model) = model {
        params["model"] = json!(model);
    }
    json!({"kind": target.provider().wire(), "params": params})
}

/// `_rf/login {kind}` (no `localId`), Claude Code only: `None` for Codex (C1 r8, the user signs
/// the Codex CLI in with `codex login` in Terminal).
pub(crate) fn login_params(provider: Provider) -> Option<Value> {
    (provider == Provider::ClaudeCode).then(|| json!({"kind": provider.wire()}))
}

/// The attempt's own namespace, Claude Code only (C1 r8: no Codex login cancel exists).
pub(crate) fn cancel_method(provider: Provider) -> Option<&'static str> {
    (provider == Provider::ClaudeCode).then_some("_rf/claude/login/cancel")
}

/// `_rf/codex/status` takes exactly `{}`.
pub(crate) const CODEX_STATUS: &str = "_rf/codex/status";

// ── results ─────────────────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireStatus {
    seq: u64,
    /// Required key, `null` allowed (G4C1-SWIFT4-3): `deserialize_with` without `default` makes
    /// serde refuse a missing key even for an `Option`.
    #[serde(deserialize_with = "nullable")]
    kind: Option<String>,
    state: String,
    code: Option<String>,
    model: Option<String>,
    key_hint: Option<String>,
}

impl WireStatus {
    /// `none|ready|error`; a code only with error (a fixed-shape token); no oversized or control
    /// text. An unknown state is refused, never read as ready.
    fn typed(self) -> Option<ConnectionStatus> {
        let state = match self.state.as_str() {
            "none" => ConnectionState::None,
            "ready" => ConnectionState::Ready,
            "error" => ConnectionState::Error,
            _ => return None,
        };
        let code_ok = match (&state, &self.code) {
            (ConnectionState::Error, Some(code)) => is_code_token(code),
            (ConnectionState::Error, None) => true,
            (_, Some(_)) => false,
            (_, None) => true,
        };
        let kind_ok = self.kind.as_deref().is_none_or(is_code_token);
        let ready_kind = state != ConnectionState::Ready || self.kind.is_some();
        let texts = opt_field(&self.model) && opt_field(&self.key_hint);
        // r3 §3.1: a Codex status carries no account or key hint.
        let codex_clean = self.kind.as_deref() != Some(Provider::Codex.wire()) || self.key_hint.is_none();
        (code_ok && kind_ok && ready_kind && texts && codex_clean).then_some(ConnectionStatus {
            seq: self.seq,
            kind: self.kind,
            state,
            code: self.code,
            model: self.model,
            key_hint: self.key_hint,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireKind {
    kind: String,
    available: bool,
    locked: Option<String>,
    label: String,
    signed_in: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireList {
    kinds: Vec<WireKind>,
    active: WireStatus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireCapability {
    kind: String,
    can_login: bool,
    can_chat: bool,
    execution_policy: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCapabilities {
    version: u64,
    kinds: Vec<WireCapability>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireLoginAck {
    attempt_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEmpty {}

/// `_rf/codex/status` result. Both keys required, exact types.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireCodexStatus {
    signed_in: bool,
    auth_method: String,
}

/// `_rf/connection` params (strict). `None` refuses the whole notification.
pub(crate) fn status(params: &str) -> Option<ConnectionStatus> {
    strict::<WireStatus>(params)?.typed()
}

fn list(result: &str) -> Option<ReplyBody> {
    let list: WireList = strict(result)?;
    let mut kinds = Vec::with_capacity(list.kinds.len());
    for kind in list.kinds {
        let ok = is_code_token(&kind.kind) && field(&kind.label) && kind.locked.as_deref().is_none_or(is_code_token);
        if !ok || kinds.iter().any(|k: &KindInfo| k.kind == kind.kind) {
            return None;
        }
        kinds.push(KindInfo {
            kind: kind.kind,
            label: kind.label,
            available: kind.available,
            locked: kind.locked,
            signed_in: kind.signed_in,
        });
    }
    Some(ReplyBody::Connections { kinds, active: list.active.typed()? })
}

/// The wire version this app speaks (r3 §3.1).
const CAPABILITIES_VERSION: u64 = 2;

/// Capabilities v2 only. A well-formed object naming another numeric version (v1, or a newer
/// one) is the engine speaking another protocol: incompatible, never a fallback. `tools` or any
/// other unknown policy refuses the whole snapshot.
fn capabilities(result: &str) -> Option<ReplyBody> {
    if !unique_keys(result) {
        return None;
    }
    let version = serde_json::from_str::<Value>(result).ok()?.get("version")?.as_u64()?;
    if version != CAPABILITIES_VERSION {
        return Some(ReplyBody::CapabilitiesIncompatible);
    }
    let caps: WireCapabilities = strict(result)?;
    debug_assert_eq!(caps.version, CAPABILITIES_VERSION);
    let mut kinds: Vec<KindCapability> = Vec::with_capacity(caps.kinds.len());
    for cap in caps.kinds {
        let policy = match cap.execution_policy.as_str() {
            "disabled" => ExecutionPolicy::Disabled,
            "fixture" => ExecutionPolicy::Fixture,
            "text_only" => ExecutionPolicy::TextOnly,
            "codex_passthrough" => ExecutionPolicy::CodexPassthrough,
            _ => return None,
        };
        if !is_code_token(&cap.kind) || kinds.iter().any(|k| k.kind == cap.kind) {
            return None;
        }
        kinds.push(KindCapability { kind: cap.kind, can_login: cap.can_login, can_chat: cap.can_chat, policy });
    }
    Some(ReplyBody::Capabilities(kinds))
}

/// r3 §3.3-5: `signedIn ⇔ authMethod == "chatgpt"`; only true/chatgpt and false/none exist.
/// Any other object is a protocol error and never a signed-in (or signed-out) observation.
fn codex_status(result: &str) -> Option<ReplyBody> {
    let s: WireCodexStatus = strict(result)?;
    match (s.signed_in, s.auth_method.as_str()) {
        (true, "chatgpt") | (false, "none") => Some(ReplyBody::CodexStatus { signed_in: s.signed_in }),
        _ => None,
    }
}

/// Which connection result a pending request expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnReply {
    List,
    Capabilities,
    /// setConnection, disconnect.
    Status,
    LoginAck,
    LoginCancelled,
    CodexStatus,
    /// G4-C2 `_rf/codex/consent/get` and `/set`.
    Consent,
    /// G4-C2 `_rf/codex/respond` and `/dismiss`: `{key, delivery: "queued"}`.
    CodexDelivery,
}

/// A connection result, read strictly from its raw text. A malformed one is a general error for
/// that action (never a status).
pub(crate) fn reply(kind: ConnReply, result: &str) -> Result<ReplyBody, ReplyError> {
    let body = match kind {
        ConnReply::List => list(result),
        ConnReply::Capabilities => capabilities(result),
        ConnReply::Status => status(result).map(ReplyBody::ConnectionChanged),
        ConnReply::LoginAck => strict::<WireLoginAck>(result)
            .and_then(|ack| AttemptId::parse(&ack.attempt_id))
            .map(|attempt| ReplyBody::LoginStarted { attempt }),
        ConnReply::LoginCancelled => strict::<WireEmpty>(result).map(|_| ReplyBody::LoginCancelled),
        ConnReply::CodexStatus => codex_status(result),
        ConnReply::Consent => crate::codex::consent_reply(result),
        ConnReply::CodexDelivery => crate::codex::delivery_reply(result),
    };
    body.ok_or(ReplyError::Remote { code: -32603, message: "invalid connection result".into() })
}

/// A refused connection request: its JSON-RPC code and its `data.code` when that is a code
/// token. The engine's message text is dropped.
pub(crate) fn error(code: i64, data_code: Option<String>) -> ReplyError {
    ReplyError::Connection { code, data: data_code.filter(|c| is_code_token(c)) }
}

// ── notifications ───────────────────────────────────────────────────────────────────────────

/// `_rf/claude/login/ended`: a strict shape (no `localId`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireLoginEnded {
    attempt_id: String,
    ok: bool,
    code: Option<String>,
}

/// A login end: `ok` with no code, or a failure with exactly one code token.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LoginEnd {
    pub provider: Provider,
    pub attempt: AttemptId,
    pub ok: bool,
    pub code: Option<String>,
}

pub(crate) fn login_ended(provider: Provider, params: &str) -> Option<LoginEnd> {
    let note: WireLoginEnded = strict(params)?;
    let code_ok = match (note.ok, &note.code) {
        (true, None) => true,
        (false, Some(code)) => is_code_token(code),
        _ => false,
    };
    if !code_ok {
        return None;
    }
    Some(LoginEnd { provider, attempt: AttemptId::parse(&note.attempt_id)?, ok: note.ok, code: note.code })
}

/// The notification methods of this protocol version.
pub(crate) const CONNECTION: &str = "_rf/connection";
pub(crate) const CLAUDE_LOGIN_ENDED: &str = "_rf/claude/login/ended";

/// r3 §3.1: the retired `_rf/chatgpt/*` family, and C1 r8's removed `_rf/codex/login/*` (start,
/// cancel, ended). Seeing one means the engine speaks an older protocol: connection features go
/// off. Its params are never read (nothing is opened).
pub(crate) fn deprecated(method: &str) -> bool {
    method.starts_with("_rf/chatgpt/") || method.starts_with("_rf/codex/login/")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";

    #[test]
    fn g4c_duplicate_keys_are_found_at_any_depth() {
        assert!(unique_keys(r#"{"a":1,"b":{"a":2},"c":[{"a":1},{"a":2}]}"#));
        assert!(!unique_keys(r#"{"a":1,"a":2}"#));
        assert!(!unique_keys(r#"{"x":{"a":1,"a":1}}"#));
        assert!(!unique_keys(r#"[{"k":true,"k":false}]"#));
        assert!(!unique_keys(r#"{"ab":1,"ab":2}"#), "escaped keys compare decoded");
    }

    #[test]
    fn g4c_request_params_are_exact() {
        assert_eq!(
            set_connection_params(&ConnectTarget::ClaudeCode { model: None }),
            json!({"kind": "claude_code", "params": {}})
        );
        assert_eq!(
            set_connection_params(&ConnectTarget::Codex { model: Some("m".into()) }),
            json!({"kind": "codex_app_server", "params": {"model": "m"}})
        );
        assert_eq!(
            set_connection_params(&ConnectTarget::Codex { model: None }),
            json!({"kind": "codex_app_server", "params": {}})
        );
        assert_eq!(login_params(Provider::ClaudeCode), Some(json!({"kind": "claude_code"})));
        assert_eq!(cancel_method(Provider::ClaudeCode), Some("_rf/claude/login/cancel"));
        // C1 r8: no Codex login and no Codex login cancel on the wire.
        assert_eq!(login_params(Provider::Codex), None);
        assert_eq!(cancel_method(Provider::Codex), None);
        assert_eq!(CODEX_STATUS, "_rf/codex/status");
    }

    #[test]
    fn g4c_status_is_strict() {
        let ok = status(r#"{"seq":0,"kind":"claude_code","state":"ready","model":"m"}"#).unwrap();
        assert_eq!(ok.seq, 0);
        assert_eq!(ok.state, ConnectionState::Ready);
        assert!(status(r#"{"seq":1,"kind":null,"state":"none"}"#).is_some());
        assert!(status(r#"{"seq":1,"kind":"byok","state":"ready","keyHint":"0005"}"#).is_some());
        assert!(status(r#"{"seq":1,"kind":"claude_code","state":"error","code":"mystery_code"}"#).is_some());
        assert!(status(r#"{"seq":1,"kind":"codex_app_server","state":"error","code":"codex_unavailable"}"#).is_some());
        for bad in [
            r#"{"seq":1,"kind":"claude_code","state":"ready","state":"error"}"#,
            r#"{"seq":1,"kind":"claude_code","state":"connected"}"#,
            r#"{"seq":1,"kind":"claude_code","state":"ready","code":"connection_locked"}"#,
            r#"{"seq":1,"kind":"claude_code","state":"error","code":"Bad Code"}"#,
            r#"{"seq":1,"kind":"claude_code","state":"ready","token":"x"}"#,
            r#"{"seq":-1,"kind":"claude_code","state":"ready"}"#,
            r#"{"seq":"1","kind":"claude_code","state":"ready"}"#,
            r#"{"seq":1,"kind":null,"state":"ready"}"#,
            r#"{"seq":1,"kind":"claude_code","state":"ready","model":"a\u0007b"}"#,
            r#"{"kind":"claude_code","state":"ready"}"#,
            // v2: no account field at all, and no key hint for Codex.
            r#"{"seq":1,"kind":"claude_code","state":"ready","account":"Work"}"#,
            r#"{"seq":1,"kind":"codex_app_server","state":"none","keyHint":"0005"}"#,
            r#"{"seq":1,"kind":"codex_app_server","state":"none","account":null}"#,
        ] {
            assert!(status(bad).is_none(), "{bad}");
        }
        let long = format!(r#"{{"seq":1,"kind":"claude_code","state":"ready","model":"{}"}}"#, "m".repeat(257));
        assert!(status(&long).is_none());
    }

    #[test]
    fn g4c_results_are_typed_and_strict() {
        let list = r#"{"kinds":[{"kind":"claude_code","available":true,"locked":null,"label":"Claude Code"},{"kind":"codex_app_server","available":false,"locked":"release_gate","label":"Codex CLI (ChatGPT)","signedIn":false}],"active":{"seq":0,"kind":null,"state":"none"}}"#;
        match reply(ConnReply::List, list).unwrap() {
            ReplyBody::Connections { kinds, active } => {
                assert_eq!(kinds.len(), 2);
                assert_eq!(kinds[1].locked.as_deref(), Some("release_gate"));
                assert_eq!(active.state, ConnectionState::None);
            }
            other => panic!("{other:?}"),
        }
        let caps = r#"{"version":2,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":false,"executionPolicy":"disabled"},{"kind":"codex_app_server","canLogin":true,"canChat":false,"executionPolicy":"codex_passthrough"}]}"#;
        match reply(ConnReply::Capabilities, caps).unwrap() {
            ReplyBody::Capabilities(kinds) => {
                assert!(kinds[0].can_login && !kinds[0].can_chat);
                assert_eq!(kinds[1].policy, ExecutionPolicy::CodexPassthrough);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            reply(ConnReply::LoginAck, &format!(r#"{{"attemptId":"{ATTEMPT}"}}"#)),
            Ok(ReplyBody::LoginStarted { attempt: AttemptId::parse(ATTEMPT).unwrap() })
        );
        assert_eq!(reply(ConnReply::LoginCancelled, "{}"), Ok(ReplyBody::LoginCancelled));
        for (kind, bad) in [
            (ConnReply::List, r#"{"kinds":[],"active":{"seq":0,"kind":null,"state":"none"},"extra":1}"#),
            (ConnReply::List, r#"{"kinds":[],"kinds":[],"active":{"seq":0,"kind":null,"state":"none"}}"#),
            (
                ConnReply::Capabilities,
                r#"{"version":2,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"tools"}]}"#,
            ),
            (
                ConnReply::Capabilities,
                r#"{"version":2,"kinds":[{"kind":"claude_code","canLogin":"yes","canChat":true,"executionPolicy":"fixture"}]}"#,
            ),
            (
                ConnReply::Capabilities,
                r#"{"version":2,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"fixture"},{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"fixture"}]}"#,
            ),
            (ConnReply::Capabilities, r#"{"version":2,"kinds":[],"extra":1}"#),
            (ConnReply::Capabilities, r#"{"version":2,"version":1,"kinds":[]}"#),
            (ConnReply::Capabilities, r#"{"version":"2","kinds":[]}"#),
            (ConnReply::Capabilities, r#"{"kinds":[]}"#),
            (ConnReply::Capabilities, r#"[2,[]]"#),
            (ConnReply::LoginAck, r#"{"attemptId":"a_123"}"#),
            (ConnReply::LoginAck, r#"{}"#),
            (ConnReply::LoginAck, &format!(r#"{{"attemptId":"{ATTEMPT}","localId":"L1"}}"#)),
            (ConnReply::LoginCancelled, r#"{"ok":true}"#),
            (ConnReply::Status, r#"{"seq":1,"kind":"claude_code","state":"ready","code":"unsupported"}"#),
        ] {
            assert!(reply(kind, bad).is_err(), "{kind:?} accepted {bad}");
        }
    }

    #[test]
    fn g4c_other_capabilities_versions_are_incompatible_not_a_fallback() {
        for other in [
            r#"{"version":1,"kinds":[{"kind":"codex_app_server","canLogin":true,"canChat":true,"executionPolicy":"fixture"}]}"#,
            r#"{"version":3,"kinds":[]}"#,
            r#"{"version":0,"kinds":[],"futureField":true}"#,
        ] {
            assert_eq!(reply(ConnReply::Capabilities, other), Ok(ReplyBody::CapabilitiesIncompatible), "{other}");
        }
    }

    #[test]
    fn g4c_codex_status_accepts_only_the_two_consistent_objects() {
        assert_eq!(
            reply(ConnReply::CodexStatus, r#"{"signedIn":true,"authMethod":"chatgpt"}"#),
            Ok(ReplyBody::CodexStatus { signed_in: true })
        );
        assert_eq!(
            reply(ConnReply::CodexStatus, r#"{"signedIn":false,"authMethod":"none"}"#),
            Ok(ReplyBody::CodexStatus { signed_in: false })
        );
        for bad in [
            r#"{"signedIn":false,"authMethod":"chatgpt"}"#,
            r#"{"signedIn":true,"authMethod":"none"}"#,
            r#"{"signedIn":true,"authMethod":"api_key"}"#,
            r#"{"signedIn":true,"authMethod":"ChatGPT"}"#,
            r#"{"signedIn":true,"authMethod":null}"#,
            r#"{"signedIn":null,"authMethod":"none"}"#,
            r#"{"signedIn":true}"#,
            r#"{"authMethod":"chatgpt"}"#,
            r#"{"signedIn":"true","authMethod":"chatgpt"}"#,
            r#"{"signedIn":true,"authMethod":"chatgpt","email":"x@example.com"}"#,
            r#"{"signedIn":true,"signedIn":false,"authMethod":"none"}"#,
            r#"[true,"chatgpt"]"#,
            r#"{}"#,
            "null",
        ] {
            assert!(reply(ConnReply::CodexStatus, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn g4c_errors_keep_code_tokens_only() {
        assert_eq!(
            error(-32004, Some("connection_locked".into())),
            ReplyError::Connection { code: -32004, data: Some("connection_locked".into()) }
        );
        assert_eq!(error(-32004, Some("Bad code!".into())), ReplyError::Connection { code: -32004, data: None });
        assert_eq!(error(-32601, None), ReplyError::Connection { code: -32601, data: None });
    }

    #[test]
    fn g4c_notifications_are_strict() {
        let ok = login_ended(Provider::ClaudeCode, &format!(r#"{{"attemptId":"{ATTEMPT}","ok":true}}"#)).unwrap();
        assert!(ok.ok && ok.code.is_none());
        let failed = login_ended(
            Provider::ClaudeCode,
            &format!(r#"{{"attemptId":"{ATTEMPT}","ok":false,"code":"claude_code_login_timeout"}}"#),
        )
        .unwrap();
        assert_eq!(failed.code.as_deref(), Some("claude_code_login_timeout"));
        for (provider, bad) in [
            (Provider::Codex, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"code":"x"}}"#)),
            (Provider::Codex, format!(r#"{{"attemptId":"{ATTEMPT}","ok":false}}"#)),
            (Provider::Codex, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"localId":"L1"}}"#)),
            (Provider::Codex, format!(r#"{{"attemptId":"{ATTEMPT}","ok":false,"code":"x","localId":"L1"}}"#)),
            (Provider::Codex, format!(r#"{{"attemptId":"{ATTEMPT}","ok":false,"code":"Bad Code"}}"#)),
            (Provider::Codex, format!(r#"{{"attemptId":"{ATTEMPT}","ok":null}}"#)),
            (Provider::Codex, format!(r#"["{ATTEMPT}",true]"#)),
            (Provider::ClaudeCode, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"localId":"L1"}}"#)),
            (Provider::ClaudeCode, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"ok":false,"code":"x"}}"#)),
            (Provider::Codex, r#"{"attemptId":"A_0123456789abcdef0123456789abcdef","ok":true}"#.to_owned()),
        ] {
            assert!(login_ended(provider, &bad).is_none(), "{bad}");
        }
        assert!(deprecated("_rf/chatgpt/openUrl"));
        assert!(deprecated("_rf/chatgpt/login/ended"));
        for removed in ["_rf/codex/login/ended", "_rf/codex/login/cancel", "_rf/codex/login/x"] {
            assert!(deprecated(removed), "{removed}");
        }
        assert!(!deprecated("_rf/codex/status"));
        assert!(!deprecated("_rf/claude/login/ended"));
        assert!(!deprecated("_rf/connection"));
    }
}
