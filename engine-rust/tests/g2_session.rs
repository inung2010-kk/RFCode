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
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_rf-engine-g2-test");
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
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
        Self { child, stdin: Some(stdin), out, dir, next: 1 }
    }

    fn cwd(&self) -> String {
        fs::canonicalize(&self.dir).unwrap().to_string_lossy().into_owned()
    }

    fn send(&mut self, value: Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{value}").unwrap();
        stdin.flush().unwrap();
    }

    /// One write for pipelined lines, so the reader can see both in the same read.
    fn send_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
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
fn capabilities_report_the_synthetic_fixture_policy() {
    let mut p = Proc::new("caps");
    p.init();
    let caps = p.request("_rf/connection/capabilities", json!({}));
    let rows = caps["result"]["kinds"].as_array().unwrap();
    let row = |kind: &str| rows.iter().find(|row| row["kind"] == kind).unwrap();
    for kind in ["byok", "preset"] {
        assert_eq!(row(kind)["canLogin"], false, "{kind}");
        assert_eq!(row(kind)["canChat"], true, "{kind}");
        assert_eq!(row(kind)["executionPolicy"], "fixture", "{kind}");
        assert!(row(kind).get("tools").is_none(), "{kind}");
    }
    for kind in ["claude_code", "codex_app_server"] {
        assert_eq!(row(kind)["canChat"], false, "{kind}");
        assert_eq!(row(kind)["executionPolicy"], "disabled", "{kind}");
    }
    // BUG-G4C1-3: the synthetic byok connection is ready, so the app may send.
    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(list["result"]["active"]["state"], "ready");
    assert_eq!(list["result"]["active"]["kind"], "byok");
    let bad = p.request("_rf/connection/capabilities", json!({"extra": 1}));
    assert_eq!(
        (bad["error"]["code"].as_i64(), bad["error"]["data"]["code"].as_str()),
        (Some(-32602), Some("invalid_params"))
    );
}

