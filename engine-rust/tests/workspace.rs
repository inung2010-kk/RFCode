//! G4-B wire tests over the real test engine child: workspace open/refresh, branch, the
//! simulation-only target card, root replacement/revalidation and unbound refusal.

#![cfg(feature = "test-provider")]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use rf_path_policy::{validate_selection, Identity};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_rf-engine-g2-test");
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    base: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "g4b-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let root = base.join("root");
        fs::create_dir_all(&root).unwrap();
        Self { base, root }
    }

    fn canonical(&self) -> PathBuf {
        fs::canonicalize(&self.root).unwrap()
    }

    fn cwd(&self) -> String {
        self.canonical().to_str().unwrap().to_owned()
    }

    fn identity(&self) -> Identity {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        validate_selection(&self.root, &home).unwrap().identity().clone()
    }

    fn identity_json(&self) -> Value {
        let id = self.identity();
        json!({"dev": id.dev, "ino": id.ino, "birthSec": id.birth_sec, "birthNsec": id.birth_nsec})
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    next: u64,
}

impl Proc {
    fn new(fixture: &Fixture) -> Self {
        let mut child = Command::new(BIN)
            .current_dir(&fixture.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, out, next: 1 }
    }

    fn send(&mut self, value: Value) {
        writeln!(self.stdin, "{value}").unwrap();
        self.stdin.flush().unwrap();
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

    fn new_session(&mut self, fixture: &Fixture) -> String {
        let value = self.request("session/new", json!({"cwd": fixture.cwd()}));
        value["result"]["sessionId"].as_str().unwrap().to_owned()
    }

    fn open(&mut self, fixture: &Fixture) -> Value {
        self.request("_rf/workspace/open", json!({"cwd": fixture.cwd(), "expectedIdentity": fixture.identity_json()}))
    }

    fn respond(&mut self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn send_prompt(p: &mut Proc, id: u64, session: &str, text: &str) {
    p.send(json!({
        "jsonrpc":"2.0","id":id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":text}]}
    }));
}

fn update_text(value: &Value) -> Option<&str> {
    if value["method"] != "session/update" {
        return None;
    }
    value["params"]["update"]["content"]["text"].as_str()
}

#[test]
fn open_refresh_and_branch() {
    let fx = Fixture::new("open");
    fs::create_dir_all(fx.root.join(".git")).unwrap();
    fs::write(fx.root.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    let mut p = Proc::new(&fx);
    p.init();
    let opened = p.open(&fx);
    assert_eq!(opened["result"]["workspace"]["path"], json!(fx.cwd()));
    assert_eq!(opened["result"]["workspace"]["identity"], fx.identity_json());
    assert_eq!(opened["result"]["workspace"]["branch"], "main");
    assert_eq!(opened["result"]["simulationOnly"], true);
    let refreshed = p.request("_rf/workspace/refresh", json!({}));
    assert_eq!(refreshed["result"], opened["result"]);

    let session = p.new_session(&fx);
    let reply =
        p.request("session/prompt", json!({"sessionId":session,"prompt":[{"type":"text","text":"[g2:stream]"}]}));
    assert_eq!(reply["result"]["stopReason"], "end_turn");
}

#[test]
fn open_contract_errors_and_a_later_valid_open() {
    let fx = Fixture::new("contract");
    let mut p = Proc::new(&fx);
    p.init();
    let unbound = p.request("_rf/workspace/refresh", json!({}));
    assert_eq!(unbound["error"]["code"], -32602);
    assert_eq!(unbound["error"]["data"]["code"], "workspace_not_bound");

    let identity = fx.identity_json();
    let wrong = p.request(
        "_rf/workspace/open",
        json!({"cwd": fx.cwd(), "expectedIdentity": {
            "dev":"0","ino":identity["ino"],"birthSec":identity["birthSec"],"birthNsec":identity["birthNsec"]
        }}),
    );
    assert_eq!(wrong["error"]["code"], -32602);
    assert_eq!(wrong["error"]["data"]["code"], "workspace_changed");

    let extra = p.request("_rf/workspace/open", json!({"cwd": fx.cwd(), "expectedIdentity": identity, "extra": 1}));
    assert_eq!(extra["error"]["code"], -32602);
    assert!(extra["error"].get("data").is_none());

    let missing = p.request(
        "_rf/workspace/open",
        json!({"cwd": fx.cwd(), "expectedIdentity": {"dev":"1","ino":"2","birthSec":"3"}}),
    );
    assert_eq!(missing["error"]["code"], -32602);
    assert!(missing["error"].get("data").is_none());

    let wrong_type = p.request(
        "_rf/workspace/open",
        json!({"cwd": fx.cwd(), "expectedIdentity": {
            "dev":1,"ino":identity["ino"],"birthSec":identity["birthSec"],"birthNsec":identity["birthNsec"]
        }}),
    );
    assert_eq!(wrong_type["error"]["code"], -32602);
    assert!(wrong_type["error"].get("data").is_none());

    let sibling = p.request(
        "_rf/workspace/open",
        json!({"cwd": fs::canonicalize(&fx.base).unwrap(), "expectedIdentity": identity}),
    );
    assert_eq!(sibling["error"]["code"], -32602);
    assert_eq!(sibling["error"]["data"]["code"], "workspace_changed");

    let opened = p.open(&fx);
    assert_eq!(opened["result"]["workspace"]["path"], json!(fx.cwd()));
    assert_eq!(opened["result"]["workspace"]["branch"], Value::Null);
}

#[test]
fn simulation_card_uses_the_real_target_and_writes_nothing() {
    let fx = Fixture::new("simulation");
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let session = p.new_session(&fx);
    let id = p.next;
    p.next += 1;
    send_prompt(&mut p, id, &session, "[g4b:simulation]");
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    let target = fx.canonical().join("g4b-simulation.txt");
    assert_eq!(request["params"]["toolCall"]["target"], json!(target.to_str().unwrap()));
    assert_eq!(request["params"]["toolCall"]["title"], "Simulated write (no file changes)");
    assert!(request["params"]["toolCall"]["contentHash"].as_str().unwrap().starts_with("sha256:"));
    p.respond(&request["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let mut text = String::new();
    let reply = loop {
        let value = p.read();
        if value["id"] == json!(id) {
            break value;
        }
        if let Some(chunk) = update_text(&value) {
            text.push_str(chunk);
        }
    };
    assert_eq!(reply["result"]["stopReason"], "end_turn");
    assert_eq!(text, "Simulated approval accepted; no tool executed.");
    assert!(!target.exists());
}

#[test]
fn a_symlink_target_fails_before_any_permission_request() {
    let fx = Fixture::new("symlink");
    let outside = fx.base.join("outside.txt");
    fs::write(&outside, b"x").unwrap();
    std::os::unix::fs::symlink(&outside, fx.root.join("g4b-simulation.txt")).unwrap();
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let session = p.new_session(&fx);
    let id = p.next;
    p.next += 1;
    send_prompt(&mut p, id, &session, "[g4b:simulation]");
    let (mut error, mut requested) = (None, false);
    let reply = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            requested = true;
        }
        if value["method"] == "_rf/error" {
            error = Some(value.clone());
        }
        if value["id"] == json!(id) {
            break value;
        }
    };
    assert!(!requested);
    assert_eq!(error.unwrap()["params"]["code"], "path_symlink");
    assert_eq!(reply["error"]["code"], -32603);
}

#[test]
fn a_root_change_before_allow_stops_the_simulation() {
    let fx = Fixture::new("race");
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let target = p.new_session(&fx);
    let running = p.new_session(&fx);
    let slow_id = p.next;
    p.next += 1;
    send_prompt(&mut p, slow_id, &running, "[g2:slow]");
    loop {
        if update_text(&p.read()).is_some() {
            break;
        }
    }
    let id = p.next;
    p.next += 1;
    send_prompt(&mut p, id, &target, "[g4b:simulation]");
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    fs::rename(&fx.root, fx.base.join("root-old")).unwrap();
    p.respond(&request["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let (mut reply, mut slow, mut text) = (None, None, String::new());
    while reply.is_none() || slow.is_none() {
        let value = p.read();
        if value["id"] == json!(id) {
            reply = Some(value);
        } else if value["id"] == json!(slow_id) {
            slow = Some(value);
        } else if value["params"]["sessionId"] == json!(target) {
            if let Some(chunk) = update_text(&value) {
                text.push_str(chunk);
            }
        }
    }
    let reply = reply.unwrap();
    assert_eq!(reply["error"]["code"], -32602);
    assert_eq!(reply["error"]["data"]["code"], "workspace_changed");
    assert!(text.is_empty(), "the simulation text must not be sent: {text}");
    assert_eq!(slow.unwrap()["result"]["stopReason"], "cancelled");
    let listed = p.request("_rf/session/list", json!({}));
    for row in listed["result"]["sessions"].as_array().unwrap() {
        assert_eq!(row["state"], "idle");
    }
}

#[test]
fn a_root_replacement_before_prompt_refuses_the_turn_and_cancels_others() {
    let fx = Fixture::new("prompt-root-change");
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let target = p.new_session(&fx);
    let running = p.new_session(&fx);
    let slow_id = p.next;
    p.next += 1;
    send_prompt(&mut p, slow_id, &running, "[g2:slow]");
    loop {
        if update_text(&p.read()).is_some() {
            break;
        }
    }
    fs::rename(&fx.root, fx.base.join("root-old")).unwrap();
    fs::create_dir_all(&fx.root).unwrap();
    let prompt_id = p.next;
    p.next += 1;
    send_prompt(&mut p, prompt_id, &target, "[g2:stream]");
    let (mut reply, mut slow, mut text) = (None, None, String::new());
    while reply.is_none() || slow.is_none() {
        let value = p.read();
        if value["id"] == json!(prompt_id) {
            reply = Some(value);
        } else if value["id"] == json!(slow_id) {
            slow = Some(value);
        } else if value["params"]["sessionId"] == json!(target) {
            if let Some(chunk) = update_text(&value) {
                text.push_str(chunk);
            }
        }
    }
    let reply = reply.unwrap();
    assert_eq!(reply["error"]["code"], -32602);
    assert_eq!(reply["error"]["data"]["code"], "workspace_changed");
    assert!(text.is_empty(), "the refused turn must not stream: {text}");
    assert_eq!(slow.unwrap()["result"]["stopReason"], "cancelled");
    let listed = p.request("_rf/session/list", json!({}));
    for row in listed["result"]["sessions"].as_array().unwrap() {
        assert_eq!(row["state"], "idle");
    }
}

#[test]
fn refresh_succeeds_while_all_prompt_slots_are_busy() {
    let fx = Fixture::new("refresh-busy");
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let mut sessions = Vec::new();
    for _ in 0..32 {
        sessions.push(p.new_session(&fx));
    }
    for (index, session) in sessions.iter().enumerate() {
        send_prompt(&mut p, 1000 + index as u64, session, "[g2:slow]");
    }
    let refresh_id = p.next;
    p.next += 1;
    p.send(json!({"jsonrpc":"2.0","id":refresh_id,"method":"_rf/workspace/refresh","params":{}}));
    let refresh = loop {
        let value = p.read();
        if value["id"] == json!(refresh_id) {
            break value;
        }
    };
    assert!(refresh.get("error").is_none(), "{refresh}");
    assert_eq!(refresh["result"]["workspace"]["path"], json!(fx.cwd()));
}

#[test]
fn a_leaf_swap_before_allow_fails_with_path_race() {
    let fx = Fixture::new("leaf-swap");
    let target = fx.root.join("g4b-simulation.txt");
    fs::write(&target, b"before").unwrap();
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let session = p.new_session(&fx);
    let id = p.next;
    p.next += 1;
    send_prompt(&mut p, id, &session, "[g4b:simulation]");
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    fs::remove_file(&target).unwrap();
    fs::write(&target, b"after").unwrap();
    p.respond(&request["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let (mut error, mut text) = (None, String::new());
    let reply = loop {
        let value = p.read();
        if value["method"] == "_rf/error" {
            error = Some(value.clone());
        }
        if let Some(chunk) = update_text(&value) {
            text.push_str(chunk);
        }
        if value["id"] == json!(id) {
            break value;
        }
    };
    assert_eq!(error.unwrap()["params"]["code"], "path_race");
    assert!(text.is_empty(), "the simulation text must not be sent: {text}");
    assert_eq!(reply["error"]["code"], -32603);
}

#[test]
fn a_leaf_symlink_before_allow_fails_with_path_symlink() {
    let fx = Fixture::new("leaf-symlink");
    let target = fx.root.join("g4b-simulation.txt");
    fs::write(&target, b"before").unwrap();
    let outside = fx.base.join("outside.txt");
    fs::write(&outside, b"outside").unwrap();
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let session = p.new_session(&fx);
    let id = p.next;
    p.next += 1;
    send_prompt(&mut p, id, &session, "[g4b:simulation]");
    let request = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            break value;
        }
    };
    fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(&outside, &target).unwrap();
    p.respond(&request["id"], json!({"outcome":{"outcome":"selected","optionId":"allow-once"}}));
    let (mut error, mut text) = (None, String::new());
    let reply = loop {
        let value = p.read();
        if value["method"] == "_rf/error" {
            error = Some(value.clone());
        }
        if let Some(chunk) = update_text(&value) {
            text.push_str(chunk);
        }
        if value["id"] == json!(id) {
            break value;
        }
    };
    assert_eq!(error.unwrap()["params"]["code"], "path_symlink");
    assert!(text.is_empty(), "the simulation text must not be sent: {text}");
    assert_eq!(reply["error"]["code"], -32603);
}

#[test]
fn unbound_simulation_fails_without_a_request() {
    let fx = Fixture::new("unbound");
    let mut p = Proc::new(&fx);
    p.init();
    let session = p.new_session(&fx);
    let id = p.next;
    p.next += 1;
    send_prompt(&mut p, id, &session, "[g4b:simulation]");
    let (mut error, mut requested) = (None, false);
    let reply = loop {
        let value = p.read();
        if value["method"] == "session/request_permission" {
            requested = true;
        }
        if value["method"] == "_rf/error" {
            error = Some(value.clone());
        }
        if value["id"] == json!(id) {
            break value;
        }
    };
    assert!(!requested);
    assert_eq!(error.unwrap()["params"]["code"], "workspace_not_bound");
    assert_eq!(reply["error"]["code"], -32603);
}

#[test]
fn refresh_after_a_root_change_cancels_the_running_turn() {
    let fx = Fixture::new("refresh-cancel");
    let mut p = Proc::new(&fx);
    p.init();
    p.open(&fx);
    let session = p.new_session(&fx);
    let prompt_id = p.next;
    p.next += 1;
    send_prompt(&mut p, prompt_id, &session, "[g2:slow]");
    loop {
        if update_text(&p.read()).is_some() {
            break;
        }
    }
    fs::rename(&fx.root, fx.base.join("root-old")).unwrap();
    let refresh_id = p.next;
    p.next += 1;
    p.send(json!({"jsonrpc":"2.0","id":refresh_id,"method":"_rf/workspace/refresh","params":{}}));
    let (mut refresh, mut reply) = (None, None);
    while refresh.is_none() || reply.is_none() {
        let value = p.read();
        if value["id"] == json!(refresh_id) {
            refresh = Some(value);
        } else if value["id"] == json!(prompt_id) {
            reply = Some(value);
        }
    }
    let refresh = refresh.unwrap();
    assert_eq!(refresh["error"]["code"], -32602);
    assert_eq!(refresh["error"]["data"]["code"], "workspace_changed");
    assert_eq!(reply.unwrap()["result"]["stopReason"], "cancelled");
    let listed = p.request("_rf/session/list", json!({}));
    let rows = listed["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], "idle");
}
