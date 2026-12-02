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

/// `rf-engine bridge-mcp`: a stdio MCP server with one tool, `approve` (§4.3). Its answer is only
/// ever `allow` with the input it was given, or `deny`: never `updatedPermissions`.
pub fn mcp_main(mut stdin: impl BufRead, mut stdout: impl Write) -> i32 {
    loop {
        let mut line = Vec::new();
        match (&mut stdin).take(MAX_REQUEST_BYTES as u64 + 1).read_until(b'\n', &mut line) {
            Ok(0) => return 0,
            Ok(_) if line.len() <= MAX_REQUEST_BYTES => {}
            _ => return BLOCK,
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&line) else { continue };
        let Some(id) = msg.get("id").filter(|i| i.is_number() || i.is_string()) else { continue };
        let reply = match msg["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "rfcode", "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": [{
                "name": "approve",
                "description": "Asks the person in RF Code whether this tool call may run.",
                "inputSchema": {"type": "object", "required": ["tool_name", "input"], "properties": {
                    "tool_name": {"type": "string"}, "input": {"type": "object"}, "tool_use_id": {"type": "string"},
                }},
            }]})),
            "tools/call" if msg["params"]["name"] == "approve" => Ok(approve(&msg["params"]["arguments"])),
            _ => Err(json!({"code": -32601, "message": "not found"})),
        };
        let out = match reply {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        };
        if writeln!(stdout, "{out}").and_then(|()| stdout.flush()).is_err() {
            return BLOCK;
        }
    }
}

fn approve(args: &Value) -> Value {
    let input = &args["input"];
    // §4.5 rule 3: the id, when Claude Code gives one, pairs the question with the hooked call.
    let req = json!({"kind": "approve", "tool_name": args["tool_name"], "tool_input": input, "tool_use_id": args["tool_use_id"]});
    let allowed = ask(req).is_some_and(|r| r["behavior"] == "allow");
    let decision = match allowed {
        true => json!({"behavior": "allow", "updatedInput": input}),
        false => json!({"behavior": "deny", "message": super::bridge::DENIED}),
    };
    json!({"content": [{"type": "text", "text": decision.to_string()}]})
}
