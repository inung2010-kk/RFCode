//! G4-C1 v2 wire over the real `rf-engine-c1-test` child. The fake CLI owns all state in memory;
//! no HOME store, Keychain, browser, network or real `codex` is used. C1 is Check-only: the wire
//! has `_rf/codex/status`, Claude Code login, and no Codex login method.

#![cfg(feature = "test-provider")]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use rf_path_policy::validate_selection;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_rf-engine-c1-test");
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "c1-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let root = base.join("root");
        let home = base.join("home");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&home).unwrap();
        Self { base, root, home }
    }

    fn cwd(&self) -> String {
        fs::canonicalize(&self.root).unwrap().to_str().unwrap().to_owned()
    }

    fn identity_json(&self) -> Value {
        let selected = validate_selection(&self.root, &self.home).unwrap();
        let id = selected.identity();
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
    fn new(fx: &Fixture, scenario: &str) -> Self {
        let mut child = Command::new(BIN)
            .arg(scenario)
            .current_dir(&fx.root)
            .env_clear()
            .env("HOME", &fx.home)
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

    fn send_request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        id
    }

    fn read_id(&mut self, id: u64) -> Value {
        loop {
            let value = self.read();
            if value["id"] == json!(id) {
                return value;
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params);
        self.read_id(id)
    }

    fn init(&mut self) {
        let value = self.request("initialize", json!({"protocolVersion":1}));
        assert_eq!(value["result"]["protocolVersion"], 1);
    }

    fn open_workspace(&mut self, fx: &Fixture) {
        let value =
            self.request("_rf/workspace/open", json!({"cwd": fx.cwd(), "expectedIdentity": fx.identity_json()}));
        assert!(value.get("error").is_none(), "{value}");
    }

    fn init_open(&mut self, fx: &Fixture) {
        self.init();
        self.open_workspace(fx);
    }

    fn login(&mut self, kind: &str) -> String {
        let value = self.request("_rf/login", json!({"kind":kind}));
        assert!(value.get("error").is_none(), "{value}");
        let attempt = value["result"]["attemptId"].as_str().unwrap().to_owned();
        assert_attempt_id(&attempt);
        attempt
    }

    fn read_method(&mut self, method: &str) -> Value {
        loop {
            let value = self.read();
            if value["method"] == method {
                return value["params"].clone();
            }
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_attempt_id(id: &str) {
    let hex = id.strip_prefix("a_").unwrap();
    assert_eq!(hex.len(), 32, "{id}");
    assert!(hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{id}");
}

fn error_code(value: &Value) -> (i64, Option<&str>) {
    (value["error"]["code"].as_i64().unwrap(), value["error"]["data"]["code"].as_str())
}

fn kind_row(list: &Value, kind: &str) -> Value {
    list["kinds"].as_array().unwrap().iter().find(|row| row["kind"] == kind).unwrap().clone()
}

fn capability_row(caps: &Value, kind: &str) -> Value {
    caps["kinds"].as_array().unwrap().iter().find(|row| row["kind"] == kind).unwrap().clone()
}

#[test]
fn capabilities_are_check_only_and_old_login_methods_are_gone() {
    let fx = Fixture::new("cap");
    let mut p = Proc::new(&fx, "signed-out");
    p.init_open(&fx);
    let caps = p.request("_rf/connection/capabilities", json!({}));
    assert_eq!(caps["result"]["version"], 2);
    assert!(caps["result"]["kinds"][0].get("tools").is_none());
    for kind in ["codex_app_server", "claude_code"] {
        let row = capability_row(&caps["result"], kind);
        assert_eq!(row["canChat"], false);
        assert_eq!(row["executionPolicy"], "fixture");
    }
    assert_eq!(capability_row(&caps["result"], "codex_app_server")["canLogin"], false);
    assert_eq!(capability_row(&caps["result"], "claude_code")["canLogin"], true);

    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], false);
    assert_eq!(kind_row(&list["result"], "codex_app_server")["available"], true);
    assert_eq!(list["result"]["active"], json!({"seq":0,"kind":null,"state":"none"}));

    for method in [
        "_rf/chatgpt/openUrl",
        "_rf/chatgpt/login/start",
        "_rf/chatgpt/login/cancel",
        "_rf/chatgpt/accounts/list",
        "_rf/chatgpt/accounts/setActive",
        "_rf/chatgpt/accounts/rename",
        "_rf/chatgpt/accounts/signOut",
        "_rf/codex/login/start",
        "_rf/codex/login/cancel",
        "_rf/codex/login/ended",
    ] {
        let gone = p.request(method, json!({}));
        assert_eq!(gone["error"]["code"], -32601, "{method}: {gone}");
    }
    let codex_login = p.request("_rf/login", json!({"kind":"codex_app_server"}));
    assert_eq!(error_code(&codex_login), (-32602, Some("invalid_params")));
    let bad = p.request("_rf/connection/capabilities", json!({"x":1}));
    assert_eq!(error_code(&bad), (-32602, Some("invalid_params")));
    let bad = p.request("_rf/codex/status", json!({"x":1}));
    assert_eq!(error_code(&bad), (-32602, Some("invalid_params")));
}

#[test]
fn status_scenarios_are_fixed_and_never_start_login() {
    for (scenario, expected) in [
        ("signed-out", json!({"signedIn":false,"authMethod":"none"})),
        ("chatgpt", json!({"signedIn":true,"authMethod":"chatgpt"})),
    ] {
        let fx = Fixture::new(scenario);
        let mut p = Proc::new(&fx, scenario);
        p.init_open(&fx);
        let status = p.request("_rf/codex/status", json!({}));
        assert_eq!(status["result"], expected, "{scenario}");
    }

    for (scenario, code) in [
        ("api-key", "codex_auth_method_unsupported"),
        ("broken-status", "codex_unavailable"),
        ("broken-version", "codex_version_unsupported"),
        ("version-mismatch", "codex_version_unsupported"),
        ("trust-fails", "codex_unsafe"),
        ("status-fails", "codex_unavailable"),
        ("slow-status", "codex_unavailable"),
    ] {
        let fx = Fixture::new(scenario);
        let mut p = Proc::new(&fx, scenario);
        p.init_open(&fx);
        let status = p.request("_rf/codex/status", json!({}));
        assert_eq!(error_code(&status), (-32004, Some(code)), "{scenario}: {status}");
    }
}

#[test]
fn set_connection_uses_the_cache_and_never_returns_ready_in_c1() {
    let fx = Fixture::new("set-signed-out");
    let mut p = Proc::new(&fx, "signed-out");
    p.init_open(&fx);
    let signed_out = p.request("_rf/setConnection", json!({"kind":"codex_app_server","params":{}}));
    assert_eq!(error_code(&signed_out), (-32004, Some("codex_signin_required")));

    let fx = Fixture::new("set-chatgpt");
    let mut p = Proc::new(&fx, "chatgpt");
    p.init_open(&fx);
    let status = p.request("_rf/codex/status", json!({}));
    assert_eq!(status["result"], json!({"signedIn":true,"authMethod":"chatgpt"}));
    let signed_in = p.request("_rf/setConnection", json!({"kind":"codex_app_server","params":{}}));
    assert_eq!(error_code(&signed_in), (-32004, Some("unsupported")));
}

#[test]
fn claude_login_is_the_only_login_and_cancel_is_its_own_namespace() {
    let fx = Fixture::new("claude");
    let mut p = Proc::new(&fx, "signed-out");
    p.init_open(&fx);
    let attempt = p.login("claude_code");
    let ended = p.read_method("_rf/claude/login/ended");
    assert_eq!(ended, json!({"attemptId": attempt, "ok": true}));
    // A Codex cancel is no longer a method at all.
    let gone = p.request("_rf/codex/login/cancel", json!({"attemptId": attempt}));
    assert_eq!(gone["error"]["code"], -32601);
    let foreign = format!("a_{}", "0".repeat(32));
    assert_eq!(p.request("_rf/claude/login/cancel", json!({"attemptId": foreign}))["result"], json!({}));
    assert_eq!(p.request("_rf/claude/login/cancel", json!({"attemptId": attempt}))["result"], json!({}));
}

#[test]
fn slow_status_is_single_flight_and_busy_is_fixed() {
    let fx = Fixture::new("slow-status");
    let mut p = Proc::new(&fx, "slow-status");
    p.init_open(&fx);
    let first = p.send_request("_rf/codex/status", json!({}));
    let second = p.send_request("_rf/codex/status", json!({}));
    let mut seen = std::collections::HashMap::new();
    while seen.len() < 2 {
        let value = p.read();
        let id = value["id"].as_u64().unwrap();
        seen.insert(id, value);
    }
    let a = seen.remove(&first).unwrap();
    let b = seen.remove(&second).unwrap();
    let mut codes = vec![error_code(&a), error_code(&b)];
    codes.sort();
    assert_eq!(codes, vec![(-32004, Some("codex_unavailable")), (-32001, Some("connection_busy")),]);
}

#[test]
fn claude_login_and_codex_status_share_one_slot() {
    let fx = Fixture::new("slot");
    let mut p = Proc::new(&fx, "claude-slow");
    p.init_open(&fx);
    let attempt = p.login("claude_code");
    let busy = p.request("_rf/codex/status", json!({}));
    assert_eq!(error_code(&busy), (-32001, Some("connection_busy")));
    let cancelled = p.request("_rf/claude/login/cancel", json!({"attemptId": attempt}));
    assert_eq!(cancelled["result"], json!({}));
    let ended = p.read_method("_rf/claude/login/ended");
    assert_eq!(ended, json!({"attemptId": attempt, "ok": false, "code": "claude_code_login_cancelled"}));
}

#[test]
fn strict_login_params_and_status_shape() {
    let fx = Fixture::new("strict");
    let mut p = Proc::new(&fx, "signed-out");
    p.init_open(&fx);
    let codex = p.request("_rf/login", json!({"kind":"codex_app_server"}));
    assert_eq!(error_code(&codex), (-32602, Some("invalid_params")));
    let local = p.request("_rf/login", json!({"kind":"claude_code","localId":"x"}));
    assert_eq!(error_code(&local), (-32602, Some("invalid_params")));
    let extra = p.request("_rf/login", json!({"kind":"claude_code","x":1}));
    assert_eq!(error_code(&extra), (-32602, Some("invalid_params")));
    let bad_status = p.request("_rf/codex/status", json!({"x":1}));
    assert_eq!(error_code(&bad_status), (-32602, Some("invalid_params")));
}

#[test]
fn folderless_status_is_project_required_and_open_then_checks() {
    let fx = Fixture::new("folderless");
    let mut p = Proc::new(&fx, "signed-out");
    p.init();
    let before = p.request("_rf/codex/status", json!({}));
    assert_eq!(error_code(&before), (-32004, Some("codex_project_required")));
    p.open_workspace(&fx);
    let after = p.request("_rf/codex/status", json!({}));
    assert_eq!(after["result"], json!({"signedIn":false,"authMethod":"none"}));
}
