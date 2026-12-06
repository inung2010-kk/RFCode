//! ADR-0002 T4 (recorded stream replay), §3.4 start checks and the stream side of T8. The
//! recording below is synthetic (shapes from the headless docs); no real Claude Code was run.

use rf_engine::provider::claude_code::stream::{Decoder, Event as Ev, Ledger, MAX_CARD_BYTES, MAX_LINE_BYTES};
use rf_engine::provider::claude_code::Code;
use rf_engine::provider::Delta;
use serde_json::{json, Value};
use std::sync::Arc;

const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";

fn init(mode: &str, status: &str) -> String {
    format!(
        r#"{{"type":"system","subtype":"init","session_id":"{SID}","model":"claude-test","permissionMode":"{mode}","mcp_servers":[{{"name":"other","status":"connected"}},{{"name":"rfcode","status":"{status}"}}],"capabilities":{{}}}}"#
    )
}

/// Every call was seen by our hook; `claude_code_ledger.rs` tests the check itself.
struct Seen;

impl Ledger for Seen {
    fn check_result(&self, _: &str, _: &str, _: &Value) -> Result<(), Code> {
        Ok(())
    }
    fn end_turn(&self) {}
}

fn run(lines: &[&str]) -> Result<Vec<Ev>, Code> {
    let mut d = Decoder::new(SID, Arc::new(Seen));
    let mut out = Vec::new();
    for l in lines {
        out.extend(d.line(l.as_bytes())?);
    }
    Ok(out)
}

fn text(t: &str) -> Ev {
    Ev::Delta(Delta::Text(t.into()))
}

#[test]
fn replay_text_tools_retry_result_and_unknown_types() {
    let i = init("default", "connected");
    let rec = [
        i.as_str(),
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}}"#,
        r#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello"},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}},{"type":"tool_use","id":"toolu_2","name":"Read","input":{}}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}]}}"#,
        r#"{"type":"stream_event","parent_tool_use_id":"toolu_9","event":{"delta":{"type":"text_delta","text":"sub"}}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_2","content":"no","is_error":true}]}}"#,
        r#"{"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"error_status":529,"error":"overloaded"}"#,
        r#"{"type":"system","subtype":"permission_denied","tool_name":"Write"}"#,
        r#"{"type":"brand_new_type","text":"must not leak"}"#,
        r#"{"type":"system","subtype":"compact_boundary"}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"Hello","usage":{"input_tokens":12,"output_tokens":3,"cache_read_input_tokens":99}}"#,
    ];
    let want = vec![
        Ev::Started { model: "claude-test".into() },
        text("Hel"),
        text("lo"),
        Ev::Tool { id: "toolu_1".into(), name: "Bash".into(), input: r#"{"command":"ls"}"#.into() },
        Ev::Work(json!({"id": "toolu_1", "kind": "run", "state": "running", "command": "ls"})),
        Ev::Tool { id: "toolu_2".into(), name: "Read".into(), input: "{}".into() },
        Ev::Work(json!({"id": "toolu_2", "kind": "read", "state": "running"})),
        Ev::ToolResult { id: "toolu_1".into(), is_error: false, text: "a\nb".into() },
        Ev::Work(json!({"id": "toolu_1", "kind": "run", "state": "done", "command": "ls"})),
        Ev::ToolResult { id: "toolu_2".into(), is_error: true, text: "no".into() },
        Ev::Work(json!({"id": "toolu_2", "kind": "read", "state": "failed"})),
        Ev::Retry { attempt: 2, code: Some(Code::RateLimit) },
        Ev::Denied,
        Ev::Delta(Delta::Usage { input: 12, output: 3 }),
        Ev::Delta(Delta::Finish("stop".into())),
        Ev::TurnEnd,
    ];
    assert_eq!(run(&rec).unwrap(), want);
}

