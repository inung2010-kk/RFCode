// Contract regression: the Rust engine must answer exactly like the Bun engine it replaces.
// engine/protocol-examples/*.json are the shared contract files (also decoded by Swift S3).

use rf_engine::jsonrpc::*;
use rf_engine::server::{diag_line, Connection, Step};
use serde_json::{json, Value};

fn conn() -> Connection {
    Connection::new("9.9.9", Box::new(|_| {}))
}
fn reply(c: &mut Connection, msg: &str) -> Value {
    c.handle(msg.as_bytes()).map_or(Value::Null, |s| {
        assert!(s.ends_with('\n') && !s[..s.len() - 1].contains('\n'), "one line per message");
        serde_json::from_str(&s).unwrap()
    })
}
const INIT: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}"#;

#[test]
fn protocol_examples_replay_identically() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/protocol-examples");
    let mut n = 0;
    for entry in std::fs::read_dir(dir).expect("contract files present") {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let ex: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut c = Connection::new(ex["engineVersion"].as_str().unwrap(), Box::new(|_| {}));
        for step in ex["exchange"].as_array().unwrap() {
            assert_eq!(reply(&mut c, &step["send"].to_string()), step["expect"], "{}", path.display());
        }
        n += 1;
    }
    assert!(n >= 2, "expected the initialize and errors contract files");
}

#[test]
fn initialize_and_lifecycle() {
    let mut c = conn();
    c.register("session/new", Box::new(|_| Ok(json!({"sessionId": "s"}))));
    c.register("boom", Box::new(|_| Err(())));
    let call = |c: &mut Connection, id: i32, m: &str| {
        reply(c, &json!({"jsonrpc":"2.0","id":id,"method":m,"params":{}}).to_string())
    };
    assert_eq!(call(&mut c, 1, "session/new")["error"]["code"], NOT_INITIALIZED);
    let bad = r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1"}}"#;
    assert_eq!(reply(&mut c, bad)["error"]["code"], INVALID_PARAMS);
    let r = reply(&mut c, &INIT.replace(r#""protocolVersion":1"#, r#""protocolVersion":7"#));
    assert_eq!(r["result"]["protocolVersion"], 1, "we answer with the version we support");
    assert_eq!(r["result"]["agentInfo"], json!({"name":"rf-engine","title":"RF Code Engine","version":"9.9.9"}));
    assert_eq!(r["result"]["authMethods"], json!([]));
    assert_eq!(reply(&mut c, INIT)["error"], json!({"code": INVALID_REQUEST, "message": "Already initialized"}));
    assert_eq!(call(&mut c, 3, "session/new")["result"], json!({"sessionId": "s"}));
    assert_eq!(call(&mut c, 4, "_rf/nothing")["error"]["code"], METHOD_NOT_FOUND);
    assert_eq!(call(&mut c, 5, "boom")["error"], json!({"code": INTERNAL_ERROR, "message": "Internal error"}));
    assert_eq!(reply(&mut c, r#"{"jsonrpc":"2.0","method":"session/cancel"}"#), Value::Null);
}

#[test]
fn diag_line_replaces_control_characters_and_caps() {
    let l = diag_line("a\rb\nc\u{1b}[31md\0e\u{7f}f\u{85}g\u{2028}h\ti");
    assert_eq!(l, "rf-engine: a b c [31md e f g h i\n");
    assert_eq!(diag_line(&"x".repeat(500)).chars().count(), "rf-engine: ".len() + 200 + 1);
}

#[test]
fn route_splits_async_calls_and_cancel_from_sync_replies() {
    let mut c = conn();
    c.expose("session/prompt");
    let cancel = br#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}"#;
    let prompt = br#"{"jsonrpc":"2.0","id":7,"method":"session/prompt","params":{"sessionId":"s1"}}"#;
    // Before initialize: cancel is ignored, a call is refused like any request.
    assert_eq!(c.route(cancel), Step::Quiet);
    assert!(matches!(c.route(prompt), Step::Reply(ref t) if t.contains("-32002")));
    reply(&mut c, INIT);
    assert_eq!(c.route(cancel), Step::Cancel("s1".into()));
    let call = Step::Call { id: json!(7), method: "session/prompt".into(), params: Some(json!({"sessionId":"s1"})) };
    assert_eq!(c.route(prompt), call);
    assert_eq!(c.handle(prompt), None, "sync replay never runs async calls");
    // Cancel without a string sessionId, and other notifications, stay quiet.
    assert_eq!(c.route(br#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":1}}"#), Step::Quiet);
    assert_eq!(c.route(br#"{"jsonrpc":"2.0","method":"x","params":{"sessionId":"s1"}}"#), Step::Quiet);
    assert!(
        matches!(c.route(br#"{"jsonrpc":"2.0","id":8,"method":"nope"}"#), Step::Reply(ref t) if t.contains("-32601"))
    );
    assert_eq!(
        encode_notification("a/b", &json!({"k":"줄\n"})),
        "{\"jsonrpc\":\"2.0\",\"method\":\"a/b\",\"params\":{\"k\":\"줄\\n\"}}\n"
    );
}
