//! G2 simulation-only permission pending table (ARCH G2-E §3.2, G4-A). At most one request is
//! pending per session (up to 32 sessions); ids are `p_<decimal>` and are never reused. The table
//! only routes a JSON-RPC response to the waiting prompt task; it never executes a tool.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

/// Same 600 s as the existing Claude bridge; unit tests inject a shorter wait.
pub const PERMISSION_TIMEOUT: Duration = Duration::from_secs(600);
/// A process may issue at most this many approval requests.
pub const MAX_PERMISSION_REQUESTS: u64 = 4096;
/// The request line, excluding LF, must stay under this (ARCH §3.1).
pub const MAX_PERMISSION_LINE_BYTES: usize = 16 * 1024;
/// The synthetic tool arguments object must stay under this (ARCH §3.1).
pub const MAX_SYNTHETIC_ARGS_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    /// The app selected the provided allow_once option; the prompt may send the simulated message.
    Allowed,
    /// reject_once or an explicit cancelled outcome.
    Denied,
    /// The turn/session was cancelled while waiting.
    Cancelled,
    /// No response within the deadline.
    Timeout,
    /// JSON-RPC error, malformed outcome, or an option id not offered.
    Invalid,
    /// The local table refused a new request (one pending, the process limit, or a request line
    /// over `MAX_PERMISSION_LINE_BYTES`). This is not an app response error.
    Unavailable,
}

pub enum PermissionReply {
    Result(Value),
    Error(Value),
}

/// The table cannot accept a new request (one pending or the process limit is reached).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermissionUnavailable;

pub struct PendingPermission {
    pub id: String,
    pub options: Vec<(String, String)>,
    pub reply: oneshot::Receiver<PermissionReply>,
}

/// Validate the exact `{outcome:{outcome:"selected",optionId:"..."}}` / `cancelled` shape.
pub fn decide(options: &[(String, String)], reply: PermissionReply) -> PermissionDecision {
    let PermissionReply::Result(value) = reply else {
        return PermissionDecision::Invalid;
    };
    let Some(object) = value.as_object() else { return PermissionDecision::Invalid };
    if object.len() != 1 {
        return PermissionDecision::Invalid;
    }
    let Some(outcome) = object.get("outcome").and_then(Value::as_object) else {
        return PermissionDecision::Invalid;
    };
    match outcome.get("outcome").and_then(Value::as_str) {
        Some("cancelled") if outcome.len() == 1 => PermissionDecision::Denied,
        Some("selected") if outcome.len() == 2 => {
            let Some(option_id) = outcome.get("optionId").and_then(Value::as_str) else {
                return PermissionDecision::Invalid;
            };
            match options.iter().find(|(id, _)| id == option_id) {
                Some((_, kind)) if kind == "allow_once" => PermissionDecision::Allowed,
                Some((_, kind)) if kind == "reject_once" => PermissionDecision::Denied,
                _ => PermissionDecision::Invalid,
            }
        }
        _ => PermissionDecision::Invalid,
    }
}

struct Pending {
    session: String,
    turn: u64,
    call: String,
    hash: String,
    options: Vec<(String, String)>,
    deadline: Instant,
    reply: oneshot::Sender<PermissionReply>,
}

#[derive(Default)]
struct Inner {
    next: u64,
    issued: u64,
    /// G4-A: one pending per session, keyed by the globally unique `p_<n>` id.
    pending: HashMap<String, Pending>,
}

/// The process-wide pending table. `Rc<RefCell<_>>` is enough: the engine runs one LocalSet task at
/// a time, and the reader only calls `deliver` synchronously.
pub struct PermissionState {
    inner: RefCell<Inner>,
}

impl PermissionState {
    pub fn new() -> Rc<Self> {
        Rc::new(Self { inner: RefCell::new(Inner::default()) })
    }

    pub fn begin(
        &self,
        session: &str,
        turn: u64,
        call_id: &str,
        hash: String,
        options: &[(&str, &str)],
        deadline: Instant,
    ) -> Result<PendingPermission, PermissionUnavailable> {
        let mut inner = self.inner.borrow_mut();
        if inner.pending.values().any(|pending| pending.session == session) || inner.issued >= MAX_PERMISSION_REQUESTS {
            return Err(PermissionUnavailable);
        }
        let id = format!("p_{}", inner.next);
        let next = inner.next.checked_add(1).ok_or(PermissionUnavailable)?;
        inner.next = next;
        inner.issued += 1;
        let options = options.iter().map(|(id, kind)| ((*id).to_owned(), (*kind).to_owned())).collect::<Vec<_>>();
        let (tx, rx) = oneshot::channel();
        inner.pending.insert(
            id.clone(),
            Pending {
                session: session.to_owned(),
                turn,
                call: call_id.to_owned(),
                hash,
                options: options.clone(),
                deadline,
                reply: tx,
            },
        );
        Ok(PendingPermission { id, options, reply: rx })
    }

