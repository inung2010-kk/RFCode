// ADR 0005 §5.4 against the real binary over pipes, HOME pointed at a temp folder (synthetic values only).
// L1: locked rows and refusals on every locked path. L1b: a saved locked kind is not restored and stays saved.
// L3 (only with `--features dev-unlock`): the env unlocks that one kind and no other.

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_rf-engine");
const SECRET: &str = "sk-test-SYNTHETIC-0000";

fn home(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rf-conn-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn store(home: &Path) -> PathBuf {
    home.join("Library/Application Support/RF Code/engine/connection.json")
}

/// Sends initialize and `calls` (id 1..), returns the responses' results by id and the raw output.
fn run(home: &Path, unlock: Option<&str>, calls: &[(&str, Value)]) -> (Vec<Value>, String) {
    let mut cmd = Command::new(BIN);
    cmd.env_clear().env("HOME", home).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(k) = unlock {
        cmd.env("RF_ENGINE_DEV_UNLOCK", k);
    }
    let mut p = cmd.spawn().unwrap();
    let mut input =
        String::from("{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1}}\n");
    for (i, (m, params)) in calls.iter().enumerate() {
        input += &format!("{}\n", json!({"jsonrpc": "2.0", "id": i + 1, "method": m, "params": params}));
    }
    p.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = p.wait_with_output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8_lossy(&out.stderr);
    let mut results = vec![Value::Null; calls.len()];
    for l in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        if let Some(i) = l["id"].as_u64().filter(|i| *i > 0) {
            results[i as usize - 1] = l.get("result").cloned().unwrap_or(l["error"].clone());
        }
    }
    (results, text)
}

