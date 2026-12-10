//! G2-E wire tests over the real test engine child: session/new, text stream, permission allow/
//! deny/invalid, cancel and the simulation-only guarantee. The test engine uses the real stdio,
//! session, prompt and permission code; only `Model::open` is synthetic.

#![cfg(feature = "test-provider")]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_rf-engine-g2-test");
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Proc {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    dir: PathBuf,
    next: u64,
}

impl Proc {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "rf-engine-g2-wire-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new(BIN)
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, out, dir, next: 1 }
    }

    fn cwd(&self) -> String {
        fs::canonicalize(&self.dir).unwrap().to_string_lossy().into_owned()
    }

    fn send(&mut self, value: Value) {
        writeln!(self.stdin, "{value}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line:?}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        loop {
            let value = self.read();
            if value["id"] == json!(id) {
                return value;
            }
        }
    }

    fn init(&mut self) {
        let value = self.request("initialize", json!({"protocolVersion":1}));
        assert_eq!(value["result"]["protocolVersion"], 1);
    }

    fn new_session(&mut self) -> String {
        let value = self.request("session/new", json!({"cwd": self.cwd()}));
        value["result"]["sessionId"].as_str().unwrap().to_owned()
    }

    fn prompt(&mut self, session: &str, text: &str) -> (Vec<Value>, Value) {
        let id = self.next;
        self.next += 1;
        self.send(json!({
            "jsonrpc":"2.0","id":id,"method":"session/prompt",
            "params":{"sessionId":session,"prompt":[{"type":"text","text":text}]}
        }));
        let mut events = Vec::new();
        loop {
            let value = self.read();
            if value["id"] == json!(id) {
                return (events, value);
            }
            events.push(value);
        }
    }

    fn respond(&mut self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn texts(events: &[Value]) -> String {
    events
        .iter()
        .filter(|v| v["method"] == "session/update")
        .filter_map(|v| v["params"]["update"]["content"]["text"].as_str())
        .collect()
}

#[test]
fn session_new_is_one_slot_with_strict_cwd_validation() {
    let mut p = Proc::new("session");
    // Before initialize.
    assert_eq!(p.request("session/new", json!({"cwd": p.cwd()}))["error"]["code"], -32002);
    p.init();
    for bad in [
        json!({"cwd": "relative"}),
        json!({"cwd": format!("{}\u{0}", p.cwd())}),
        json!({"cwd": p.dir.join("missing").to_string_lossy()}),
        json!({"cwd": p.cwd(), "extra": 1}),
        json!({}),
    ] {
        assert_eq!(p.request("session/new", bad)["error"]["code"], -32602);
    }
    let id = p.new_session();
    assert!(id.starts_with("s_") && id.len() == 34, "{id}");
    assert_eq!(p.request("session/new", json!({"cwd": p.cwd()}))["error"]["code"], -32001);
    let bad_prompt =
        p.request("session/prompt", json!({"sessionId":"unknown","prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(bad_prompt["error"]["code"], -32602);
}

#[test]
fn prompt_session_id_shape_errors_are_invalid_params() {
    let mut p = Proc::new("ids");
    p.init();
    p.new_session();
    for session in [json!(""), json!("a".repeat(129)), json!("unknown")] {
        let reply =
            p.request("session/prompt", json!({"sessionId": session, "prompt":[{"type":"text","text":"[g2:stream]"}]}));
        assert_eq!(reply["error"]["code"], -32602, "{session}: {reply}");
    }
}

#[test]
fn stream_roundtrip_is_text_then_end_turn() {
    let mut p = Proc::new("stream");
    p.init();
    let session = p.new_session();
    let (events, reply) = p.prompt(&session, "[g2:stream]");
    assert_eq!(reply["result"]["stopReason"], "end_turn");
    assert_eq!(texts(&events), "Hello from G2.");
}

#[test]
fn permission_allow_is_one_request_and_executes_nothing() {
    // The synthetic args name a file; the permission path must never create it.
    let canary = PathBuf::from("/tmp/rf-g2-simulation.txt");
    let _ = fs::remove_file(&canary);
    let mut p = Proc::new("allow");
    p.init();
    let session = p.new_session();
    let id = p.next;
    p.next += 1;
    p.send(json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:permission]"}]}
    }));
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
        assert_ne!(value["id"], json!(id), "prompt ended before asking for permission");
    };
    let params = &request["params"];
    assert_eq!(params["toolCall"]["target"], "simulation-only");
    assert_eq!(params["toolCall"]["title"], "Simulated tool (no execution)");
    assert_eq!(params["toolCall"]["status"], "pending");
    assert!(params["toolCall"]["contentHash"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(params["options"][0]["kind"], "allow_once");
    assert_eq!(params["options"][1]["kind"], "reject_once");
    p.respond(&request["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let mut events = Vec::new();
    let reply = loop {
        let value = p.read();
        if value["id"] == json!(id) {
            break value;
        }
        events.push(value);
    };
    assert_eq!(reply["result"]["stopReason"], "end_turn");
    assert_eq!(texts(&events), "Simulated approval accepted; no tool executed.");
    assert!(!canary.exists());
}

#[test]
fn permission_deny_is_refusal_and_invalid_is_an_error() {
    for (label, response, want_stop, want_error) in [
        ("deny", json!({"outcome":{"outcome":"selected","optionId":"reject-once"}}), "refusal", None),
        (
            "invalid",
            json!({"outcome":{"outcome":"selected","optionId":"other"}}),
            "",
            Some("permission_invalid_response"),
        ),
        ("error", Value::Null, "", Some("permission_invalid_response")),
    ] {
        let mut p = Proc::new(label);
        p.init();
        let session = p.new_session();
        let id = p.next;
        p.next += 1;
        p.send(json!({
            "jsonrpc":"2.0","id":id,"method":"session/prompt",
            "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:permission]"}]}
        }));
        let request = loop {
            let value = p.read();
            if value["method"] == "session/request_permission" {
                break value;
            }
        };
        if label == "error" {
            p.send(json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32603}}));
        } else {
            p.respond(&request["id"], response);
        }
        let mut events = Vec::new();
        let reply = loop {
            let value = p.read();
            if value["id"] == json!(id) {
                break value;
            }
            events.push(value);
        };
        if want_stop.is_empty() {
            assert_eq!(reply["error"]["code"], -32603, "{label}");
        } else {
            assert_eq!(reply["result"]["stopReason"], want_stop, "{label}");
        }
        if let Some(code) = want_error {
            assert!(
                events.iter().any(|v| v["method"] == "_rf/error" && v["params"]["code"] == code),
                "{label}: {events:?}"
            );
        }
    }
}