    /// Route one response. Unknown, duplicate, expired and wrong-type ids are ignored and never
    /// consume another pending request.
    pub fn deliver(&self, id: &Value, result: Result<Value, Value>) -> bool {
        let Some(id) = id.as_str() else { return false };
        let mut inner = self.inner.borrow_mut();
        let Some(pending) = inner.pending.remove(id) else { return false };
        // G2E-H1: a late allow after the deadline is never delivered; the slot is already dropped.
        if Instant::now() >= pending.deadline {
            return false;
        }
        // Keep the binding visible in the table: a response only matches the id, and the session,
        // turn, call, hash, options and deadline are the values the prompt task registered for it.
        let _binding =
            (&pending.session, pending.turn, &pending.call, &pending.hash, &pending.options, pending.deadline);
        let reply = match result {
            Ok(value) => PermissionReply::Result(value),
            Err(error) => PermissionReply::Error(error),
        };
        let _ = pending.reply.send(reply);
        true
    }

    /// A malformed response with this id consumes the matching waiter as an invalid reply.
    pub fn invalidate(&self, id: &Value) -> bool {
        self.deliver(id, Err(json!({"invalid": true})))
    }

    pub fn cancel(&self, id: &str) {
        self.inner.borrow_mut().pending.remove(id);
    }

    /// G4-A: close or cancel of one session drops only that session's waiter.
    pub fn cancel_session(&self, session: &str) {
        self.inner.borrow_mut().pending.retain(|_, pending| pending.session != session);
    }

    /// Shutdown/EOF: drop any waiter; its prompt task also sees the cancel token.
    pub fn cancel_all(&self) {
        self.inner.borrow_mut().pending.clear();
    }

    #[cfg(test)]
    pub fn pending_count(&self) -> usize {
        self.inner.borrow().pending.len()
    }

    #[cfg(test)]
    pub fn issued(&self) -> u64 {
        self.inner.borrow().issued
    }
}

/// `sha256:<64 lowercase hex>` over the synthetic args object, using the bridge's canonical rule:
/// object keys sorted by UTF-8 bytes, no whitespace, strings/numbers as serde renders them.
pub fn digest_hex(value: &Value) -> String {
    fn put(value: &Value, out: &mut Vec<u8>) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                out.push(b'{');
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    out.extend(Value::from(key.as_str()).to_string().bytes());
                    out.push(b':');
                    put(&map[key], out);
                }
                out.push(b'}');
            }
            Value::Array(items) => {
                out.push(b'[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    put(item, out);
                }
                out.push(b']');
            }
            other => out.extend(other.to_string().bytes()),
        }
    }
    let mut bytes = Vec::new();
    put(value, &mut bytes);
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("sha256:{hex}")
}

/// The fixed request params for one synthetic call. Debug/test builds only (G2E-L2): release
/// must not carry the synthetic wording even if LTO settings change.
#[cfg(any(test, feature = "test-provider"))]
pub fn request_params_at(session: &str, call_id: &str, target: &str, title: &str, hash: String) -> Value {
    json!({
        "sessionId": session,
        "toolCall": {
            "toolCallId": call_id,
            "title": title,
            "target": target,
            "contentHash": hash,
            "status": "pending"
        },
        "options": [
            {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "reject-once", "name": "Deny", "kind": "reject_once"}
        ]
    })
}

/// The G2-E simulation card (target `simulation-only`, hash over the synthetic args).
#[cfg(any(test, feature = "test-provider"))]
pub fn request_params(session: &str, call_id: &str, args: &Value) -> Value {
    request_params_at(session, call_id, "simulation-only", "Simulated tool (no execution)", digest_hex(args))
}