#[test]
fn start_checks_come_first_and_hold_on_every_init() {
    let ok = init("default", "connected");
    let hi = r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hi"}}}"#;
    assert_eq!(run(&[hi]).unwrap_err(), Code::Failed, "text before init");
    assert_eq!(run(&[r#"{"type":"result","is_error":false}"#]).unwrap_err(), Code::Failed);
    // Unknown types before init are dropped, not fatal.
    assert_eq!(run(&[r#"{"type":"keep_alive"}"#, &ok, hi]).unwrap().len(), 2);
    for mode in ["acceptEdits", "bypassPermissions", "plan", "dontAsk", "auto", "Default"] {
        assert_eq!(run(&[&init(mode, "connected")]).unwrap_err(), Code::UnsafeMode, "{mode}");
    }
    let no_mode = ok.replace(r#""permissionMode":"default","#, "");
    assert_eq!(run(&[&no_mode]).unwrap_err(), Code::UnsafeMode);
    for st in ["failed", "pending", "needs-auth"] {
        assert_eq!(run(&[&init("default", st)]).unwrap_err(), Code::BridgeUnavailable, "{st}");
    }
    let renamed = ok.replace(r#""rfcode""#, r#""rfcode2""#);
    assert_eq!(run(&[&renamed]).unwrap_err(), Code::BridgeUnavailable);
    // Another session's init is never ours.
    assert_eq!(run(&[&ok.replace(SID, "00000000-0000-4000-8000-000000000000")]).unwrap_err(), Code::Failed);
    // A later init that loosens the mode stops the session.
    assert_eq!(run(&[&ok, hi, &init("bypassPermissions", "connected")]).unwrap_err(), Code::UnsafeMode);
}

#[test]
fn retry_categories_and_the_final_error() {
    let ok = init("default", "connected");
    let retry = |e: &str| format!(r#"{{"type":"system","subtype":"api_retry","attempt":1,"error":"{e}"}}"#);
    let fail = r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#;
    let cases = [
        ("rate_limit", Some(Code::RateLimit)),
        ("overloaded", Some(Code::RateLimit)),
        ("authentication_failed", Some(Code::SigninRequired)),
        ("oauth_org_not_allowed", Some(Code::SigninRequired)),
        ("billing_error", Some(Code::AccountIssue)),
        ("account_on_hold", Some(Code::AccountIssue)),
        ("server_error", None),
        ("Authentication_Failed", None),
    ];
    for (e, code) in cases {
        let out = run(&[&ok, &retry(e), fail]).unwrap();
        assert_eq!(out[1], Ev::Retry { attempt: 1, code }, "{e}");
        let want = code.unwrap_or(Code::Failed).code();
        assert_eq!(out[2], Ev::Delta(Delta::Error { code: Some(want.into()) }), "{e}");
    }
    // A later retry that is not a category clears the earlier one; a success clears it too.
    let out = run(&[&ok, &retry("billing_error"), &retry("server_error"), fail]).unwrap();
    assert_eq!(out[3], Ev::Delta(Delta::Error { code: Some("claude_code_failed".into()) }));
    let done = r#"{"type":"result","is_error":false}"#;
    let out = run(&[&ok, &retry("billing_error"), done, fail]).unwrap();
    assert_eq!(out[4], Ev::Delta(Delta::Error { code: Some("claude_code_failed".into()) }));
    // No `is_error` at all is a failure, not a success.
    assert_eq!(
        run(&[&ok, r#"{"type":"result"}"#]).unwrap()[1],
        Ev::Delta(Delta::Error { code: Some("claude_code_failed".into()) })
    );
}

#[test]
fn the_clis_own_words_never_come_out() {
    // T8: error text, a key-shaped string and a path in every field we do not pass on.
    let secret = "sk-ant-api03-FAKE-NOT-A-KEY /Users/someone/.claude/.credentials.json";
    let ok = init("default", "connected");
    let lines = [
        ok.clone(),
        format!(r#"{{"type":"system","subtype":"api_retry","attempt":1,"error":"{secret}","message":"{secret}"}}"#),
        format!(r#"{{"type":"system","subtype":"permission_denied","reason":"{secret}"}}"#),
        format!(r#"{{"type":"mystery","text":"{secret}"}}"#),
        format!(r#"{{"type":"result","is_error":true,"result":"{secret}","errors":["{secret}"]}}"#),
    ];
    let out = run(&lines.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    let all = format!("{out:?}");
    assert!(!all.contains("sk-ant") && !all.contains("/Users") && !all.contains(".claude"), "{all}");
    assert_eq!(Code::GuardBypassed.code(), "guard_bypassed");
}

#[test]
fn limits_and_bad_lines() {
    let ok = init("default", "connected");
    // Cards are cut on a character boundary; ids and names are bounded and plain.
    let big = "가".repeat(MAX_CARD_BYTES);
    let tr = format!(
        r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t","content":"{big}"}}]}}}}"#
    );
    let use_t = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{}}]}}"#;
    let Ev::ToolResult { text, .. } = &run(&[&ok, use_t, &tr]).unwrap()[3] else { panic!() };
    assert!(text.len() <= MAX_CARD_BYTES && text.len() > MAX_CARD_BYTES - 3 && text.chars().all(|c| c == '가'));
    let tool = |id: &str, name: &str| {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}]}}}}"#
        )
    };
    assert!(run(&[&ok, &tool(&"i".repeat(256), "Bash")]).is_ok());
    for (id, name) in [("i".repeat(257), "Bash".to_owned()), ("t".into(), String::new()), ("t".into(), "a\\nb".into())]
    {
        assert_eq!(run(&[&ok, &tool(&id, &name)]).unwrap_err(), Code::Failed, "{id:.9} {name}");
    }
    let no_id = r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#;
    assert_eq!(run(&[&ok, no_id]).unwrap_err(), Code::Failed);
    let bad_text = r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":7}}}"#;
    for bad in ["", "not json", "[]", r#"{"subtype":"init"}"#, bad_text] {
        assert_eq!(run(&[&ok, bad]).unwrap_err(), Code::Failed, "{bad}");
    }
    let mut d = Decoder::new(SID, Arc::new(Seen));
    d.line(ok.as_bytes()).unwrap();
    let long = format!(r#"{{"type":"x","p":"{}"}}"#, "a".repeat(MAX_LINE_BYTES));
    assert_eq!(d.line(long.as_bytes()).unwrap_err(), Code::Failed);
}
