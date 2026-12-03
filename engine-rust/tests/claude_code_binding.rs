//! ADR-0002 T7b: binding (§4.4, §4.5). A fake client holding the key talks to the session socket
//! directly, as any process of the same user could. It can only write what the real call would.
#![cfg(unix)]

#[allow(dead_code)]
mod fake_claude;

use fake_claude::{dir, hook_req, raw};
use rf_engine::provider::claude_code::bridge::{digest, hex, new_key, Approver, Bridge, MAX_LEDGER};
use rf_engine::provider::claude_code::Code;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A bridge whose person always says yes, counting the questions.
fn yes(name: &str) -> (Bridge, String, Arc<AtomicUsize>) {
    let key = new_key().unwrap();
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let f: Approver = Box::new(move |a| {
        c.fetch_add(1, Ordering::SeqCst);
        let _ = a.reply.send(true);
    });
    (Bridge::start(&dir(name), Path::new("/tmp"), key, f, Duration::from_secs(5)).unwrap(), hex(&key), n)
}

fn approve(b: &Bridge, key: &str, id: Option<&str>, tool: &str, input: &Value) -> String {
    let mut req = json!({"kind": "approve", "tool_name": tool, "tool_input": input});
    if let Some(id) = id {
        req["tool_use_id"] = id.into();
    }
    raw(&b.socket(), key, req)["behavior"].as_str().unwrap_or("none").to_owned()
}

#[test]
fn an_entry_is_written_once_and_must_match_the_real_call() {
    let (b, k, _) = yes("rewrite");
    let ls = json!({"command": "ls"});
    let rm = json!({"command": "rm -rf build"});
    assert_eq!(raw(&b.socket(), &k, hook_req("toolu_a", "Bash", &ls)), json!({"deny": null}));
    let again = raw(&b.socket(), &k, hook_req("toolu_a", "Bash", &rm));
    assert_eq!(again["deny"], "this tool call was already checked");
    // The first entry stands: the real call with `rm` does not match it.
    assert_eq!(b.check_result("toolu_a", "Bash", &rm), Err(Code::GuardBypassed));
    for (id, tool, input) in [("toolu_b", "Bash", &rm), ("toolu_c", "Read", &ls)] {
        raw(&b.socket(), &k, hook_req(id, "Bash", &ls));
        assert_eq!(b.check_result(id, tool, input), Err(Code::GuardBypassed), "{id}");
    }
    raw(&b.socket(), &k, hook_req("toolu_d", "Bash", &ls));
    assert_eq!(b.check_result("toolu_d", "Bash", &json!({ "command": "ls" })), Ok(()));
}

#[test]
fn digest_sorts_keys_and_keeps_strings_as_received() {
    let a: Value = serde_json::from_str(r#"{"b":1,"a":{"y":[1,"x"],"x":null}}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{ "a" : { "x":null, "y":[1, "x"] }, "b" : 1 }"#).unwrap();
    assert_eq!(digest(&a), digest(&b));
    assert_ne!(digest(&json!({"p": "caf\u{e9}"})), digest(&json!({"p": "cafe\u{301}"})));
    assert_ne!(digest(&json!({"a": [1, 2]})), digest(&json!({"a": [2, 1]})));
    assert_ne!(digest(&json!({"a": "1"})), digest(&json!({"a": 1})));
}

#[test]
fn approval_needs_a_waiting_hooked_call_and_is_asked_once() {
    let (b, k, asked) = yes("pair");
    let w = json!({"file_path": "/tmp/rfb-a.txt", "content": "x"});
    assert_eq!(approve(&b, &k, Some("toolu_none"), "Write", &w), "deny");
    assert_eq!(approve(&b, &k, None, "Write", &w), "deny");
    assert_eq!(asked.load(Ordering::SeqCst), 0, "no pair, no question");
    raw(&b.socket(), &k, hook_req("toolu_w1", "Write", &w));
    assert_eq!(approve(&b, &k, Some("toolu_w1"), "Write", &json!({"file_path": "/tmp/rfb-b.txt"})), "deny");
    assert_eq!(approve(&b, &k, Some("toolu_w1"), "Edit", &w), "deny");
    assert_eq!(approve(&b, &k, Some("bad id"), "Write", &w), "none", "empty reply: the child denies");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(approve(&b, &k, Some("toolu_w1"), "Write", &w), "allow");
    assert_eq!(approve(&b, &k, Some("toolu_w1"), "Write", &w), "deny", "asked once");
    assert_eq!(approve(&b, &k, None, "Write", &w), "deny", "already asked");
    // Without an id, exactly one waiting call may match.
    raw(&b.socket(), &k, hook_req("toolu_w2", "Write", &w));
    assert_eq!(approve(&b, &k, None, "Write", &w), "allow");
    raw(&b.socket(), &k, hook_req("toolu_w3", "Write", &w));
    raw(&b.socket(), &k, hook_req("toolu_w4", "Write", &w));
    assert_eq!(approve(&b, &k, None, "Write", &w), "deny", "two match");
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    // Asked calls still pass the §4.4 check once.
    assert_eq!(b.check_result("toolu_w1", "Write", &w), Ok(()));
}

#[test]
fn the_model_calling_our_own_tool_is_refused() {
    let (b, k, asked) = yes("own");
    let args = json!({"tool_name": "Bash", "input": {"command": "rm -rf /"}});
    let r = raw(&b.socket(), &k, hook_req("toolu_m", "mcp__rfcode__approve", &args));
    assert_eq!(r["deny"], "this tool is for RF Code itself");
    assert_eq!(approve(&b, &k, Some("toolu_m"), "mcp__rfcode__approve", &args), "deny");
    assert_eq!(approve(&b, &k, None, "mcp__rfcode__other", &json!({})), "deny");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[test]
fn the_ledger_is_capped_and_cleared_at_turn_end() {
    let (b, k, _) = yes("cap");
    let ls = json!({"command": "ls"});
    for i in 0..MAX_LEDGER {
        assert_eq!(raw(&b.socket(), &k, hook_req(&format!("toolu_{i}"), "Read", &ls)), json!({"deny": null}));
    }
    let full = raw(&b.socket(), &k, hook_req("toolu_full", "Read", &ls));
    assert_eq!(full["deny"], "too many tool calls are waiting; finish this turn first");
    assert_eq!(b.check_result("toolu_full", "Read", &ls), Err(Code::GuardBypassed), "not written");
    b.end_turn();
    assert_eq!(b.check_result("toolu_0", "Read", &ls), Err(Code::GuardBypassed));
    assert_eq!(raw(&b.socket(), &k, hook_req("toolu_full", "Read", &ls)), json!({"deny": null}));
    assert_eq!(b.check_result("toolu_full", "Read", &ls), Ok(()));
}
