//! One connection's dispatch: a line in, the text to write (or nothing) out. Same behaviour as
//! engine/src/protocol/server.ts + acp.ts; contract files in engine/protocol-examples check both.

use crate::jsonrpc::*;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The ACP major version this engine implements.
pub const PROTOCOL_VERSION: u32 = 1;

pub type Handler = Box<dyn FnMut(Option<&Value>) -> Result<Value, ()>>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InitializeResult<'a> {
    protocol_version: u32,
    agent_capabilities: AgentCapabilities,
    agent_info: AgentInfo<'a>,
    auth_methods: [(); 0],
}

/// Capabilities report only what is built; each milestone turns its flag on when it lands.
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct AgentCapabilities {
    load_session: bool,
    prompt_capabilities: Prompt,
    mcp_capabilities: Mcp,
}
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    image: bool,
    audio: bool,
    embedded_context: bool,
}
#[derive(Serialize, Default)]
struct Mcp {
    http: bool,
    sse: bool,
}
#[derive(Serialize)]
struct AgentInfo<'a> {
    name: &'a str,
    title: &'a str,
    version: &'a str,
}

/// protocolVersion must be a non-negative integer (JSON `1.0` counts, as in JS).
fn valid_initialize(params: Option<&Value>) -> bool {
    let Some(Value::Object(p)) = params else {
        return false;
    };
    match p.get("protocolVersion").and_then(Value::as_f64) {
        Some(v) => v.fract() == 0.0 && v >= 0.0,
        None => false,
    }
}

/// What the stdio loop does with one line.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Write this now (errors, initialize, sync handlers).
    Reply(String),
    /// Run the async handler for `method` as its own task.
    Call {
        id: Value,
        method: String,
        params: Option<Value>,
    },
    /// A response to an engine request (permission). `id` and the single result/error are preserved.
    Response {
        id: Value,
        result: Result<Value, Value>,
    },
    /// A malformed message with a usable id: send the error and invalidate a matching permission.
    Invalid {
        id: Value,
        text: String,
    },
    /// `session/cancel` for this session id.
    Cancel(String),
    Quiet,
}

pub struct Connection {
    version: String,
    initialized: bool,
    methods: HashMap<String, Handler>,
    exposed: HashSet<String>,
    diag: Box<dyn FnMut(&str)>,
}

impl Connection {
    pub fn new(version: &str, diag: Box<dyn FnMut(&str)>) -> Self {
        Connection {
            version: version.into(),
            initialized: false,
            methods: HashMap::new(),
            exposed: HashSet::new(),
            diag,
        }
    }

    /// Later milestones register session/*, _rf/* here. Only reachable after initialize.
    pub fn register(&mut self, method: &str, handler: Handler) {
        assert!(method != "initialize", "initialize is built in");
        self.methods.insert(method.into(), handler);
    }

    /// Marks `method` as served by an async handler (io::Engine::register).
    pub fn expose(&mut self, method: &str) {
        assert!(method != "initialize", "initialize is built in");
        self.exposed.insert(method.into());
    }

    /// Sync-only use (contract replay): async calls are not run here.
    pub fn handle(&mut self, line: &[u8]) -> Option<String> {
        match self.route(line) {
            Step::Reply(text) | Step::Invalid { text, .. } => Some(text),
            Step::Call { .. } | Step::Response { .. } | Step::Cancel(_) | Step::Quiet => None,
        }
    }

    pub fn route(&mut self, line: &[u8]) -> Step {
        match parse_line(line) {
            Incoming::Invalid { id, code, message } => {
                let text = encode_error(&id, code, message);
                if id.is_null() {
                    Step::Reply(text)
                } else {
                    Step::Invalid { id, text }
                }
            }
            Incoming::Response { id, result } => Step::Response { id, result },
            Incoming::Notification { method, params } => {
                // Notifications never get a reply (JSON-RPC 2.0 §4.1).
                let session = params.as_ref().and_then(|p| p.get("sessionId")).and_then(Value::as_str);
                match session {
                    Some(id) if method == "session/cancel" && self.initialized => Step::Cancel(id.to_owned()),
                    _ => {
                        (self.diag)(&format!("notification ignored: {}", truncate(&method, 64)));
                        Step::Quiet
                    }
                }
            }
            Incoming::Request { id, method, params } => {
                if self.initialized && !self.methods.contains_key(&method) && self.exposed.contains(&method) {
                    return Step::Call { id, method, params };
                }
                Step::Reply(self.request(&id, &method, params.as_ref()))
            }
        }
    }

    fn request(&mut self, id: &Value, method: &str, params: Option<&Value>) -> String {
        if method == "initialize" {
            if self.initialized {
                return encode_error(id, INVALID_REQUEST, "Already initialized");
            }
            if !valid_initialize(params) {
                return encode_error(id, INVALID_PARAMS, "Invalid params");
            }
            self.initialized = true;
            let result = InitializeResult {
                protocol_version: PROTOCOL_VERSION,
                agent_capabilities: AgentCapabilities::default(),
                agent_info: AgentInfo { name: "rf-engine", title: "RF Code Engine", version: &self.version },
                auth_methods: [],
            };
            return encode_result(id, &result);
        }
        if !self.initialized {
            return encode_error(id, NOT_INITIALIZED, "Not initialized");
        }
        let Some(handler) = self.methods.get_mut(method) else {
            return encode_error(id, METHOD_NOT_FOUND, "Method not found");
        };
        match handler(params) {
            Ok(v) => encode_result(id, &v),
            Err(()) => {
                // The reason stays out of the reply: it may carry paths or provider text.
                (self.diag)(&format!("handler failed: {}", truncate(method, 64)));
                encode_error(id, INTERNAL_ERROR, "Internal error")
            }
        }
    }
}

pub fn truncate(s: &str, chars: usize) -> &str {
    s.char_indices().nth(chars).map_or(s, |(i, _)| &s[..i])
}

/// One stderr line: prefixed, message capped at 200 characters, every control character replaced.
pub fn diag_line(msg: &str) -> String {
    let clean: String = truncate(msg, 200)
        .chars()
        .map(|c| if c.is_control() || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c })
        .collect();
    format!("rf-engine: {clean}\n")
}
