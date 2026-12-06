//! ADR-0002 §4.4 on the stream path (GUARD3 #57 L1): each `tool_result` is checked against the
//! ledger with its own `tool_use`'s name and full input, and the turn's `result` ends the turn.
#![cfg(unix)]

#[allow(dead_code)]
mod fake_claude;

use fake_claude::{dir, hook_req, raw};
use rf_engine::provider::claude_code::bridge::{hex, new_key, Bridge, APPROVE_TIMEOUT};
use rf_engine::provider::claude_code::stream::{Decoder, Event as Ev, Ledger, MAX_CARD_BYTES, MAX_OPEN_CALLS};
use rf_engine::provider::claude_code::Code;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";

fn init() -> String {
    format!(
        r#"{{"type":"system","subtype":"init","session_id":"{SID}","model":"m","permissionMode":"default","mcp_servers":[{{"name":"rfcode","status":"connected"}}]}}"#
    )
}

fn tool_use(id: &str, name: &str, input: &Value) -> String {
    json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
        .to_string()
}

fn tool_result(id: &str) -> String {
    json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
        .to_string()
}

const RESULT: &str = r#"{"type":"result","is_error":false}"#;

/// Records what the decoder asks; says no for the ids in `no`.
#[derive(Default)]
struct Log {
    no: Vec<&'static str>,
    seen: Mutex<Vec<String>>,
}

impl Ledger for Log {
    fn check_result(&self, id: &str, tool: &str, input: &Value) -> Result<(), Code> {
        self.seen.lock().unwrap().push(format!("{id} {tool} {}", input.to_string().len()));
        if self.no.contains(&id) {
            Err(Code::GuardBypassed)
        } else {
            Ok(())
        }
    }
    fn end_turn(&self) {
        self.seen.lock().unwrap().push("end".into());
    }
}

fn decoder(log: &Arc<Log>) -> Decoder {
    let mut d = Decoder::new(SID, log.clone());
    d.line(init().as_bytes()).unwrap();
    d
}

#[test]
fn each_result_is_checked_with_its_own_call_and_full_input() {
    let log = Arc::new(Log { no: vec!["toolu_no"], ..Default::default() });
    let mut d = decoder(&log);
    let big = json!({ "content": "a".repeat(MAX_CARD_BYTES * 2) });
    d.line(tool_use("toolu_a", "Write", &big).as_bytes()).unwrap();
    let out = d.line(tool_result("toolu_a").as_bytes()).unwrap();
    assert!(matches!(&out[..], [Ev::ToolResult { id, .. }, Ev::Work(_)] if id == "toolu_a"));
    let full = big.to_string().len();
    assert!(full > MAX_CARD_BYTES);
    d.line(RESULT.as_bytes()).unwrap();
    assert_eq!(*log.seen.lock().unwrap(), [format!("toolu_a Write {full}"), "end".into()]);

    let mut d = decoder(&log);
    d.line(tool_use("toolu_no", "Bash", &json!({})).as_bytes()).unwrap();
    assert_eq!(d.line(tool_result("toolu_no").as_bytes()).unwrap_err(), Code::GuardBypassed);
}

#[test]
fn results_without_their_call_are_bypasses() {
    let log = Arc::new(Log::default());
    let ls = json!({ "command": "ls" });
    let mut d = decoder(&log);
    assert_eq!(d.line(tool_result("toolu_x").as_bytes()).unwrap_err(), Code::GuardBypassed, "no tool_use");
    let mut d = decoder(&log);
    d.line(tool_use("toolu_a", "Bash", &ls).as_bytes()).unwrap();
    d.line(tool_result("toolu_a").as_bytes()).unwrap();
    assert_eq!(d.line(tool_result("toolu_a").as_bytes()).unwrap_err(), Code::GuardBypassed, "twice");
    let mut d = decoder(&log);
    d.line(tool_use("toolu_a", "Bash", &ls).as_bytes()).unwrap();
    assert_eq!(d.line(tool_use("toolu_a", "Bash", &ls).as_bytes()).unwrap_err(), Code::GuardBypassed, "same id");
    let mut d = decoder(&log);
    d.line(tool_use("toolu_a", "Bash", &ls).as_bytes()).unwrap();
    d.line(RESULT.as_bytes()).unwrap();
    assert_eq!(d.line(tool_result("toolu_a").as_bytes()).unwrap_err(), Code::GuardBypassed, "last turn");
    let mut d = decoder(&log);
    for i in 0..MAX_OPEN_CALLS {
        d.line(tool_use(&format!("toolu_{i}"), "Read", &json!({})).as_bytes()).unwrap();
    }
    assert_eq!(d.line(tool_use("toolu_z", "Read", &json!({})).as_bytes()).unwrap_err(), Code::GuardBypassed, "bound");
    assert!(!log.seen.lock().unwrap().iter().any(|s| s.starts_with("toolu_x")), "never asked");
}

#[test]
fn the_real_bridge_on_the_stream() {
    let key = new_key().unwrap();
    let b = Arc::new(Bridge::start(&dir("stream"), Path::new("/tmp"), key, Box::new(|_| {}), APPROVE_TIMEOUT).unwrap());
    let hook = |id: &str, tool: &str, input: &Value| raw(&b.socket(), &hex(&key), hook_req(id, tool, input));
    let ls = json!({ "command": "ls", "description": "x" });
    let mut d = Decoder::new(SID, b.clone());
    d.line(init().as_bytes()).unwrap();
    // Hooked: shown. Key order and spacing differ in the stream; the digest does not care.
    hook("toolu_a", "Bash", &ls);
    let reordered: Value = serde_json::from_str(r#"{ "description": "x", "command": "ls" }"#).unwrap();
    d.line(tool_use("toolu_a", "Bash", &reordered).as_bytes()).unwrap();
    assert!(matches!(&d.line(tool_result("toolu_a").as_bytes()).unwrap()[..], [Ev::ToolResult { .. }, Ev::Work(_)]));
    // Not hooked, other input, other tool: the session ends.
    for (id, name, input) in [
        ("toolu_b", "Bash", ls.clone()),
        ("toolu_c", "Bash", json!({"command": "rm"})),
        ("toolu_d", "Read", ls.clone()),
    ] {
        let mut d = Decoder::new(SID, b.clone());
        d.line(init().as_bytes()).unwrap();
        if id != "toolu_b" {
            hook(id, "Bash", &ls);
        }
        d.line(tool_use(id, name, &input).as_bytes()).unwrap();
        assert_eq!(d.line(tool_result(id).as_bytes()).unwrap_err(), Code::GuardBypassed, "{id}");
    }
    // `result` empties the bridge's ledger: a call hooked last turn does not pass this turn.
    hook("toolu_e", "Bash", &ls);
    d.line(RESULT.as_bytes()).unwrap();
    d.line(tool_use("toolu_e", "Bash", &ls).as_bytes()).unwrap();
    assert_eq!(d.line(tool_result("toolu_e").as_bytes()).unwrap_err(), Code::GuardBypassed);
}
