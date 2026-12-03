//! ADR-0002 T6 with a fake `claude`: this test plays `claude`. It starts the real `rf-engine
//! bridge-mcp` from the real `--mcp-config`, speaks MCP to it, and calls `approve` the way the
//! permission prompt tool is called. Allow, deny, timeout, app gone, shell-guard first.
#![cfg(unix)]

mod fake_claude;

use fake_claude::{child_env, command, dir, hook_req, raw};
use rf_engine::provider::claude_code::bridge::{hex, new_key, Approver, Ask, Bridge, APPROVE_TIMEOUT, DENIED};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Mcp {
    child: Child,
    out: BufReader<ChildStdout>,
    next: u64,
    sock: PathBuf,
    key: String,
}

impl Mcp {
    fn start(b: &Bridge, key: &[u8; 32]) -> Self {
        let (cmd, args) = command("mcp");
        let mut child = Command::new(cmd)
            .args(args)
            .env_clear()
            .envs(child_env(&b.socket(), &hex(key)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self { child, out, next: 1, sock: b.socket(), key: hex(key) }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{msg}").unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], id);
        v
    }

    /// The way Claude Code does it: our hook sees the call, then the prompt tool asks about it.
    fn approve(&mut self, tool: &str, input: Value) -> Value {
        let id = format!("toolu_{}", self.next);
        raw(&self.sock, &self.key, hook_req(&id, tool, &input));
        self.ask(tool, input, Some(&id))
    }

    /// The decision object, parsed from the tool result's text.
    fn ask(&mut self, tool: &str, input: Value, id: Option<&str>) -> Value {
        let mut args = json!({"tool_name": tool, "input": input});
        if let Some(id) = id {
            args["tool_use_id"] = id.into();
        }
        let r = self.call("tools/call", json!({"name": "approve", "arguments": args}));
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("updatedPermissions"), "{text}");
        serde_json::from_str(text).unwrap()
    }
}

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// An approver that records each question and answers with `answer` (None: never answers,
/// keeping the reply open; Some(None): drops it, as when the app is gone).
fn approver(answer: Option<Option<bool>>) -> (Approver, Seen) {
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let kept: Mutex<Vec<Ask>> = Mutex::default();
    let f = move |a: Ask| {
        s.lock().unwrap().push((a.tool.clone(), a.input.clone()));
        match answer {
            Some(Some(yes)) => a.reply.send(yes).unwrap(),
            Some(None) => drop(a),
            None => kept.lock().unwrap().push(a),
        }
    };
    (Box::new(f), seen)
}

fn deny() -> Value {
    json!({"behavior": "deny", "message": DENIED})
}

#[test]
fn mcp_offers_exactly_one_tool() {
    let key = new_key().unwrap();
    let b = Bridge::start(&dir("list"), Path::new("/tmp"), key, approver(Some(Some(true))).0, APPROVE_TIMEOUT).unwrap();
    let mut m = Mcp::start(&b, &key);
    let init = m.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "rfcode");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    writeln!(m.child.stdin.as_mut().unwrap(), r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
    let tools = m.call("tools/list", json!({}));
    let names: Vec<&str> =
        tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["approve"]);
    assert_eq!(m.call("tools/call", json!({"name": "other", "arguments": {}}))["error"]["code"], -32601);
    assert_eq!(m.call("resources/list", json!({}))["error"]["code"], -32601);
    assert_eq!(m.call("ping", json!({}))["result"], json!({}));
    drop(m.child.stdin.take());
    assert!(m.child.wait().unwrap().success());
}

#[test]
fn allow_and_deny_from_the_person() {
    let key = new_key().unwrap();
    let input = json!({"file_path": "/tmp/rfb-a.txt", "content": "가나다"});
    let (yes, seen) = approver(Some(Some(true)));
    let b = Bridge::start(&dir("yes"), Path::new("/tmp"), key, yes, APPROVE_TIMEOUT).unwrap();
    let mut m = Mcp::start(&b, &key);
    let got = m.approve("Write", input.clone());
    assert_eq!(got, json!({"behavior": "allow", "updatedInput": input}));
    assert_eq!(*seen.lock().unwrap(), [("Write".to_owned(), input.clone())]);
    let (no, _) = approver(Some(Some(false)));
    let b = Bridge::start(&dir("no"), Path::new("/tmp"), key, no, APPROVE_TIMEOUT).unwrap();
    assert_eq!(Mcp::start(&b, &key).approve("Write", input), deny());
}

#[test]
fn shell_guard_runs_again_before_the_person_is_asked() {
    let key = new_key().unwrap();
    let (yes, seen) = approver(Some(Some(true)));
    let b = Bridge::start(&dir("guard"), Path::new("/tmp"), key, yes, APPROVE_TIMEOUT).unwrap();
    let mut m = Mcp::start(&b, &key);
    assert_eq!(m.approve("Bash", json!({"command": "x=$(id)"})), deny());
    assert_eq!(m.approve("PowerShell", json!({"command": "dir"})), deny());
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(m.approve("Bash", json!({"command": "ls"}))["behavior"], "allow");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn timeout_app_gone_wrong_key_and_no_bridge_are_refusals() {
    let key = new_key().unwrap();
    let input = json!({"command": "ls"});
    let (silent, _) = approver(None);
    let b = Bridge::start(&dir("slow"), Path::new("/tmp"), key, silent, Duration::from_millis(300)).unwrap();
    let t = Instant::now();
    assert_eq!(Mcp::start(&b, &key).approve("Bash", input.clone()), deny());
    assert!(t.elapsed() >= Duration::from_millis(300));
    let (gone, seen) = approver(Some(None));
    let b = Bridge::start(&dir("gone"), Path::new("/tmp"), key, gone, APPROVE_TIMEOUT).unwrap();
    assert_eq!(Mcp::start(&b, &key).approve("Bash", input.clone()), deny());
    assert_eq!(seen.lock().unwrap().len(), 1);
    let mut wrong = key;
    wrong[0] ^= 1;
    let (yes, seen) = approver(Some(Some(true)));
    let b = Bridge::start(&dir("key"), Path::new("/tmp"), key, yes, APPROVE_TIMEOUT).unwrap();
    assert_eq!(Mcp::start(&b, &wrong).approve("Bash", input.clone()), deny());
    assert!(seen.lock().unwrap().is_empty());
    let mut m = Mcp::start(&b, &key);
    drop(b);
    assert_eq!(m.approve("Bash", input), deny());
}

#[test]
fn the_id_from_claude_code_picks_one_of_two_same_calls() {
    let key = new_key().unwrap();
    let (yes, seen) = approver(Some(Some(true)));
    let b = Bridge::start(&dir("twin"), Path::new("/tmp"), key, yes, APPROVE_TIMEOUT).unwrap();
    let mut m = Mcp::start(&b, &key);
    let w = json!({"file_path": "/tmp/rfb-a.txt", "content": "x"});
    for id in ["toolu_p", "toolu_q"] {
        raw(&m.sock, &m.key, hook_req(id, "Write", &w));
    }
    assert_eq!(m.ask("Write", w.clone(), None), deny(), "two match without an id");
    assert_eq!(m.ask("Write", w.clone(), Some("toolu_q"))["behavior"], "allow");
    assert_eq!(m.ask("Write", w.clone(), Some("toolu_q")), deny(), "asked once");
    assert_eq!(m.ask("Write", w, None)["behavior"], "allow", "one left");
    assert_eq!(seen.lock().unwrap().len(), 2);
}
