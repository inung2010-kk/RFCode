//! ADR 0006: `_rf/work` items from a recorded `claude` stream (synthetic; no real Claude Code ran),
//! and no key or token in any item, whatever the path, the command or the test names carry.

use rf_engine::provider::claude_code::stream::{Decoder, Event as Ev, Ledger};
use rf_engine::provider::claude_code::Code;
use serde_json::{json, Value};
use std::sync::Arc;

const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";
/// Synthetic secrets of different shapes.
const KEY: &str = "sk-ant-api03-FAKEfakeFAKEfake0123";
const PAT: &str = "ghp_FAKE0123456789abcdefFAKE";
const PASS: &str = "hunter2pass";

struct Seen;

impl Ledger for Seen {
    fn check_result(&self, _: &str, _: &str, _: &Value) -> Result<(), Code> {
        Ok(())
    }
    fn end_turn(&self) {}
}

/// The work items of one call `name(input)` that ended with `result`.
fn items(name: &str, input: Value, is_error: bool, result: &str) -> Vec<Value> {
    let init = format!(
        r#"{{"type":"system","subtype":"init","session_id":"{SID}","model":"m","permissionMode":"default","mcp_servers":[{{"name":"rfcode","status":"connected"}}]}}"#
    );
    let call = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": name, "input": input}]}});
    let res = json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "is_error": is_error, "content": [{"type": "text", "text": result}]}]}});
    let mut d = Decoder::new(SID, Arc::new(Seen));
    let mut out = Vec::new();
    for l in [init, call.to_string(), res.to_string()] {
        out.extend(d.line(l.as_bytes()).unwrap());
    }
    out.into_iter().filter_map(|e| if let Ev::Work(v) = e { Some(v) } else { None }).collect()
}

fn done(name: &str, input: Value, result: &str) -> Value {
    let mut v = items(name, input, false, result);
    assert_eq!(v.len(), 2, "{v:?}");
    assert_eq!(v[0]["state"], "running");
    v.pop().unwrap()
}

#[test]
fn reads_edits_and_runs() {
    let r = done("Read", json!({"file_path": "/w/src/a.rs"}), "     1\tfn a() {}\n     2\t\n     3\t}");
    assert_eq!(r, json!({"id": "t1", "kind": "read", "state": "done", "path": "/w/src/a.rs", "lines": 3}));
    let e = done("Edit", json!({"file_path": "a.rs", "old_string": "x\ny\nz", "new_string": "x\nY\nY2\nz"}), "ok");
    assert_eq!((e["kind"].as_str(), e["added"].as_u64(), e["removed"].as_u64()), (Some("edit"), Some(2), Some(1)));
    let edits = json!([{"old_string": "a", "new_string": "b"}, {"old_string": "c\nd", "new_string": ""}]);
    let m = done("MultiEdit", json!({"file_path": "a.rs", "edits": edits}), "ok");
    assert_eq!((m["added"].as_u64(), m["removed"].as_u64()), (Some(1), Some(3)));
    let w = done("Write", json!({"file_path": "n.rs", "content": "1\n2\n"}), "ok");
    assert_eq!((w["added"].as_u64(), w["removed"].as_u64()), (Some(2), Some(0)));
    let b = done("Bash", json!({"command": "ls -la"}), "a\nb");
    assert_eq!(b, json!({"id": "t1", "kind": "run", "state": "done", "command": "ls -la"}));
    let f = items("Read", json!({"file_path": "x"}), true, "no such file");
    assert_eq!(f[1], json!({"id": "t1", "kind": "read", "state": "failed", "path": "x"}));
    assert!(items("Grep", json!({"pattern": "x"}), false, "x").is_empty(), "outside ADR 0006 §3");
}

#[test]
fn test_runs_become_test_items() {
    let cargo = "running 2 tests\ntest a::one ... ok\ntest a::two ... FAILED\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored\n\nrunning 3 tests\ntest result: ok. 3 passed; 0 failed;";
    let c = items("Bash", json!({"command": "cargo test"}), true, cargo).pop().unwrap();
    assert_eq!((c["kind"].as_str(), c["state"].as_str()), (Some("test"), Some("done")), "a failed run still ran");
    assert_eq!((c["passed"].as_u64(), c["failed"].as_u64()), (Some(4), Some(1)));
    assert_eq!(c["cases"], json!([{"name": "a::one", "passed": true}, {"name": "a::two", "passed": false}]));
    for (out, p, f) in [
        ("t.py::test_a PASSED  [ 50%]\nt.py::test_b FAILED  [100%]\n==== 1 failed, 1 passed in 0.12s ====", 1, 1),
        ("Tests:       2 failed, 5 passed, 7 total", 5, 2),
        ("      Tests  1 failed | 3 passed (4)", 3, 1),
        ("Test Case '-[M.T testA]' passed (0.001 seconds).\nExecuted 1 test, with 0 failures (0 unexpected)\nExecuted 4 tests, with 1 failure (0 unexpected) in 0.1 (0.1) seconds", 3, 1),
    ] {
        let t = done("Bash", json!({"command": "t"}), out);
        assert_eq!((t["kind"].as_str(), t["passed"].as_u64(), t["failed"].as_u64()), (Some("test"), Some(p), Some(f)), "{out}");
    }
    let many: String = (0..300).map(|i| format!("test t{i} ... ok\n")).collect();
    let t = done("Bash", json!({"command": "cargo test"}), &many);
    assert_eq!(t["cases"].as_array().unwrap().len(), 200);
    assert!(t.get("passed").is_none(), "no summary: no counts rather than wrong ones");
    // The summary at the end of an output longer than a card is still read.
    let long = format!("{}test result: ok. 9 passed; 0 failed;", "compiling\n".repeat(2000));
    assert_eq!(done("Bash", json!({"command": "cargo test"}), &long)["passed"], 9);
}

