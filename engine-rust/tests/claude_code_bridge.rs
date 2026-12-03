//! ADR-0002 §4.2 and §4.4 with a fake `claude`: this test plays `claude`. It reads the hook command
//! out of the real `process::argv` and runs it (the real `rf-engine bridge-hook`) with the real
//! `process::env`, feeding PreToolUse inputs. T5 ledger side, T7, socket clean-up of T10.
#![cfg(unix)]

#[allow(dead_code)]
mod fake_claude;

use fake_claude::{child_env, command, dir};
use rf_engine::provider::claude_code::bridge::{hex, new_key, Approver, Bridge, APPROVE_TIMEOUT};
use rf_engine::provider::claude_code::Code;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";

fn no_ask() -> Approver {
    Box::new(|_| panic!("the hook never asks the person"))
}

/// Runs the hook once: (exit code, stdout).
fn hook(env: &[(OsString, OsString)], input: &str) -> (i32, String) {
    let (cmd, args) = command("hook");
    let mut c = Command::new(cmd)
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap())
}

fn pre(id: &str, tool: &str, input: Value) -> String {
    json!({"session_id": SID, "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input, "tool_use_id": id})
        .to_string()
}

fn deny_reason(out: &str) -> String {
    let v: Value = serde_json::from_str(out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(v["hookSpecificOutput"].as_object().unwrap().len(), 3, "{out}");
    v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_owned()
}

#[test]
fn hook_says_deny_or_nothing_and_writes_the_ledger() {
    let d = dir("hook");
    let key = new_key().unwrap();
    let b = Bridge::start(&d, Path::new("/tmp"), key, no_ask(), APPROVE_TIMEOUT).unwrap();
    let e = child_env(&b.socket(), &hex(&key));
    assert_eq!(hook(&e, &pre("toolu_t1", "Bash", json!({"command": "ls -la"}))), (0, String::new()));
    assert_eq!(hook(&e, &pre("toolu_t2", "Read", json!({"file_path": "/tmp/rfb-a.txt"}))), (0, String::new()));
    let (code, out) = hook(&e, &pre("toolu_t3", "Bash", json!({"command": "x=$(id)"})));
    assert_eq!(code, 0);
    assert!(deny_reason(&out).starts_with("an assignment in it runs a command"), "{out}");
    let (code, out) = hook(&e, &pre("toolu_t4", "Bash", json!({})));
    assert_eq!((code, deny_reason(&out).as_str()), (0, "there is no command"));
    let (code, out) = hook(&e, &pre("toolu_t5", "PowerShell", json!({"command": "dir"})));
    assert_eq!((code, deny_reason(&out).as_str()), (0, "PowerShell is not available in RF Code"));
    // §4.4: every hooked call passes once, refused ones included; anything else is a bypass.
    let calls = [
        ("toolu_t1", "Bash", json!({"command": "ls -la"})),
        ("toolu_t2", "Read", json!({"file_path": "/tmp/rfb-a.txt"})),
        ("toolu_t3", "Bash", json!({"command": "x=$(id)"})),
        ("toolu_t4", "Bash", json!({})),
        ("toolu_t5", "PowerShell", json!({"command": "dir"})),
    ];
    for (id, tool, input) in &calls {
        assert_eq!(b.check_result(id, tool, input), Ok(()), "{id}");
        assert_eq!(b.check_result(id, tool, input), Err(Code::GuardBypassed), "{id} used up");
    }
    assert_eq!(b.check_result("toolu_t6", "Bash", &json!({})).unwrap_err(), Code::GuardBypassed);
    assert_eq!(Code::GuardBypassed.code(), "guard_bypassed");
}

#[test]
fn any_doubt_blocks_with_exit_2_and_leaves_no_ledger_entry() {
    let d = dir("block");
    let key = new_key().unwrap();
    let b = Bridge::start(&d, Path::new("/tmp"), key, no_ask(), APPROVE_TIMEOUT).unwrap();
    let ok = pre("toolu_x", "Bash", json!({"command": "ls"}));
    let mut wrong = key;
    wrong[31] ^= 1;
    let cases = [
        (child_env(&b.socket(), &hex(&wrong)), ok.clone(), "wrong key"),
        (child_env(&b.socket(), &hex(&key)[..62]), ok.clone(), "short key"),
        (vec![("RF_BRIDGE_SOCKET".into(), b.socket().into())], ok.clone(), "no key"),
        (child_env(&d.join("nope.sock"), &hex(&key)), ok.clone(), "no socket"),
        (child_env(&b.socket(), &hex(&key)), "not json".into(), "bad input"),
        (child_env(&b.socket(), &hex(&key)), pre("", "Bash", json!({"command": "ls"})), "empty id"),
        (child_env(&b.socket(), &hex(&key)), pre("toolu_x", "Bash", json!("ls")), "input not an object"),
        (child_env(&b.socket(), &hex(&key)), pre("toolu_x", "", json!({})), "empty tool name"),
        (
            child_env(&b.socket(), &hex(&key)),
            pre(&format!("toolu_{}", "i".repeat(251)), "Bash", json!({"command": "ls"})),
            "long id",
        ),
        (child_env(&b.socket(), &hex(&key)), pre("x1", "Bash", json!({"command": "ls"})), "no toolu_"),
        (child_env(&b.socket(), &hex(&key)), pre("toolu_", "Bash", json!({"command": "ls"})), "only toolu_"),
        (child_env(&b.socket(), &hex(&key)), pre("toolu_a-b", "Bash", json!({"command": "ls"})), "a dash"),
    ];
    for (e, input, why) in cases {
        assert_eq!(hook(&e, &input), (2, String::new()), "{why}");
    }
    assert_eq!(b.check_result("toolu_x", "Bash", &json!({"command": "ls"})).unwrap_err(), Code::GuardBypassed);
    // A bridge that is gone blocks too.
    let e = child_env(&b.socket(), &hex(&key));
    drop(b);
    assert_eq!(hook(&e, &ok), (2, String::new()));
}

#[test]
fn socket_is_private_and_removed_with_the_bridge() {
    let d = dir("perm");
    let b = Bridge::start(&d, Path::new("/tmp"), new_key().unwrap(), no_ask(), APPROVE_TIMEOUT).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&d), mode(&b.socket())), (0o700, 0o600));
    assert_eq!(
        Bridge::start(&d, Path::new("/tmp"), new_key().unwrap(), no_ask(), APPROVE_TIMEOUT).err(),
        Some(Code::Failed),
        "folder exists"
    );
    drop(b);
    assert!(!d.exists());
    assert_ne!(new_key().unwrap(), new_key().unwrap());
    assert_eq!(hex(&[0, 0xab, 0xff]), "00abff");
}