fn kind_row(list: &Value, kind: &str) -> Value {
    list["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == kind).unwrap().clone()
}

#[cfg(not(feature = "dev-unlock"))]
#[test]
fn l1_locked_kinds_are_shown_locked_and_every_path_refuses() {
    let h = home("l1");
    let (r, text) = run(
        &h,
        Some("claude_code"), // ignored without the feature
        &[
            ("_rf/listConnections", json!({})),
            ("_rf/setConnection", json!({"kind": "claude_code", "params": {}})),
            ("_rf/setConnection", json!({"kind": "codex_app_server", "params": {"localId": "a"}})),
            ("_rf/login", json!({"kind": "codex_app_server"})),
            ("_rf/chatgpt/accounts/signOut", json!({"localId": "a"})),
            ("_rf/chatgpt/accounts/setActive", json!({"localId": "a"})),
            ("_rf/disconnect", json!({"kind": "claude_code"})),
            ("session/prompt", json!({"sessionId": "s1", "prompt": [{"type": "text", "text": "x"}]})),
        ],
    );
    for k in ["claude_code", "codex_app_server"] {
        assert_eq!(kind_row(&r[0], k)["locked"], "release_gate");
        assert_eq!(kind_row(&r[0], k)["available"], false);
    }
    assert_eq!(kind_row(&r[0], "byok"), json!({"kind":"byok","available":true,"locked":null,"label":"API key"}));
    assert_eq!(r[0]["active"], json!({"seq": 0, "kind": null, "state": "none"}));
    for (i, res) in r.iter().enumerate().take(7).skip(1) {
        assert_eq!(res["code"], -32004, "call {}", i + 1);
        assert_eq!(res["data"]["code"], "connection_locked", "call {}", i + 1);
        assert!(res.get("seq").is_none(), "a refusal has no Status seq");
    }
    // G2-E: an unknown session is refused before any provider lookup.
    assert_eq!(r[7]["code"], -32602);
    assert!(!text.contains("_rf/connection\""), "no state change, no notification");
    assert!(!store(&h).exists(), "nothing saved");
    std::fs::remove_dir_all(&h).unwrap();
}

#[test]
fn l1b_a_saved_locked_kind_starts_none_and_stays_saved() {
    let h = home("l1b");
    let saved = r#"{"kind":"claude_code","params":{"model":"m"}}"#;
    std::fs::create_dir_all(store(&h).parent().unwrap()).unwrap();
    std::fs::write(store(&h), saved).unwrap();
    let (r, _) = run(&h, None, &[("_rf/listConnections", json!({}))]);
    assert_eq!(r[0]["active"], json!({"seq": 0, "kind": null, "state": "none"}));
    assert_eq!(std::fs::read_to_string(store(&h)).unwrap(), saved);
    std::fs::remove_dir_all(&h).unwrap();
}

#[test]
fn refusals_never_echo_request_text() {
    let h = home("echo");
    let (r, text) = run(
        &h,
        None,
        &[
            ("_rf/setConnection", json!({"kind": SECRET, "params": {}})),
            ("_rf/setConnection", json!({"kind": "byok", "params": {SECRET: "x", "model": "m"}})),
            ("_rf/setConnection", json!({"kind": "byok", SECRET: 1, "params": {}})),
            ("_rf/disconnect", json!({"kind": SECRET})),
        ],
    );
    assert!(r.iter().all(|v| v["code"] == -32602 && v["data"]["code"] == "invalid_params"), "{r:?}");
    assert!(!text.contains(SECRET));
    std::fs::remove_dir_all(&h).unwrap();
}

#[test]
fn capabilities_and_list_accept_only_an_empty_object() {
    let h = home("strict-read");
    let methods = ["_rf/listConnections", "_rf/connection/capabilities"];
    let mut calls = Vec::new();
    let mut want = Vec::new();
    for method in methods {
        // Structured params reach the method's exact validator. `null` and scalars are already
        // refused by the JSON-RPC framing layer (`-32600`) and never reach the handler.
        for (bad, code, data) in [
            (json!({"extra": 1}), -32602, Some("invalid_params")),
            (json!([1]), -32602, Some("invalid_params")),
            (Value::Null, -32600, None),
            (json!("x"), -32600, None),
        ] {
            calls.push((method, bad));
            want.push((code, data));
        }
    }
    let (r, _) = run(&h, None, &calls);
    assert_eq!(r.len(), calls.len());
    for (i, (res, (code, data))) in r.iter().zip(want).enumerate() {
        assert_eq!((res["code"].as_i64(), res["data"]["code"].as_str()), (Some(code), data), "call {i}: {res}");
        assert!(res.get("result").is_none(), "call {i} must not return a result: {res}");
    }
    let (ok, _) = run(&h, None, &[("_rf/listConnections", json!({})), ("_rf/connection/capabilities", json!({}))]);
    assert_eq!(ok[0]["active"], json!({"seq": 0, "kind": null, "state": "none"}));
    assert_eq!(ok[1]["version"], 1);
    std::fs::remove_dir_all(&h).unwrap();
}

#[test]
fn l2_disconnect_of_a_non_active_kind_is_a_no_op_on_an_error_status() {
    let h = home("l2");
    let (r, text) = run(
        &h,
        None,
        &[
            (
                "_rf/setConnection",
                json!({"kind": "byok", "params": {"baseUrl": "https://synthetic.invalid/v1", "model": "m"}}),
            ),
            ("_rf/disconnect", json!({"kind": "preset"})),
        ],
    );
    assert_eq!((r[0]["state"].as_str(), r[0]["code"].as_str()), (Some("error"), Some("unsupported")), "{r:?}");
    assert_eq!(r[1], r[0], "the unchanged Status is returned, not a refusal");
    assert!(r[1].get("error").is_none());
    assert_eq!(text.matches("_rf/connection\"").count(), 1, "only the set change notifies: {text}");
    std::fs::remove_dir_all(&h).unwrap();
}

#[cfg(feature = "dev-unlock")]
#[test]
fn l3_the_dev_unlock_env_opens_that_kind_only() {
    // GUARD3 #77 M1: every step runs on every Mac. Only `setConnection claude_code` can start a `claude`
    // (detect runs `--version`), and the builder also looks in the Homebrew paths, which this test cannot
    // empty without an env hook (#59). So with a system claude it is not sent (fake only); the lock is still
    // shown passed by `disconnect`, which runs no builder, and `claude_code_not_found` by connection_tests.
    let system = rf_engine::provider::claude_code::detect::SYSTEM_PATHS.iter().any(|p| Path::new(p).exists());
    let h = home("l3");
    let mut calls = vec![
        ("_rf/listConnections", json!({})),
        ("_rf/disconnect", json!({"kind": "claude_code"})),
        ("_rf/setConnection", json!({"kind": "codex_app_server", "params": {"localId": "a"}})),
        ("_rf/disconnect", json!({"kind": "codex_app_server"})),
    ];
    if !system {
        calls.push(("_rf/setConnection", json!({"kind": "claude_code", "params": {}})));
    }
    let (r, _) = run(&h, Some("claude_code"), &calls);
    assert_eq!(r.len(), calls.len());
    assert_eq!(kind_row(&r[0], "claude_code")["locked"], Value::Null);
    assert_eq!(kind_row(&r[0], "claude_code")["available"], true);
    assert_eq!(kind_row(&r[0], "codex_app_server")["locked"], "release_gate");
    assert_eq!(kind_row(&r[0], "codex_app_server")["available"], false);
    assert_eq!((&r[1]["state"], &r[1]["code"], &r[1]["seq"]), (&json!("none"), &Value::Null, &json!(0)));
    assert_eq!(r[2]["code"], -32004);
    assert_eq!(r[2]["data"]["code"], "connection_locked");
    assert_eq!(r[3]["code"], -32004);
    assert_eq!(r[3]["data"]["code"], "connection_locked");
    if !system {
        // Opened, then the builder looked for `claude` (E-C3): this HOME has none, so the §5.3 code.
        let want = (&json!("claude_code"), &json!("claude_code_not_found"), &json!(1));
        assert_eq!((&r[4]["kind"], &r[4]["code"], &r[4]["seq"]), want);
    }
    std::fs::remove_dir_all(&h).unwrap();
}

/// GUARD3 #69 M1-1: a change sends one `_rf/connection` equal to the request's Status; a no-op sends none.
#[test]
fn a_change_sends_one_connection_notification_equal_to_the_status() {
    let h = home("notify");
    let (r, text) = run(
        &h,
        None,
        &[
            (
                "_rf/setConnection",
                json!({"kind": "byok", "params": {"baseUrl": "https://api.example.com/v1", "model": "m"}}),
            ),
            ("_rf/disconnect", json!({"kind": "byok"})),
            ("_rf/disconnect", json!({"kind": "byok"})),
        ],
    );
    let notes: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|l| l["method"] == "_rf/connection")
        .map(|l| l["params"].clone())
        .collect();
    assert_eq!(r[0]["seq"], 1);
    assert_eq!(r[1], json!({"seq": 2, "kind": null, "state": "none"}));
    assert_eq!(notes, vec![r[0].clone(), r[1].clone()]);
    std::fs::remove_dir_all(&h).unwrap();
}

