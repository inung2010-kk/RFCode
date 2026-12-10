//! Fake engine for G2-A screenshots and manual checks. Synthetic data only: no network, no files,
//! no environment. The real `rf-engine` arrives in G2-M. Built as an example so it never ships in
//! the app binary; the dev bundle script copies it to `Contents/Helpers/rf-engine`.
//!
//! Prompt text picks the scenario: `approve` (approval card with Allow once), `noallow` (approval
//! without an allow option), `error` (prompt fails), `long` (slow stream until Stop), `crash`
//! (engine exits), anything else (short streamed answer).

#![allow(clippy::print_stdout)]

use std::io::{BufRead, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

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
    let mut engine = Fake { rx, seq: 0, next_request: 1 };
    engine.run();
}

struct Fake {
    rx: Receiver<Value>,
    seq: u64,
    next_request: u64,
}

fn send(value: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn chunk(session: &str, text: &str) {
    send(json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": session,
        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}
    }}));
}

impl Fake {
    fn run(&mut self) {
        while let Ok(message) = self.rx.recv() {
            self.handle(message);
        }
    }

    fn handle(&mut self, message: Value) {
        let id = message.get("id").cloned();
        match message.get("method").and_then(Value::as_str) {
            Some("initialize") => {
                send(json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1}}));
                self.seq += 1;
                send(json!({"jsonrpc": "2.0", "method": "_rf/connection", "params": {
                    "seq": self.seq, "kind": "byok", "state": "ready", "model": "fake-model"
                }}));
            }
            Some("session/new") => {
                send(json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "fake-session-1"}}));
            }
            Some("session/prompt") => self.prompt(id.unwrap_or(Value::Null), &message),
            _ => {}
        }
    }

    fn prompt(&mut self, id: Value, message: &Value) {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let session = params.get("sessionId").and_then(Value::as_str).unwrap_or("fake-session-1").to_owned();
        let text = params
            .get("prompt")
            .and_then(|p| p.get(0))
            .and_then(|p| p.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let finish = |reason: &str| send(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": reason}}));
        match text.as_str() {
            "error" => {
                send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": "fake provider error"}}));
            }
            "crash" => std::process::exit(3),
            "approve" | "noallow" => {
                chunk(&session, "I need to write a file first.");
                let request = self.next_request;
                self.next_request += 1;
                let mut options = vec![json!({"optionId": "reject", "name": "Deny", "kind": "reject_once"})];
                if text == "approve" {
                    options.insert(0, json!({"optionId": "allow", "name": "Allow once", "kind": "allow_once"}));
                }
                send(json!({"jsonrpc": "2.0", "id": format!("perm-{request}"), "method": "session/request_permission",
                "params": {
                    "sessionId": session,
                    "toolCall": {"toolCallId": format!("call-{request}"), "title": "Write file",
                        "target": "/tmp/rf-code-fake/notes.txt", "contentHash": "sha256:fake"},
                    "options": options
                }}));
                // Wait for the answer or a cancel.
                loop {
                    let Ok(reply) = self.rx.recv() else { return };
                    if reply.get("method").and_then(Value::as_str) == Some("session/cancel") {
                        return finish("cancelled");
                    }
                    if let Some(outcome) = reply.get("result").and_then(|r| r.get("outcome")) {
                        if outcome.get("outcome").and_then(Value::as_str) == Some("cancelled") {
                            return finish("cancelled");
                        }
                        let chosen = outcome.get("optionId").and_then(Value::as_str).unwrap_or("");
                        // Stop answers the card with a refusal, then sends session/cancel right
                        // behind it; a real agent ends that turn as cancelled.
                        if chosen != "allow"
                            && let Ok(next) = self.rx.recv_timeout(Duration::from_millis(50))
                            && next.get("method").and_then(Value::as_str) == Some("session/cancel")
                        {
                            return finish("cancelled");
                        }
                        if chosen == "allow" {
                            chunk(&session, " Done: wrote notes.txt (fake).");
                        } else {
                            chunk(&session, " Understood, I did not write the file.");
                        }
                        return finish("end_turn");
                    }
                }
            }
            "long" => {
                for n in 1.. {
                    chunk(&session, &format!("Line {n} of a long answer.\n"));
                    match self.rx.recv_timeout(Duration::from_millis(300)) {
                        Ok(m) if m.get("method").and_then(Value::as_str) == Some("session/cancel") => {
                            return finish("cancelled");
                        }
                        Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            }
            _ => {
                let answer = format!("You said “{text}”. This is a streamed answer from the fake engine.");
                for word in answer.split_inclusive(' ') {
                    chunk(&session, word);
                    match self.rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(m) if m.get("method").and_then(Value::as_str) == Some("session/cancel") => {
                            return finish("cancelled");
                        }
                        Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                finish("end_turn");
            }
        }
    }
}
