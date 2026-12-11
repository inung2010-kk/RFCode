//! Fake engine for screenshots, manual checks and measurements. Synthetic data only: no network, no
//! files, no environment. Built as an example so it never ships in the app binary; the dev bundle
//! script copies it to `Contents/Helpers/rf-engine`.
//!
//! G4-A: several sessions in one process, the FORGE2 wire (ADR 0007): `session/new` up to 32
//! (`-32003` `session_limit` past that), `_rf/session/list`, `_rf/session/close` (a running turn
//! ends `cancelled` once, a waiting approval is dropped), unknown ids `-32602` `session_not_found`,
//! one prompt per session (`-32001`). Turns in different sessions stream at the same time.
//!
//! G4-C1-R1: the connection wire v2 (Codex CLI amendment r3 §3.1) with a synthetic CLI fake only:
//! `_rf/listConnections`, `_rf/connection/capabilities` v2 (Claude Code `fixture`, Codex CLI
//! `canChat:false`/`disabled`), `_rf/setConnection`, `_rf/disconnect` (never a CLI logout),
//! `_rf/login`, `_rf/codex/status`, `_rf/codex/login/cancel`, `_rf/claude/login/cancel`. The fake
//! "Codex CLI" is one in-memory boolean: a Codex sign-in ends after [`CODEX_LOGIN`]; a Cancel
//! before that answers `{}` and then, like a CLI that already saved its sign-in, still sends a
//! late `ok:true` end the app must ignore. Claude Code sign-in ends at once. No CLI, browser,
//! HOME, Keychain or credential is touched. `_rf/setConnection` Claude Code with model
//! [`DEPRECATED_MODEL`] answers, then sends a retired `_rf/chatgpt/login/ended` notification
//! (r3 §5.3-9 scenario).
//!
//! G4-B folders: `_rf/workspace/open` binds the folder the app names and echoes its expected
//! identity back (the fake reads no file and proves nothing); `_rf/workspace/refresh` repeats the
//! last binding (`-32602` `workspace_not_bound` before one).
//!
//! Prompt text picks the scenario: `approve` (approval card with Allow once), `noallow` (approval
//! without an allow option), `error` (prompt fails), `long` (slow stream until Stop), `flood`
//! (fast 80-character lines for about a minute, for memory peaks), `crash` (engine exits),
//! anything else (short streamed answer).

#![allow(clippy::print_stdout)]

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const SESSION_MAX: usize = 32;
const FLOOD_LINES: u32 = 3000;

fn main() {
    let (tx, rx) = channel::<Value>();
    thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && tx.send(value).is_err()
            {
                break;
            }
        }
    });
    Fake {
        rx,
        seq: 0,
        next_session: 1,
        next_request: 1,
        sessions: BTreeMap::new(),
        active: Some(CLAUDE.into()),
        codex_signed_in: false,
        codex_login: None,
        next_attempt: 1,
        workspace: None,
    }
    .run();
}

struct Fake {
    rx: Receiver<Value>,
    seq: u64,
    next_session: u64,
    next_request: u64,
    /// By id; ids are zero-padded so the order is creation order.
    sessions: BTreeMap<String, Session>,
    /// The active connection kind (`None`: no provider).
    active: Option<String>,
    /// The fake Codex CLI's own sign-in (it belongs to the CLI, not to RF).
    codex_signed_in: bool,
    /// The Codex sign-in that runs: attempt id and when the fake CLI finishes it.
    codex_login: Option<(String, Instant)>,
    next_attempt: u64,
    /// The bound folder as `_rf/workspace/*` answers it (echoed, never read from disk).
    workspace: Option<Value>,
}

const CLAUDE: &str = "claude_code";
const CODEX: &str = "codex_app_server";
/// How long the fake Codex CLI sign-in takes (time to press Cancel).
const CODEX_LOGIN: Duration = Duration::from_millis(1500);
/// `_rf/setConnection` Claude Code with this model triggers the retired-notification scenario.
const DEPRECATED_MODEL: &str = "fake-deprecated-notice";

struct Session {
    created_ms: u64,
    turn: Option<Turn>,
}

struct Turn {
    prompt_id: Value,
    step: Step,
    /// When the next chunk is due (`None` while waiting for an approval answer).
    due: Option<Instant>,
}