#[test]
fn no_key_or_token_reaches_an_item() {
    let cmd = format!(
        "OPENAI_API_KEY={PASS} curl -H 'Authorization: Bearer {PASS}' https://u:{PASS}@api.test/{KEY} && cargo test --token {PAT}"
    );
    let out = format!(
        "{KEY}\n{PAT}\ntest login_with_{KEY} ... ok\nt.py::test_{PAT} FAILED\ntest result: ok. 1 passed; 1 failed;"
    );
    let mut all = items("Bash", json!({"command": cmd}), false, &out);
    all.extend(items("Read", json!({"file_path": format!("/w/{KEY}/{PAT}.json")}), false, &out));
    all.extend(items(
        "Edit",
        json!({"file_path": format!("/w/a?token={PASS}"), "old_string": KEY, "new_string": PAT}),
        false,
        "ok",
    ));
    all.extend(items("Write", json!({"file_path": "/w/.env", "content": format!("KEY={KEY}\n")}), false, &out));
    let shown = serde_json::to_string(&all).unwrap();
    for s in [KEY, PAT, PASS, "FAKE"] {
        assert!(!shown.contains(s), "{s} in {shown}");
    }
    assert_eq!(all.len(), 8);
    assert!(all.iter().any(|i| i["kind"] == "test" && i["cases"].as_array().is_some_and(|c| c.len() == 2)));
}

#[test]
fn shown_strings_are_cut_after_redacting() {
    // A secret across the cut: cutting first would leave its head, too short to look like a key.
    let path = format!("{}/{KEY}", "x".repeat(1015));
    let cmd = format!("echo {} --token {PASS}", "x".repeat(1100));
    let name = format!("{}_{PAT}", "a".repeat(300));
    let out = format!("test {name} ... ok\ntest result: ok. 1 passed; 0 failed;");
    let mut all = items("Read", json!({"file_path": path}), false, "x");
    all.extend(items("Read", json!({"file_path": "한".repeat(400)}), false, "x"));
    all.extend(items("Bash", json!({"command": cmd}), false, &out));
    for i in &all {
        for (k, max) in [("path", 1024), ("command", 1024)] {
            assert!(i[k].as_str().is_none_or(|s| s.len() <= max), "{k}");
        }
    }
    let shown = serde_json::to_string(&all).unwrap();
    for s in [KEY, PAT, PASS, "sk-ant", "ghp_", "FAKE", "hunter"] {
        assert!(!shown.contains(s), "{s}");
    }
    let n = all.last().unwrap()["cases"][0]["name"].as_str().unwrap().to_owned();
    assert!(n.len() <= 256 && n.starts_with("aaa"), "{n}");
    assert_eq!(all[3]["path"].as_str().unwrap().len(), 1023, "cut on a char boundary of the 3-byte '한'");
}

#[test]
fn a_failed_command_is_green_only_when_failed_tests_explain_it() {
    let ok_then_error = "test result: ok. 3 passed; 0 failed;\nerror[E0425]: cannot find value `x`";
    let red = "test result: FAILED. 2 passed; 1 failed;";
    let f = &items("Bash", json!({"command": "cargo test"}), true, ok_then_error)[1];
    assert_eq!(
        (f["kind"].as_str(), f["state"].as_str(), f["passed"].as_u64()),
        (Some("test"), Some("failed"), Some(3))
    );
    let d = &items("Bash", json!({"command": "cargo test"}), true, red)[1];
    assert_eq!((d["state"].as_str(), d["failed"].as_u64()), (Some("done"), Some(1)), "failed tests are the result");
    let n = &items("Bash", json!({"command": "pytest"}), true, "==== no tests ran in 0.01s ====")[1];
    assert_eq!(n["state"], "failed");
    assert_eq!(items("Bash", json!({"command": "cargo test"}), false, ok_then_error)[1]["state"], "done");
}

#[test]
fn ids_too_long_for_a_row_key_are_not_sent() {
    let id = "t".repeat(129);
    assert!(rf_engine::provider::claude_code::work::started(&id, "Read", &json!({"file_path": "a"})).is_none());
    assert!(
        rf_engine::provider::claude_code::work::finished(&id, "Read", &json!({"file_path": "a"}), false, "x").is_none()
    );
    assert!(rf_engine::provider::claude_code::work::started(&"t".repeat(128), "Read", &json!({})).is_some());
    assert!(rf_engine::provider::claude_code::work::started("", "Read", &json!({})).is_none());
}
