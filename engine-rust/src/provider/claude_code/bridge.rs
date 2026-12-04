//! The engine end of the session socket (ADR-0002 §2, §4). `claude` starts `rf-engine bridge-hook`
//! (PreToolUse, §4.2) and `rf-engine bridge-mcp` (permission prompt tool, §4.3); both ask here.
//! The hook only ever says `deny` or nothing: never `allow`, `ask` or `updatedInput`. Every hook call
//! is written in a ledger with the tool's name and input digest (§4.5). A `tool_result` whose call is
//! not there, or differs, is `guard_bypassed` (§4.4); an approval question must pair with an entry.
//! The key is not a secret from the user's own processes; holding it lets one write only what the
//! real call would have written anyway.

use super::{write_scope, Code};
use crate::tools::guard::shell::shell_refusal;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// One request line, either way. Tool input can be a whole file being written.
pub const MAX_REQUEST_BYTES: usize = 8 << 20;
/// A request line must arrive this soon after connecting.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// §4.3: no answer from the person in this time is a refusal.
pub const APPROVE_TIMEOUT: Duration = Duration::from_secs(600);
/// §4.3: the only refusal text Claude Code sees from the approval path.
pub const DENIED: &str = "RF Code에서 거절됨";
const MAX_ID_BYTES: usize = 256;
/// §4.4: at most this many calls wait in the ledger; past it, new hook calls are refused.
pub const MAX_LEDGER: usize = 4096;
/// §4.3: the model calling our own approval tool is always refused.
const OWN_TOOLS: &str = "mcp__rfcode__";

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Hooked,
    Asked,
}

struct Entry {
    tool: String,
    digest: [u8; 32],
    state: State,
}

/// One approval question for the app (ACP `session/request_permission`). Send `true` on `reply` to
/// allow. Dropping `reply` unanswered (the app went away) is a refusal, the same as the timeout.
pub struct Ask {
    pub tool: String,
    pub input: Value,
    pub reply: mpsc::Sender<bool>,
}

pub type Approver = Box<dyn Fn(Ask) + Send + Sync>;

struct Shared {
    key: [u8; 32],
    approver: Approver,
    approve_timeout: Duration,
    root: PathBuf,
    ledger: Mutex<HashMap<String, Entry>>,
    stop: AtomicBool,
}

/// One per `claude` session. Dropping it stops listening and removes the socket and its folder.
pub struct Bridge {
    dir: PathBuf,
    shared: Arc<Shared>,
}

/// 32 random bytes binding the bridge children to this session (§2). Passed to `claude` as hex.
pub fn new_key() -> Result<[u8; 32], Code> {
    let mut k = [0u8; 32];
    getrandom::fill(&mut k).map_err(|_| Code::Failed)?;
    Ok(k)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Bridge {
    /// `dir` must not exist; it is made 0700 and holds `b.sock`, made 0600. `root` is the session
    /// folder, `realpath`ed once now; writes must stay under it (§4.2).
    pub fn start(
        dir: &Path,
        root: &Path,
        key: [u8; 32],
        approver: Approver,
        approve_timeout: Duration,
    ) -> Result<Self, Code> {
        let root = fs::canonicalize(root).map_err(|_| Code::Failed)?;
        DirBuilder::new().mode(0o700).create(dir).map_err(|_| Code::Failed)?;
        let sock = dir.join("b.sock");
        let listener = UnixListener::bind(&sock).map_err(|_| Code::Failed)?;
        fs::set_permissions(&sock, Permissions::from_mode(0o600)).map_err(|_| Code::Failed)?;
        let ledger = Mutex::new(HashMap::new());
        let shared = Arc::new(Shared { key, approver, approve_timeout, root, ledger, stop: AtomicBool::new(false) });
        let s = shared.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if s.stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(c) = conn {
                    let s = s.clone();
                    std::thread::spawn(move || serve(&s, c));
                }
            }
        });
        Ok(Self { dir: dir.to_owned(), shared })
    }

    /// The session folder as `realpath`ed at start: `claude` runs in exactly this (#63 L2).
    pub fn root(&self) -> &Path {
        &self.shared.root
    }

    pub fn socket(&self) -> PathBuf {
        self.dir.join("b.sock")
    }

    /// §4.4, for each `tool_result`, with the name and input of its `tool_use` from the stream: did
    /// our hook see this very call? The entry is used up either way.
    pub fn check_result(&self, tool_use_id: &str, tool: &str, input: &Value) -> Result<(), Code> {
        let entry = self.shared.ledger.lock().map_err(|_| Code::GuardBypassed)?.remove(tool_use_id);
        match entry {
            Some(e) if e.tool == tool && e.digest == digest(input) => Ok(()),
            _ => Err(Code::GuardBypassed),
        }
    }

    /// §4.4: at the turn's `result`, calls still waiting are forgotten.
    pub fn end_turn(&self) {
        if let Ok(mut l) = self.shared.ledger.lock() {
            l.clear();
        }
    }
}

impl super::stream::Ledger for Bridge {
    fn check_result(&self, tool_use_id: &str, tool: &str, input: &Value) -> Result<(), Code> {
        Bridge::check_result(self, tool_use_id, tool, input)
    }