enum Step {
    /// Words left to send (last first), then `end_turn`.
    Words(Vec<String>),
    Long(u32),
    Flood(u32),
    /// An approval card is out under this request id.
    Waiting {
        request: String,
    },
}

fn send(value: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn reply(id: &Value, result: Value) {
    send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn fail(id: &Value, code: i64, message: &str, data: Option<&str>) {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = json!({"code": data});
    }
    send(json!({"jsonrpc": "2.0", "id": id, "error": error}));
}

fn chunk(session: &str, text: &str) {
    send(json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": session,
        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}
    }}));
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn words(text: &str) -> Vec<String> {
    text.split_inclusive(' ').rev().map(str::to_owned).collect()
}

impl Fake {
    fn run(&mut self) {
        loop {
            let next = self
                .sessions
                .values()
                .filter_map(|s| s.turn.as_ref()?.due)
                .chain(self.codex_login.as_ref().map(|(_, due)| *due))
                .min();
            let message = match next {
                Some(due) => match self.rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match self.rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => return,
                },
            };
            if let Some(message) = message {
                self.handle(message);
            }
            self.tick();
        }
    }

    fn handle(&mut self, message: Value) {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let session_id = params.get("sessionId").and_then(Value::as_str).map(str::to_owned);
        match message.get("method").and_then(Value::as_str) {
            Some("initialize") => {
                reply(&id, json!({"protocolVersion": 1}));
                self.announce();
            }
            Some(method) if method.starts_with("_rf/") && self.connection(method, &id, &params) => {}
            Some("session/new") => {
                if self.sessions.len() >= SESSION_MAX {
                    return fail(&id, -32003, "Session limit reached", Some("session_limit"));
                }
                let sid = format!("s_{:032x}", self.next_session);
                self.next_session += 1;
                self.sessions.insert(sid.clone(), Session { created_ms: now_ms(), turn: None });
                reply(&id, json!({"sessionId": sid}));
            }
            Some("session/prompt") => self.prompt(id, session_id, &params),
            Some("session/cancel") => {
                if let Some(sid) = session_id {
                    self.end(&sid, "cancelled");
                }
            }
            Some("_rf/session/list") => {
                let sessions: Vec<Value> = self
                    .sessions
                    .iter()
                    .map(|(sid, s)| {
                        let state = match s.turn.as_ref().map(|t| &t.step) {
                            None => "idle",
                            Some(Step::Waiting { .. }) => "awaiting_permission",
                            Some(_) => "running",
                        };
                        json!({"sessionId": sid, "createdAt": s.created_ms, "state": state})
                    })
                    .collect();
                reply(&id, json!({"sessions": sessions}));
            }
            Some("_rf/workspace/open") => {
                let (Some(path), Some(identity)) =
                    (params.get("cwd").and_then(Value::as_str), params.get("expectedIdentity"))
                else {
                    return fail(&id, -32602, "Invalid params", None);
                };
                let workspace = json!({"path": path, "identity": identity, "branch": null});
                self.workspace = Some(workspace.clone());
                reply(&id, json!({"simulationOnly": true, "workspace": workspace}));
            }
            Some("_rf/workspace/refresh") => match self.workspace.clone() {
                Some(workspace) => reply(&id, json!({"simulationOnly": true, "workspace": workspace})),
                None => fail(&id, -32602, "Invalid params", Some("workspace_not_bound")),
            },
            Some("_rf/session/close") => {
                let Some(sid) = session_id.filter(|sid| self.sessions.contains_key(sid)) else {
                    return fail(&id, -32602, "Invalid params", Some("session_not_found"));
                };
                self.end(&sid, "cancelled");
                self.sessions.remove(&sid);
                reply(&id, json!({}));
            }
            Some(_) => {}
            // An answer to an approval card.
            None => self.answered(&id, &message),
        }
    }

    /// The active status as `_rf/connection` params.
    fn status(&self) -> Value {
        match &self.active {
            Some(kind) => json!({"seq": self.seq, "kind": kind, "state": "ready", "model": "fake-model"}),
            None => json!({"seq": self.seq, "kind": null, "state": "none"}),
        }
    }

    fn announce(&mut self) {
        self.seq += 1;
        send(json!({"jsonrpc": "2.0", "method": "_rf/connection", "params": self.status()}));
    }

    /// A connection change answers with the new status (a newer seq).
    fn answer_status(&mut self, id: &Value) {
        self.seq += 1;
        reply(id, self.status());
    }

    /// G4-C1-R1 connection methods (v2); `false` for any other `_rf/` method, so the retired
    /// `_rf/chatgpt/*` requests get no answer from here.
    fn connection(&mut self, method: &str, id: &Value, params: &Value) -> bool {
        let kind = params.get("kind").and_then(Value::as_str).unwrap_or_default().to_string();
        match method {
            "_rf/listConnections" => reply(
                id,
                json!({
                    "kinds": [
                        {"kind": CLAUDE, "label": "Claude Code", "available": true, "signedIn": true},
                        {"kind": CODEX, "label": "Codex CLI (ChatGPT)", "available": true, "signedIn": self.codex_signed_in},
                    ],
                    "active": self.status(),
                }),
            ),
            "_rf/connection/capabilities" => reply(
                id,
                json!({"version": 2, "kinds": [
                    {"kind": CLAUDE, "canLogin": true, "canChat": true, "executionPolicy": "fixture"},
                    {"kind": CODEX, "canLogin": true, "canChat": false, "executionPolicy": "disabled"},
                ]}),
            ),
            "_rf/codex/status" => {
                let method = if self.codex_signed_in { "chatgpt" } else { "none" };
                reply(id, json!({"signedIn": self.codex_signed_in, "authMethod": method}));
            }
            "_rf/setConnection" if kind == CODEX => {
                // C1 never makes Codex ready (r3 §3.1).
                let code = if self.codex_signed_in { "codex_version_unsupported" } else { "codex_signin_required" };
                fail(id, -32004, "Connection unavailable", Some(code));
            }
            "_rf/setConnection" => {
                self.active = Some(kind);
                self.answer_status(id);
                if params.pointer("/params/model").and_then(Value::as_str) == Some(DEPRECATED_MODEL) {
                    send(json!({"jsonrpc": "2.0", "method": "_rf/chatgpt/login/ended", "params": {
                        "attemptId": format!("a_{:032x}", 0), "ok": true
                    }}));
                }
            }
            "_rf/disconnect" => {
                // RF's connection only: the fake CLI keeps its sign-in.
                if self.active.as_deref() == Some(kind.as_str()) {
                    self.active = None;
                }
                self.answer_status(id);
            }
            "_rf/login" => {
                let attempt = format!("a_{:032x}", self.next_attempt);
                self.next_attempt += 1;
                reply(id, json!({"attemptId": attempt}));
                if kind == CODEX {
                    if self.codex_signed_in {
                        // Already signed in to the CLI: nothing runs, the sign-in is kept.
                        send(json!({"jsonrpc": "2.0", "method": "_rf/codex/login/ended", "params": {
                            "attemptId": attempt, "ok": true
                        }}));
                    } else {
                        self.codex_login = Some((attempt, Instant::now() + CODEX_LOGIN));
                    }
                } else {
                    send(json!({"jsonrpc": "2.0", "method": "_rf/claude/login/ended", "params": {
                        "attemptId": attempt, "ok": true
                    }}));
                }
            }
            "_rf/codex/login/cancel" => {
                reply(id, json!({}));
                let attempt = params.get("attemptId").and_then(Value::as_str);
                if let Some((current, _)) = self.codex_login.take_if(|(current, _)| Some(current.as_str()) == attempt) {
                    // The CLI had already saved its sign-in: RF cannot undo it, and the late
                    // end must not be committed by the app.
                    self.codex_signed_in = true;
                    send(json!({"jsonrpc": "2.0", "method": "_rf/codex/login/ended", "params": {
                        "attemptId": current, "ok": true
                    }}));
                }
            }
            "_rf/claude/login/cancel" => reply(id, json!({})),
            _ => return false,
        }
        true
    }

    fn prompt(&mut self, id: Value, sid: Option<String>, params: &Value) {
        let Some(sid) = sid.filter(|sid| self.sessions.contains_key(sid)) else {
            return fail(&id, -32602, "Invalid params", Some("session_not_found"));
        };
        let text = params
            .get("prompt")
            .and_then(|p| p.get(0))
            .and_then(|p| p.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if self.sessions[&sid].turn.is_some() {
            return fail(&id, -32001, "Prompt already running", None);
        }
        let step = match text.as_str() {
            "error" => return fail(&id, -32000, "fake provider error", None),
            "crash" => std::process::exit(3),
            "approve" | "noallow" => {
                chunk(&sid, "I need to write a file first.");
                let request = format!("perm-{}", self.next_request);
                let call = format!("call-{}", self.next_request);
                self.next_request += 1;
                let mut options = vec![json!({"optionId": "reject", "name": "Deny", "kind": "reject_once"})];
                if text == "approve" {
                    options.insert(0, json!({"optionId": "allow", "name": "Allow once", "kind": "allow_once"}));
                }
                send(json!({"jsonrpc": "2.0", "id": request, "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {"toolCallId": call, "title": "Write file",
                        "target": "/tmp/rf-code-fake/notes.txt", "contentHash": "sha256:fake"},
                    "options": options
                }}));
                let turn = Turn { prompt_id: id, step: Step::Waiting { request }, due: None };
                self.sessions.get_mut(&sid).expect("checked").turn = Some(turn);
                return;
            }
            "long" => Step::Long(1),
            "flood" => Step::Flood(1),
            _ => Step::Words(words(&format!("You said “{text}”. This is a streamed answer from the fake engine."))),
        };
        let turn = Turn { prompt_id: id, step, due: Some(Instant::now()) };
        self.sessions.get_mut(&sid).expect("checked").turn = Some(turn);
    }

    fn answered(&mut self, id: &Value, message: &Value) {
        let Some(id) = id.as_str() else { return };
        let found = self.sessions.iter().find(
            |(_, s)| matches!(s.turn.as_ref().map(|t| &t.step), Some(Step::Waiting { request }) if request == id),
        );
        // None: a late answer to a card dropped by close or cancel.
        let Some(sid) = found.map(|(sid, _)| sid.clone()) else { return };
        let outcome = message.get("result").and_then(|r| r.get("outcome"));
        if outcome.and_then(|o| o.get("outcome")).and_then(Value::as_str) == Some("cancelled") {
            return self.end(&sid, "cancelled");
        }
        let allowed = outcome.and_then(|o| o.get("optionId")).and_then(Value::as_str) == Some("allow");
        let text = if allowed { " Done: wrote notes.txt (fake)." } else { " Understood, I did not write the file." };
        // Stop answers the card with a refusal and sends session/cancel right behind it: the
        // 50 ms wait lets that cancel end the turn as cancelled, as a real agent does.
        let delay = if allowed { Duration::ZERO } else { Duration::from_millis(50) };
        if let Some(turn) = self.sessions.get_mut(&sid).and_then(|s| s.turn.as_mut()) {
            turn.step = Step::Words(vec![text.to_owned()]);
            turn.due = Some(Instant::now() + delay);
        }
    }

    /// Send every chunk that is due.
    fn tick(&mut self) {
        let now = Instant::now();
        if let Some((attempt, _)) = self.codex_login.take_if(|(_, due)| *due <= now) {
            self.codex_signed_in = true;
            send(json!({"jsonrpc": "2.0", "method": "_rf/codex/login/ended", "params": {
                "attemptId": attempt, "ok": true
            }}));
        }
        let mut finished = Vec::new();
        for (sid, session) in &mut self.sessions {
            let Some(turn) = session.turn.as_mut() else { continue };
            if turn.due.is_none_or(|due| due > now) {
                continue;
            }
            match &mut turn.step {
                Step::Words(rest) => match rest.pop() {
                    Some(word) => {
                        chunk(sid, &word);
                        turn.due = Some(now + Duration::from_millis(40));
                    }
                    None => finished.push(sid.clone()),
                },
                Step::Long(n) => {
                    chunk(sid, &format!("Line {n} of a long answer.\n"));
                    *n += 1;
                    turn.due = Some(now + Duration::from_millis(300));
                }
                Step::Flood(n) if *n > FLOOD_LINES => finished.push(sid.clone()),
                Step::Flood(n) => {
                    chunk(
                        sid,
                        &format!(
                            "{n:>5} lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor\n"
                        ),
                    );
                    *n += 1;
                    turn.due = Some(now + Duration::from_millis(20));
                }
                Step::Waiting { .. } => {}
            }
        }
        for sid in finished {
            self.end(&sid, "end_turn");
        }
    }

    /// Answer the session's prompt once and clear its turn (a waiting card is dropped).
    fn end(&mut self, sid: &str, reason: &str) {
        if let Some(turn) = self.sessions.get_mut(sid).and_then(|s| s.turn.take()) {
            reply(&turn.prompt_id, json!({"stopReason": reason}));
        }
    }
}