#[test]
fn a_second_prompt_on_the_same_session_is_busy_then_the_next_turn_works() {
    let mut p = Proc::new("busy");
    p.init();
    let session = p.new_session();
    let first = p.next;
    p.next += 1;
    p.send(json!({
        "jsonrpc":"2.0","id":first,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:slow]"}]}
    }));
    loop {
        let value = p.read();
        if value["method"] == "session/update" {
            break;
        }
    }
    let second = p.next;
    p.next += 1;
    p.send(json!({
        "jsonrpc":"2.0","id":second,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:stream]"}]}
    }));
    loop {
        let value = p.read();
        if value["id"] == json!(second) {
            assert_eq!(value["error"]["code"], -32001);
            break;
        }
    }
    p.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    loop {
        let value = p.read();
        if value["id"] == json!(first) {
            assert_eq!(value["result"]["stopReason"], "cancelled");
            break;
        }
    }
    let next =
        p.request("session/prompt", json!({"sessionId":session,"prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(next["result"]["stopReason"], "end_turn");
}

#[test]
fn a_response_with_both_result_and_error_consumes_the_pending_permission() {
    let mut p = Proc::new("both");
    p.init();
    let session = p.new_session();
    let id = p.next;
    p.next += 1;
    p.send(json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:permission]"}]}
    }));
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    p.send(json!({"jsonrpc":"2.0","id":request["id"],"result":{},"error":{"code":-1}}));
    let mut events = Vec::new();
    let reply = loop {
        let value = p.read();
        if value["id"] == json!(id) {
            break value;
        }
        events.push(value);
    };
    assert_eq!(reply["error"]["code"], -32603);
    assert!(events.iter().any(|v| v["method"] == "_rf/error" && v["params"]["code"] == "permission_invalid_response"));
}

#[test]
fn cancel_while_a_permission_is_pending_ends_the_turn_once() {
    let mut p = Proc::new("cancel");
    p.init();
    let session = p.new_session();
    let id = p.next;
    p.next += 1;
    p.send(json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:permission]"}]}
    }));
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    p.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    let reply = loop {
        let value = p.read();
        if value["id"] == json!(id) {
            break value;
        }
    };
    assert_eq!(reply["result"]["stopReason"], "cancelled");
    // A late response for the cancelled id must not grant anything or start a second reply.
    p.respond(&request["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let next =
        p.request("session/prompt", json!({"sessionId":session,"prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(next["result"]["stopReason"], "end_turn");
}