    fn end_turn(&self) {
        Bridge::end_turn(self)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(self.socket()); // wakes `accept`
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn serve(s: &Shared, mut c: UnixStream) {
    let _ = c.set_read_timeout(Some(READ_TIMEOUT));
    let mut line = Vec::new();
    let read = BufReader::new(&c).take(MAX_REQUEST_BYTES as u64 + 1).read_until(b'\n', &mut line);
    let ok = read.is_ok() && line.len() <= MAX_REQUEST_BYTES && line.ends_with(b"\n");
    // Anything wrong is an empty object, which both children treat as "block".
    let reply = ok.then(|| answer(s, &line)).flatten().unwrap_or_else(|| json!({}));
    let _ = c.write_all(format!("{reply}\n").as_bytes());
}

fn answer(s: &Shared, line: &[u8]) -> Option<Value> {
    let v: Value = serde_json::from_slice(line).ok()?;
    let key = v["key"].as_str()?;
    if !ct_eq(key.as_bytes(), hex(&s.key).as_bytes()) {
        return None;
    }
    let tool = v["tool_name"].as_str().filter(|t| plain_id(t))?;
    let input = v.get("tool_input").filter(|i| i.is_object())?;
    let refusal = guard(&s.root, tool, input);
    let deny = |why: &str| json!({ "deny": why });
    match v["kind"].as_str()? {
        "hook" => {
            let id = v["tool_use_id"].as_str().filter(|t| call_id(t))?;
            let mut l = s.ledger.lock().ok()?;
            if l.contains_key(id) {
                return Some(deny("this tool call was already checked"));
            }
            if l.len() >= MAX_LEDGER {
                return Some(deny("too many tool calls are waiting; finish this turn first"));
            }
            let entry = Entry { tool: tool.to_owned(), digest: digest(input), state: State::Hooked };
            l.insert(id.to_owned(), entry);
            Some(json!({ "deny": refusal }))
        }
        "approve" => {
            let deny = json!({"behavior": "deny", "message": DENIED});
            let id = match v.get("tool_use_id") {
                None | Some(Value::Null) => None,
                Some(i) => Some(i.as_str().filter(|t| call_id(t))?),
            };
            if refusal.is_some() || !pair(s, id, tool, input) {
                return Some(deny);
            }
            let (reply, answer) = mpsc::channel();
            (s.approver)(Ask { tool: tool.to_owned(), input: input.clone(), reply });
            let allowed = answer.recv_timeout(s.approve_timeout) == Ok(true);
            Some(if allowed { json!({"behavior": "allow", "updatedInput": input}) } else { deny })
        }
        _ => None,
    }
}

/// shell-guard (§4.2). `Some(reason)` refuses; the reason is our own sentence, for the model.
fn guard(root: &Path, tool: &str, input: &Value) -> Option<String> {
    match tool {
        "Bash" => match input["command"].as_str() {
            Some(c) => shell_refusal(c),
            None => Some("there is no command".into()),
        },
        "PowerShell" => Some("PowerShell is not available in RF Code".into()),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => write_scope::refusal(root, tool, input),
        t if t.starts_with(OWN_TOOLS) => Some("this tool is for RF Code itself".into()),
        _ => None,
    }
}

/// §4.5 rule 3: the question must be about a call our hook saw and that was not asked yet. Without
/// an id, exactly one waiting call may match. A match is asked once.
fn pair(s: &Shared, id: Option<&str>, tool: &str, input: &Value) -> bool {
    let Ok(mut l) = s.ledger.lock() else { return false };
    let d = digest(input);
    let same = |e: &Entry| e.state == State::Hooked && e.tool == tool && e.digest == d;
    let key = match id {
        Some(id) => l.get(id).filter(|e| same(e)).map(|_| id.to_owned()),
        None => {
            let mut m = l.iter().filter(|(_, e)| same(e)).map(|(k, _)| k.clone());
            m.next().filter(|_| m.next().is_none())
        }
    };
    match key.and_then(|k| l.get_mut(&k)) {
        Some(e) => {
            e.state = State::Asked;
            true
        }
        None => false,
    }
}

/// §4.5 rule 1: `toolu_` then letters, digits and `_`.
fn call_id(s: &str) -> bool {
    s.len() <= MAX_ID_BYTES
        && s.strip_prefix("toolu_")
            .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// §4.5: SHA-256 of the input with object keys in byte order and no spaces. Strings as received.
pub fn digest(v: &Value) -> [u8; 32] {
    fn put(v: &Value, out: &mut Vec<u8>) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                out.push(b'{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    out.extend(Value::from(k.as_str()).to_string().bytes());
                    out.push(b':');
                    put(&m[k], out);
                }
                out.push(b'}');
            }
            Value::Array(a) => {
                out.push(b'[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    put(x, out);
                }
                out.push(b']');
            }
            other => out.extend(other.to_string().bytes()),
        }
    }
    let mut out = Vec::new();
    put(v, &mut out);
    Sha256::digest(&out).into()
}

fn plain_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ID_BYTES && !s.chars().any(char::is_control)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
