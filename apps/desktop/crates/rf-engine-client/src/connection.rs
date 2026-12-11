//! G4-C connection wire (contract §3.1-3.2): exact request params, typed results and the three
//! notifications. Results and notifications are read strictly: duplicate keys, unknown fields,
//! wrong types, oversized or control-character strings and out-of-contract values are refused.
//! No secret has a field here; the sign-in URL stays inside [`SignInUrl`].

use std::collections::HashSet;
use std::fmt;

use rf_code_state::{
    Account, AttemptId, ConnectTarget, ConnectionState, ConnectionStatus, ExecutionPolicy, KindCapability, KindInfo,
    Provider, ReplyBody, ReplyError, SignInUrl, is_code_token, is_label,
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

/// The only keys whose values are lists (`kinds` in list/capabilities, `accounts`).
const LIST_KEYS: [&str; 2] = ["kinds", "accounts"];

/// True when every record is a JSON object (G4C1-SWIFT4-4): serde's derive would also read a
/// positional array into a struct. The root must be an object, and an array may only be the value
/// of a [`LIST_KEYS`] key, holding objects.
fn objects_only(value: &Value) -> bool {
    fn object(map: &serde_json::Map<String, Value>) -> bool {
        map.iter().all(|(key, value)| match value {
            Value::Object(inner) => object(inner),
            Value::Array(items) => {
                LIST_KEYS.contains(&key.as_str())
                    && items.iter().all(|item| item.as_object().is_some_and(object))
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

pub(crate) fn set_connection_params(target: &ConnectTarget) -> Value {
    match target {
        ConnectTarget::ClaudeCode { model } => {
            let mut params = json!({});
            if let Some(model) = model {
                params["model"] = json!(model);
            }
            json!({"kind": Provider::ClaudeCode.wire(), "params": params})
        }
        ConnectTarget::ChatGpt { local_id, model } => {
            let mut params = json!({"localId": local_id});
            if let Some(model) = model {
                params["model"] = json!(model);
            }
            json!({"kind": Provider::ChatGpt.wire(), "params": params})
        }
    }
}

pub(crate) fn login_params(provider: Provider, local_id: Option<&str>) -> Value {
    match (provider, local_id) {
        (Provider::ChatGpt, Some(local_id)) => json!({"kind": provider.wire(), "localId": local_id}),
        _ => json!({"kind": provider.wire()}),
    }
}

pub(crate) fn cancel_method(provider: Provider) -> &'static str {
    match provider {
        Provider::ClaudeCode => "_rf/claude/login/cancel",
        Provider::ChatGpt => "_rf/chatgpt/login/cancel",
    }
}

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
    account: Option<String>,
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
        let texts = opt_field(&self.model) && self.account.as_deref().is_none_or(is_label) && opt_field(&self.key_hint);
        (code_ok && kind_ok && ready_kind && texts).then_some(ConnectionStatus {
            seq: self.seq,
            kind: self.kind,
            state,
            code: self.code,
            model: self.model,
            key_hint: self.key_hint,
            account: self.account,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireAccount {
    local_id: String,
    label: String,
    email: Option<String>,
    plan_enabled: bool,
    active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireAccounts {
    accounts: Vec<WireAccount>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireSignedOut {
    remote_revoked: bool,
    local_deleted: bool,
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

/// Capabilities v1 only; `tools` or any other policy refuses the whole snapshot.
fn capabilities(result: &str) -> Option<ReplyBody> {
    let caps: WireCapabilities = strict(result)?;
    if caps.version != 1 {
        return None;
    }
    let mut kinds: Vec<KindCapability> = Vec::with_capacity(caps.kinds.len());
    for cap in caps.kinds {
        let policy = match cap.execution_policy.as_str() {
            "disabled" => ExecutionPolicy::Disabled,
            "fixture" => ExecutionPolicy::Fixture,
            "text_only" => ExecutionPolicy::TextOnly,
            _ => return None,
        };
        if !is_code_token(&cap.kind) || kinds.iter().any(|k| k.kind == cap.kind) {
            return None;
        }
        kinds.push(KindCapability { kind: cap.kind, can_login: cap.can_login, can_chat: cap.can_chat, policy });
    }
    Some(ReplyBody::Capabilities(kinds))
}

fn accounts(result: &str) -> Option<ReplyBody> {
    let list: WireAccounts = strict(result)?;
    let mut accounts: Vec<Account> = Vec::with_capacity(list.accounts.len());
    for a in list.accounts {
        let ok = field(&a.local_id) && is_label(&a.label) && opt_field(&a.email);
        if !ok || accounts.iter().any(|b| b.local_id == a.local_id) {
            return None;
        }
        accounts.push(Account {
            local_id: a.local_id,
            label: a.label,
            email: a.email,
            plan_enabled: a.plan_enabled,
            active: a.active,
        });
    }
    // At most one active account.
    (accounts.iter().filter(|a| a.active).count() <= 1).then_some(ReplyBody::Accounts(accounts))
}

/// Which connection result a pending request expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnReply {
    List,
    Capabilities,
    /// setConnection, accounts/setActive, disconnect.
    Status,
    LoginAck,
    LoginCancelled,
    Accounts,
    Renamed,
    SignedOut,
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
        ConnReply::Accounts => accounts(result),
        ConnReply::Renamed => strict::<WireEmpty>(result).map(|_| ReplyBody::AccountRenamed),
        ConnReply::SignedOut => strict::<WireSignedOut>(result)
            .map(|s| ReplyBody::SignedOut { remote_revoked: s.remote_revoked, local_deleted: s.local_deleted }),
    };
    body.ok_or(ReplyError::Remote { code: -32603, message: "invalid connection result".into() })
}

/// A refused connection request: its JSON-RPC code and its `data.code` when that is a code
/// token. The engine's message text is dropped.
pub(crate) fn error(code: i64, data_code: Option<String>) -> ReplyError {
    ReplyError::Connection { code, data: data_code.filter(|c| is_code_token(c)) }
}

// ── notifications ───────────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireOpenUrl {
    attempt_id: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireChatGptEnded {
    attempt_id: String,
    ok: bool,
    local_id: Option<String>,
    code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireClaudeEnded {
    attempt_id: String,
    ok: bool,
    code: Option<String>,
}

/// `_rf/chatgpt/openUrl {attemptId, url}`. The URL is only wrapped here; the state checks it.
pub(crate) fn open_url(params: &str) -> Option<(AttemptId, SignInUrl)> {
    let note: WireOpenUrl = strict(params)?;
    Some((AttemptId::parse(&note.attempt_id)?, SignInUrl::new(note.url)))
}

/// A login end: `ok` with no code, or a failure with exactly one code token.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LoginEnd {
    pub provider: Provider,
    pub attempt: AttemptId,
    pub ok: bool,
    pub local_id: Option<String>,
    pub code: Option<String>,
}

pub(crate) fn login_ended(provider: Provider, params: &str) -> Option<LoginEnd> {
    let (attempt, ok, local_id, code) = match provider {
        Provider::ChatGpt => {
            let note: WireChatGptEnded = strict(params)?;
            (note.attempt_id, note.ok, note.local_id, note.code)
        }
        Provider::ClaudeCode => {
            let note: WireClaudeEnded = strict(params)?;
            (note.attempt_id, note.ok, None, note.code)
        }
    };
    let code_ok = match (ok, &code) {
        (true, None) => true,
        (false, Some(code)) => is_code_token(code),
        _ => false,
    };
    if !code_ok || !opt_field(&local_id) || (!ok && local_id.is_some()) {
        return None;
    }
    Some(LoginEnd { provider, attempt: AttemptId::parse(&attempt)?, ok, local_id, code })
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
            set_connection_params(&ConnectTarget::ChatGpt { local_id: "L1".into(), model: Some("m".into()) }),
            json!({"kind": "codex_app_server", "params": {"localId": "L1", "model": "m"}})
        );
        assert_eq!(login_params(Provider::ClaudeCode, None), json!({"kind": "claude_code"}));
        assert_eq!(login_params(Provider::ClaudeCode, Some("L1")), json!({"kind": "claude_code"}));
        assert_eq!(login_params(Provider::ChatGpt, Some("L1")), json!({"kind": "codex_app_server", "localId": "L1"}));
        assert_eq!(cancel_method(Provider::ChatGpt), "_rf/chatgpt/login/cancel");
        assert_eq!(cancel_method(Provider::ClaudeCode), "_rf/claude/login/cancel");
    }

    #[test]
    fn g4c_status_is_strict() {
        let ok = status(r#"{"seq":0,"kind":"claude_code","state":"ready","model":"m","account":"Work"}"#).unwrap();
        assert_eq!(ok.seq, 0);
        assert_eq!(ok.state, ConnectionState::Ready);
        assert_eq!(ok.account.as_deref(), Some("Work"));
        assert!(status(r#"{"seq":1,"kind":null,"state":"none"}"#).is_some());
        assert!(status(r#"{"seq":1,"kind":"byok","state":"ready","keyHint":"0005"}"#).is_some());
        assert!(status(r#"{"seq":1,"kind":"claude_code","state":"error","code":"mystery_code"}"#).is_some());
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
        ] {
            assert!(status(bad).is_none(), "{bad}");
        }
        let long = format!(r#"{{"seq":1,"kind":"claude_code","state":"ready","model":"{}"}}"#, "m".repeat(257));
        assert!(status(&long).is_none());
    }

    #[test]
    fn g4c_results_are_typed_and_strict() {
        let list = r#"{"kinds":[{"kind":"claude_code","available":true,"locked":null,"label":"Claude Code"},{"kind":"codex_app_server","available":false,"locked":"release_gate","label":"ChatGPT","signedIn":false}],"active":{"seq":0,"kind":null,"state":"none"}}"#;
        match reply(ConnReply::List, list).unwrap() {
            ReplyBody::Connections { kinds, active } => {
                assert_eq!(kinds.len(), 2);
                assert_eq!(kinds[1].locked.as_deref(), Some("release_gate"));
                assert_eq!(active.state, ConnectionState::None);
            }
            other => panic!("{other:?}"),
        }
        let caps = r#"{"version":1,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":false,"executionPolicy":"disabled"},{"kind":"codex_app_server","canLogin":false,"canChat":true,"executionPolicy":"fixture"}]}"#;
        match reply(ConnReply::Capabilities, caps).unwrap() {
            ReplyBody::Capabilities(kinds) => {
                assert!(kinds[0].can_login && !kinds[0].can_chat);
                assert_eq!(kinds[1].policy, ExecutionPolicy::Fixture);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            reply(ConnReply::LoginAck, &format!(r#"{{"attemptId":"{ATTEMPT}"}}"#)),
            Ok(ReplyBody::LoginStarted { attempt: AttemptId::parse(ATTEMPT).unwrap() })
        );
        assert_eq!(reply(ConnReply::LoginCancelled, "{}"), Ok(ReplyBody::LoginCancelled));
        assert_eq!(reply(ConnReply::Renamed, "{}"), Ok(ReplyBody::AccountRenamed));
        assert_eq!(
            reply(ConnReply::SignedOut, r#"{"remoteRevoked":false,"localDeleted":true}"#),
            Ok(ReplyBody::SignedOut { remote_revoked: false, local_deleted: true })
        );
        let accounts = r#"{"accounts":[{"localId":"L1","label":"Work","email":"w@example.com","planEnabled":true,"active":true},{"localId":"L2","label":"Home","email":null,"planEnabled":false,"active":false}]}"#;
        match reply(ConnReply::Accounts, accounts).unwrap() {
            ReplyBody::Accounts(list) => {
                assert_eq!(list.len(), 2);
                assert!(list[0].active);
                assert_eq!(list[1].email, None);
            }
            other => panic!("{other:?}"),
        }
        for (kind, bad) in [
            (ConnReply::List, r#"{"kinds":[],"active":{"seq":0,"kind":null,"state":"none"},"extra":1}"#),
            (ConnReply::List, r#"{"kinds":[],"kinds":[],"active":{"seq":0,"kind":null,"state":"none"}}"#),
            (ConnReply::Capabilities, r#"{"version":2,"kinds":[]}"#),
            (
                ConnReply::Capabilities,
                r#"{"version":1,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"tools"}]}"#,
            ),
            (
                ConnReply::Capabilities,
                r#"{"version":1,"kinds":[{"kind":"claude_code","canLogin":"yes","canChat":true,"executionPolicy":"fixture"}]}"#,
            ),
            (
                ConnReply::Capabilities,
                r#"{"version":1,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"fixture"},{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"fixture"}]}"#,
            ),
            (ConnReply::LoginAck, r#"{"attemptId":"a_123"}"#),
            (ConnReply::LoginAck, r#"{}"#),
            (ConnReply::LoginCancelled, r#"{"ok":true}"#),
            (ConnReply::SignedOut, r#"{"remoteRevoked":true}"#),
            (
                ConnReply::Accounts,
                r#"{"accounts":[{"localId":"L1","label":"W","email":null,"planEnabled":true,"active":true,"token":"x"}]}"#,
            ),
            (
                ConnReply::Accounts,
                r#"{"accounts":[{"localId":"L1","label":"W","email":null,"planEnabled":true,"active":true},{"localId":"L2","label":"V","email":null,"planEnabled":true,"active":true}]}"#,
            ),
            (ConnReply::Status, r#"{"seq":1,"kind":"claude_code","state":"ready","code":"unsupported"}"#),
        ] {
            assert!(reply(kind, bad).is_err(), "{kind:?} accepted {bad}");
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
        let (attempt, url) =
            open_url(&format!(r#"{{"attemptId":"{ATTEMPT}","url":"https://auth.openai.com/x"}}"#)).unwrap();
        assert_eq!(attempt.as_str(), ATTEMPT);
        assert_eq!(format!("{url:?}"), "SignInUrl(***)");
        assert!(open_url(&format!(r#"{{"attemptId":"{ATTEMPT}","url":"u","code":"c"}}"#)).is_none());
        assert!(open_url(r#"{"attemptId":"a_1","url":"u"}"#).is_none());

        let ok = login_ended(Provider::ChatGpt, &format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"localId":"L1"}}"#));
        assert_eq!(ok.unwrap().local_id.as_deref(), Some("L1"));
        let failed = login_ended(
            Provider::ClaudeCode,
            &format!(r#"{{"attemptId":"{ATTEMPT}","ok":false,"code":"claude_code_login_timeout"}}"#),
        )
        .unwrap();
        assert_eq!(failed.code.as_deref(), Some("claude_code_login_timeout"));
        for (provider, bad) in [
            (Provider::ChatGpt, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"code":"x"}}"#)),
            (Provider::ChatGpt, format!(r#"{{"attemptId":"{ATTEMPT}","ok":false}}"#)),
            (Provider::ChatGpt, format!(r#"{{"attemptId":"{ATTEMPT}","ok":false,"code":"x","localId":"L1"}}"#)),
            (Provider::ClaudeCode, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"localId":"L1"}}"#)),
            (Provider::ClaudeCode, format!(r#"{{"attemptId":"{ATTEMPT}","ok":true,"ok":false,"code":"x"}}"#)),
            (Provider::ChatGpt, r#"{"attemptId":"A_0123456789abcdef0123456789abcdef","ok":true}"#.to_owned()),
        ] {
            assert!(login_ended(provider, &bad).is_none(), "{bad}");
        }
    }
}
