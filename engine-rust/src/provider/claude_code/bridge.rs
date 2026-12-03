//! The engine end of the session socket (ADR-0002 §2, §4). `claude` starts `rf-engine bridge-hook`
//! (PreToolUse, §4.2) and `rf-engine bridge-mcp` (permission prompt tool, §4.3); both ask here.
//! The hook only ever says `deny` or nothing: never `allow`, `ask` or `updatedInput`. Every hook call
//! is written in a ledger so a `tool_result` with no hook call before it is `guard_bypassed` (§4.4).

use super::{write_scope, Code};
use crate::tools::guard::shell::shell_refusal;
use serde_json::{json, Value};
use std::collections::HashSet;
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
    ledger: Mutex<HashSet<String>>,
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
        let ledger = Mutex::new(HashSet::new());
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

    pub fn socket(&self) -> PathBuf {
        self.dir.join("b.sock")
    }

    /// §4.4, for each `tool_result`: was its `tool_use_id` seen by our hook first?
    pub fn check_result(&self, tool_use_id: &str) -> Result<(), Code> {
        match self.shared.ledger.lock() {
            Ok(l) if l.contains(tool_use_id) => Ok(()),
            _ => Err(Code::GuardBypassed),
        }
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
    match v["kind"].as_str()? {
        "hook" => {
            let id = v["tool_use_id"].as_str().filter(|t| plain_id(t))?;
            s.ledger.lock().ok()?.insert(id.to_owned());
            Some(json!({ "deny": refusal }))
        }
        "approve" => {
            let deny = json!({"behavior": "deny", "message": DENIED});
            if refusal.is_some() {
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
        _ => None,
    }
}

fn plain_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ID_BYTES && !s.chars().any(char::is_control)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
