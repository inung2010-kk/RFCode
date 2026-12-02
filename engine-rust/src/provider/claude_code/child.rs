//! The two sub-commands `claude` starts (ADR-0002 §2, §4.2, §4.3). Each forwards to the session
//! socket named in its environment and blocks on any doubt: no socket, wrong key, a bad reply.

use super::bridge::MAX_REQUEST_BYTES;
use super::process::{ENV_BRIDGE_KEY, ENV_BRIDGE_SOCKET};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;

/// Claude Code hooks: exit 2 blocks the tool call (and `onFailure: "block"` covers a crash).
const BLOCK: i32 = 2;

fn ask(mut req: Value) -> Option<Value> {
    let sock = std::env::var_os(ENV_BRIDGE_SOCKET)?;
    req["key"] = std::env::var(ENV_BRIDGE_KEY).ok()?.into();
    let mut c = UnixStream::connect(sock).ok()?;
    c.write_all(format!("{req}\n").as_bytes()).ok()?;
    let mut line = Vec::new();
    BufReader::new(c).take(MAX_REQUEST_BYTES as u64 + 1).read_until(b'\n', &mut line).ok()?;
    serde_json::from_slice(&line).ok()
}

/// `rf-engine bridge-hook`: one PreToolUse input on stdin. Prints a `deny` decision or nothing.
pub fn hook_main(stdin: impl Read, mut stdout: impl Write, mut stderr: impl Write) -> i32 {
    let mut buf = Vec::new();
    if stdin.take(MAX_REQUEST_BYTES as u64 + 1).read_to_end(&mut buf).is_err() || buf.len() > MAX_REQUEST_BYTES {
        return BLOCK;
    }
    let decided = serde_json::from_slice::<Value>(&buf).ok().and_then(|v| {
        let req = json!({"kind": "hook", "tool_name": v["tool_name"], "tool_input": v["tool_input"], "tool_use_id": v["tool_use_id"]});
        ask(req)?.get("deny").cloned()
    });
    match decided {
        Some(Value::Null) => 0,
        Some(Value::String(reason)) => {
            let out = json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason,
            }});
            match writeln!(stdout, "{out}") {
                Ok(()) => 0,
                Err(_) => BLOCK,
            }
        }
        _ => {
            let _ = writeln!(stderr, "RF Code could not check this tool call");
            BLOCK
        }
    }
}