#[test]
fn session_new_is_repeatable_with_strict_cwd_validation() {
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
    let first = p.new_session();
    let second = p.new_session();
    assert!(first.starts_with("s_") && first.len() == 34, "{first}");
    assert!(second.starts_with("s_") && second.len() == 34, "{second}");
    assert_ne!(first, second);
    let bad_prompt =
        p.request("session/prompt", json!({"sessionId":"unknown","prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(bad_prompt["error"]["code"], -32602);
    assert_eq!(bad_prompt["error"]["data"]["code"], "session_not_found");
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

fn send_prompt(p: &mut Proc, id: u64, session: &str, text: &str) {
    p.send(json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":text}]}
    }));
}

fn update_text(value: &Value) -> Option<(&str, &str)> {
    if value["method"] != "session/update" {
        return None;
    }
    Some((
        value["params"]["sessionId"].as_str().unwrap(),
        value["params"]["update"]["content"]["text"].as_str().unwrap(),
    ))
}

#[test]
fn two_sessions_stream_without_mixing() {
    let mut p = Proc::new("multi-stream");
    p.init();
    let a = p.new_session();
    let b = p.new_session();
    let (id_a, id_b) = (p.next, p.next + 1);
    p.next += 2;
    send_prompt(&mut p, id_a, &a, "[g2:slow]");
    send_prompt(&mut p, id_b, &b, "[g2:slow]");
    let (mut chunks_a, mut chunks_b, mut replies) = (0usize, 0usize, 0usize);
    while replies < 2 {
        let value = p.read();
        if let Some((session, text)) = update_text(&value) {
            assert!(text.starts_with("slow "), "{text}");
            match session {
                s if s == a => chunks_a += 1,
                s if s == b => chunks_b += 1,
                other => panic!("unknown session in update: {other}"),
            }
        } else if value["id"] == json!(id_a) || value["id"] == json!(id_b) {
            assert_eq!(value["result"]["stopReason"], "end_turn");
            replies += 1;
        }
    }
    assert_eq!(chunks_a, 40);
    assert_eq!(chunks_b, 40);
}

#[test]
fn cancel_is_isolated_to_one_session() {
    let mut p = Proc::new("multi-cancel");
    p.init();
    let a = p.new_session();
    let b = p.new_session();
    let (id_a, id_b) = (p.next, p.next + 1);
    p.next += 2;
    send_prompt(&mut p, id_a, &a, "[g2:slow]");
    send_prompt(&mut p, id_b, &b, "[g2:slow]");
    let (mut seen_a, mut seen_b, mut chunks_b) = (false, false, 0usize);
    while !seen_a || !seen_b {
        if let Some((session, _)) = update_text(&p.read()) {
            if session == b {
                chunks_b += 1;
            }
            seen_a |= session == a;
            seen_b |= session == b;
        }
    }
    p.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":a}}));
    let (mut reply_a, mut reply_b) = (None, None);
    while reply_a.is_none() || reply_b.is_none() {
        let value = p.read();
        if let Some((session, text)) = update_text(&value) {
            assert!(text.starts_with("slow "), "{text}");
            if session == b {
                chunks_b += 1;
            } else {
                assert_eq!(session, a);
            }
        } else if value["id"] == json!(id_a) {
            reply_a = Some(value);
        } else if value["id"] == json!(id_b) {
            reply_b = Some(value);
        }
    }
    assert_eq!(reply_a.unwrap()["result"]["stopReason"], "cancelled");
    assert_eq!(reply_b.unwrap()["result"]["stopReason"], "end_turn");
    assert_eq!(chunks_b, 40);
}

#[test]
fn permission_pending_is_per_session() {
    let mut p = Proc::new("multi-permission");
    p.init();
    let a = p.new_session();
    let b = p.new_session();
    let (id_a, id_b) = (p.next, p.next + 1);
    p.next += 2;
    send_prompt(&mut p, id_a, &a, "[g2:permission]");
    let request_a = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    send_prompt(&mut p, id_b, &b, "[g2:permission]");
    let request_b = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    assert_ne!(request_a["id"], request_b["id"]);
    assert_eq!(request_a["params"]["sessionId"], json!(a));
    assert_eq!(request_b["params"]["sessionId"], json!(b));

    p.respond(&request_a["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let mut a_reply = None;
    while a_reply.is_none() {
        let value = p.read();
        if value["id"] == json!(id_a) {
            a_reply = Some(value);
        }
    }
    assert_eq!(a_reply.unwrap()["result"]["stopReason"], "end_turn");

    let listed = p.request("_rf/session/list", json!({}));
    let rows = listed["result"]["sessions"].as_array().unwrap();
    let state =
        |id: &str| rows.iter().find(|row| row["sessionId"] == id).unwrap()["state"].as_str().unwrap().to_owned();
    assert_eq!(state(&a), "idle");
    assert_eq!(state(&b), "awaiting_permission");

    p.respond(&request_b["id"], json!({"outcome":{"outcome":"selected","optionId":"reject-once"}}));
    let mut b_reply = None;
    while b_reply.is_none() {
        let value = p.read();
        if value["id"] == json!(id_b) {
            b_reply = Some(value);
        }
    }
    assert_eq!(b_reply.unwrap()["result"]["stopReason"], "refusal");
    let listed = p.request("_rf/session/list", json!({}));
    let rows = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.iter().find(|row| row["sessionId"] == json!(b)).unwrap()["state"], "idle");
}

#[test]
fn closing_one_pending_permission_does_not_touch_another_session() {
    let mut p = Proc::new("multi-close-permission");
    p.init();
    let a = p.new_session();
    let b = p.new_session();
    let (id_a, id_b) = (p.next, p.next + 1);
    p.next += 2;
    send_prompt(&mut p, id_a, &a, "[g2:permission]");
    let request_a = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    send_prompt(&mut p, id_b, &b, "[g2:permission]");
    let request_b = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    let close_id = p.next;
    p.next += 1;
    p.send(json!({"jsonrpc":"2.0","id":close_id,"method":"_rf/session/close","params":{"sessionId":a}}));
    let (mut closed, mut reply_a) = (false, None);
    while !closed || reply_a.is_none() {
        let value = p.read();
        if value["id"] == json!(close_id) {
            assert_eq!(value["result"], json!({}));
            closed = true;
        } else if value["id"] == json!(id_a) {
            reply_a = Some(value);
        }
    }
    assert_eq!(reply_a.unwrap()["result"]["stopReason"], "cancelled");
    let listed = p.request("_rf/session/list", json!({}));
    let rows = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sessionId"], json!(b));
    assert_eq!(rows[0]["state"], "awaiting_permission");

    // A's dropped request id is now ignored; B's own id still works.
    p.respond(&request_a["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    p.respond(&request_b["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let mut reply_b = None;
    while reply_b.is_none() {
        let value = p.read();
        if value["id"] == json!(id_b) {
            reply_b = Some(value);
        }
    }
    assert_eq!(reply_b.unwrap()["result"]["stopReason"], "end_turn");
    let listed = p.request("_rf/session/list", json!({}));
    assert_eq!(listed["result"]["sessions"].as_array().unwrap()[0]["state"], "idle");
}

#[test]
fn session_limit_is_thirty_two_and_the_engine_stays_healthy() {
    let mut p = Proc::new("multi-limit");
    p.init();
    let mut ids = Vec::new();
    for _ in 0..32 {
        ids.push(p.new_session());
    }
    let over = p.request("session/new", json!({"cwd": p.cwd()}));
    assert_eq!(over["error"]["code"], -32003);
    assert_eq!(over["error"]["data"]["code"], "session_limit");
    assert_eq!(p.request("_rf/session/list", json!({}))["result"]["sessions"].as_array().unwrap().len(), 32);

    p.request("_rf/session/close", json!({"sessionId": ids[0]}));
    let fresh = p.new_session();
    let reply = p.request("session/prompt", json!({"sessionId":fresh,"prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(reply["result"]["stopReason"], "end_turn");
    assert_eq!(p.request("_rf/session/list", json!({}))["result"]["sessions"].as_array().unwrap().len(), 32);
}

#[test]
fn list_and_close_contract() {
    let mut p = Proc::new("multi-list");
    p.init();
    let a = p.new_session();
    let b = p.new_session();
    let listed = p.request("_rf/session/list", json!({}));
    let rows = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["createdAt"].is_i64()));
    assert!(rows.iter().all(|row| row["state"] == "idle"));
    assert_eq!(rows[0]["sessionId"], json!(a));
    assert_eq!(rows[1]["sessionId"], json!(b));
    assert_eq!(p.request("_rf/session/list", json!({"extra":1}))["error"]["code"], -32602);

    let closed = p.request("_rf/session/close", json!({"sessionId":a}));
    assert_eq!(closed["result"], json!({}));
    let listed = p.request("_rf/session/list", json!({}));
    let rows = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sessionId"], json!(b));

    let unknown = p.request("_rf/session/close", json!({"sessionId":"s_00000000000000000000000000000000"}));
    assert_eq!(unknown["error"]["code"], -32602);
    assert_eq!(unknown["error"]["data"]["code"], "session_not_found");
}

#[test]
fn close_while_running_cancels_exactly_one_turn() {
    let mut p = Proc::new("multi-close-run");
    p.init();
    let a = p.new_session();
    let prompt_id = p.next;
    p.next += 1;
    send_prompt(&mut p, prompt_id, &a, "[g2:slow]");
    loop {
        if update_text(&p.read()).is_some() {
            break;
        }
    }
    let close_id = p.next;
    p.next += 1;
    p.send(json!({"jsonrpc":"2.0","id":close_id,"method":"_rf/session/close","params":{"sessionId":a}}));
    let (mut close_reply, mut prompt_reply, mut terminals) = (None, None, 0usize);
    while close_reply.is_none() || prompt_reply.is_none() {
        let value = p.read();
        if value["id"] == json!(close_id) {
            assert_eq!(value["result"], json!({}));
            close_reply = Some(value);
        } else if value["id"] == json!(prompt_id) {
            terminals += 1;
            prompt_reply = Some(value);
        }
    }
    assert_eq!(terminals, 1);
    assert_eq!(prompt_reply.unwrap()["result"]["stopReason"], "cancelled");
    assert!(p.request("_rf/session/list", json!({}))["result"]["sessions"].as_array().unwrap().is_empty());
    p.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":a}}));
    let next = p.new_session();
    let reply = p.request("session/prompt", json!({"sessionId":next,"prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(reply["result"]["stopReason"], "end_turn");
}

#[test]
fn close_racing_a_prompt_ends_with_one_terminal_reply() {
    let mut p = Proc::new("multi-close-race");
    p.init();
    let a = p.new_session();
    let prompt_id = p.next;
    p.next += 1;
    send_prompt(&mut p, prompt_id, &a, "[g2:slow]");
    let close_id = p.next;
    p.next += 1;
    p.send(json!({"jsonrpc":"2.0","id":close_id,"method":"_rf/session/close","params":{"sessionId":a}}));
    let (mut close_reply, mut prompt_reply, mut terminals) = (None, None, 0usize);
    while close_reply.is_none() || prompt_reply.is_none() {
        let value = p.read();
        if value["id"] == json!(close_id) {
            assert_eq!(value["result"], json!({}));
            close_reply = Some(value);
        } else if value["id"] == json!(prompt_id) {
            terminals += 1;
            prompt_reply = Some(value);
        }
    }
    assert_eq!(terminals, 1);
    let prompt_reply = prompt_reply.unwrap();
    if prompt_reply["error"].is_object() {
        assert_eq!(prompt_reply["error"]["code"], -32602);
        assert_eq!(prompt_reply["error"]["data"]["code"], "session_not_found");
    } else {
        assert_eq!(prompt_reply["result"]["stopReason"], "cancelled");
    }
    assert!(p.request("_rf/session/list", json!({}))["result"]["sessions"].as_array().unwrap().is_empty());
    let next = p.new_session();
    let reply = p.request("session/prompt", json!({"sessionId":next,"prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(reply["result"]["stopReason"], "end_turn");
}

/// G4A-M1: prompt and cancel reach the reader in one write; the cancel must not be lost when the
/// prompt task adopts its session channel after the cancel was already delivered to the call channel.
#[test]
fn pipelined_prompt_and_cancel_returns_cancelled() {
    let mut p = Proc::new("pipeline-cancel");
    p.init();
    let session = p.new_session();
    let id = p.next;
    p.next += 1;
    let prompt = json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:slow]"}]}
    })
    .to_string();
    let cancel = json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}).to_string();
    p.send_raw(format!("{prompt}\n{cancel}\n").as_bytes());
    let mut chunks = 0;
    let reply = loop {
        let value = p.read();
        if value["id"] == json!(id) {
            break value;
        }
        if update_text(&value).is_some() {
            chunks += 1;
        }
    };
    assert_eq!(reply["result"]["stopReason"], "cancelled");
    assert!(chunks < 40, "the whole slow stream ran before the cancel: {chunks}");
}

/// G4A-M1: a prompt followed by stdin EOF in the same write window is cancelled, not left to the
/// 2 s shutdown grace while the slow stream keeps producing.
#[test]
fn pipelined_prompt_and_eof_stops_before_the_shutdown_grace() {
    let mut p = Proc::new("pipeline-eof");
    p.init();
    let session = p.new_session();
    let id = p.next;
    p.next += 1;
    let prompt = json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:slow]"}]}
    })
    .to_string();
    p.send_raw(format!("{prompt}\n").as_bytes());
    p.close_stdin();
    let started = Instant::now();
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if p.out.read_line(&mut line).unwrap() == 0 {
            break;
        }
        lines.push(line);
    }
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(1500), "shutdown waited for the slow stream: {elapsed:?}");
    let reply = lines
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value["id"] == json!(id))
        .expect("a prompt terminal reply before EOF");
    assert_eq!(reply["result"]["stopReason"], "cancelled");
}