/// The option ids/kind pairs the prompt offers to the app.
pub const OPTIONS: [(&str, &str); 2] = [("allow-once", "allow_once"), ("reject-once", "reject_once")];

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(state: &PermissionState, session: &str, turn: u64, call: &str) -> PendingPermission {
        state.begin(session, turn, call, String::new(), &OPTIONS, Instant::now() + PERMISSION_TIMEOUT).unwrap()
    }

    fn decision(reply: PermissionReply) -> PermissionDecision {
        let pending = begin(&PermissionState::new(), "s", 1, "c");
        decide(&pending.options, reply)
    }

    #[test]
    fn accepts_only_the_exact_selected_or_cancelled_shape() {
        assert_eq!(
            decision(PermissionReply::Result(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}))),
            PermissionDecision::Allowed
        );
        assert_eq!(
            decision(PermissionReply::Result(json!({"outcome":{"outcome":"selected","optionId":"reject-once"}}))),
            PermissionDecision::Denied
        );
        assert_eq!(
            decision(PermissionReply::Result(json!({"outcome":{"outcome":"cancelled"}}))),
            PermissionDecision::Denied
        );
        for bad in [
            json!({"outcome":{"outcome":"selected"}}),
            json!({"outcome":{"outcome":"selected","optionId":"other"}}),
            json!({"outcome":{"outcome":"selected","optionId":"allow-once"},"extra":1}),
            json!({"outcome":{"outcome":"cancelled","optionId":"allow-once"}}),
            json!({"outcome":"selected"}),
            json!({"outcome":{"outcome":"selected","optionId":"allow-once"},"x":true}),
        ] {
            assert_eq!(decision(PermissionReply::Result(bad)), PermissionDecision::Invalid);
        }
        assert_eq!(decision(PermissionReply::Error(json!({"code":-1}))), PermissionDecision::Invalid);
    }

    #[test]
    fn a_duplicate_or_unknown_id_does_not_consume_the_pending_request() {
        let state = PermissionState::new();
        let pending = begin(&state, "s", 1, "c");
        assert!(!state.deliver(&json!("p_999"), Ok(json!({}))));
        assert!(!state.deliver(&json!(1), Ok(json!({}))));
        assert_eq!(state.pending_count(), 1);
        assert!(state.deliver(&json!(pending.id), Ok(json!({"outcome":{"outcome":"cancelled"}}))));
        assert_eq!(state.pending_count(), 0);
    }

    #[test]
    fn only_one_permission_can_be_pending() {
        let state = PermissionState::new();
        let pending = begin(&state, "s", 1, "c");
        assert!(matches!(
            state.begin("s", 1, "c2", String::new(), &OPTIONS, Instant::now() + PERMISSION_TIMEOUT),
            Err(PermissionUnavailable)
        ));
        state.cancel(&pending.id);
        assert!(state.begin("s", 2, "c3", String::new(), &OPTIONS, Instant::now() + PERMISSION_TIMEOUT).is_ok());
    }

    #[test]
    fn sessions_have_independent_pending_slots() {
        let state = PermissionState::new();
        let a = begin(&state, "a", 1, "c");
        let b = begin(&state, "b", 1, "c");
        assert_eq!(state.pending_count(), 2);
        assert!(state.deliver(&json!(a.id), Ok(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}))));
        assert_eq!(state.pending_count(), 1);
        assert!(state.deliver(&json!(b.id), Ok(json!({"outcome":{"outcome":"selected","optionId":"reject-once"}}))));
        assert_eq!(state.pending_count(), 0);
    }

    #[test]
    fn cancel_session_does_not_touch_another_session() {
        let state = PermissionState::new();
        let a = begin(&state, "a", 1, "c");
        let b = begin(&state, "b", 1, "c");
        state.cancel_session("a");
        assert_eq!(state.pending_count(), 1);
        assert!(!state.deliver(&json!(a.id), Ok(json!({}))));
        assert!(state.deliver(&json!(b.id), Ok(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}))));
    }

    #[test]
    fn an_expired_pending_does_not_consume_another_session() {
        let state = PermissionState::new();
        let a = state.begin("a", 1, "c", String::new(), &OPTIONS, Instant::now() + Duration::from_millis(5)).unwrap();
        let b = begin(&state, "b", 1, "c");
        std::thread::sleep(Duration::from_millis(15));
        assert!(!state.deliver(&json!(a.id), Ok(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}))));
        assert_eq!(state.pending_count(), 1);
        assert!(state.deliver(&json!(b.id), Ok(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}))));
    }

    #[test]
    fn an_expired_pending_refuses_delivery_and_clears_the_slot() {
        let state = PermissionState::new();
        let pending =
            state.begin("s", 1, "c", String::new(), &OPTIONS, Instant::now() + Duration::from_millis(5)).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        assert!(
            !state.deliver(&json!(pending.id), Ok(json!({"outcome":{"outcome":"selected","optionId":"allow-once"}})))
        );
        assert_eq!(state.pending_count(), 0);
    }

    #[test]
    fn the_process_request_limit_refuses_new_requests() {
        let state = PermissionState::new();
        for turn in 0..MAX_PERMISSION_REQUESTS {
            let pending =
                state.begin("s", turn, "c", String::new(), &OPTIONS, Instant::now() + PERMISSION_TIMEOUT).unwrap();
            state.cancel(&pending.id);
        }
        assert!(matches!(
            state.begin("s", 0, "c", String::new(), &OPTIONS, Instant::now() + PERMISSION_TIMEOUT),
            Err(PermissionUnavailable)
        ));
    }

    #[test]
    fn digest_is_canonical_and_lowercase() {
        let a = json!({"b": 1, "a": {"z": "x", "y": [true, null]}});
        let b = json!({"a": {"y": [true, null], "z": "x"}, "b": 1});
        assert_eq!(digest_hex(&a), digest_hex(&b));
        assert!(digest_hex(&a).starts_with("sha256:"));
        assert_eq!(digest_hex(&a).len(), 7 + 64);
        assert!(digest_hex(&a)[7..].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }
}