/// #81 LOW-2 through the binary: with codex unlocked (dev only), its row says `signedIn` from the data
/// folder's `chatgpt/accounts.json`; no other row has it, and no account detail is in the output.
#[cfg(feature = "dev-unlock")]
#[test]
fn signed_in_shows_on_the_open_chatgpt_row_only() {
    let h = home("signed");
    let file = store(&h).with_file_name("chatgpt/accounts.json");
    let list = |h: &Path| run(h, Some("codex_app_server"), &[("_rf/listConnections", json!({}))]);
    assert_eq!(kind_row(&list(&h).0[0], "codex_app_server")["signedIn"], false);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"accounts":[{"local_id":"acct-1","email":"a@example.com","signed_in":true}]}"#).unwrap();
    let (r, text) = list(&h);
    assert_eq!(kind_row(&r[0], "codex_app_server")["signedIn"], true);
    for k in ["byok", "claude_code"] {
        assert_eq!(kind_row(&r[0], k).get("signedIn"), None, "{k}");
    }
    assert!(!text.contains("acct-1") && !text.contains("example.com"));
    // Locked again (claude unlocked instead): no `signedIn` even though the file says so.
    let (r, _) = run(&h, Some("claude_code"), &[("_rf/listConnections", json!({}))]);
    assert_eq!(kind_row(&r[0], "codex_app_server").get("signedIn"), None);
    std::fs::remove_dir_all(&h).unwrap();
}
