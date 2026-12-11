//! G4-C1 v2 wire over the real `rf-engine-c1-test` child. The fake CLI owns all state in memory;
//! no HOME store, Keychain, browser, network or real `codex` is used.

#![cfg(feature = "test-provider")]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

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
fn capabilities_are_v2_and_old_oauth_methods_are_gone() {
    let fx = Fixture::new("cap");
    let mut p = Proc::new(&fx, "signed-out");
    p.init();
    let caps = p.request("_rf/connection/capabilities", json!({}));
    assert_eq!(caps["result"]["version"], 2);
    assert!(caps["result"]["kinds"][0].get("tools").is_none());
    for kind in ["codex_app_server", "claude_code"] {
        let row = capability_row(&caps["result"], kind);
        assert_eq!((row["canLogin"].as_bool(), row["canChat"].as_bool()), (Some(true), Some(false)));
        assert_eq!(row["executionPolicy"], "fixture");
    }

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
    ] {
        let gone = p.request(method, json!({}));
        assert_eq!(gone["error"]["code"], -32601, "{method}: {gone}");
    }
    let bad = p.request("_rf/connection/capabilities", json!({"x":1}));
    assert_eq!(error_code(&bad), (-32602, Some("invalid_params")));
    let bad = p.request("_rf/codex/status", json!({"x":1}));
    assert_eq!(error_code(&bad), (-32602, Some("invalid_params")));
}

#[test]
fn status_is_signed_out_then_login_ends_ok_and_updates_the_cache() {
    let fx = Fixture::new("signed-out");
    let mut p = Proc::new(&fx, "signed-out");
    p.init();
    let status = p.request("_rf/codex/status", json!({}));
    assert_eq!(status["result"], json!({"signedIn":false,"authMethod":"none"}));

    let attempt = p.login("codex_app_server");
    let ended = p.read_method("_rf/codex/login/ended");
    assert_eq!(ended, json!({"attemptId": attempt, "ok": true}));
    let status = p.request("_rf/codex/status", json!({}));
    assert_eq!(status["result"], json!({"signedIn":true,"authMethod":"chatgpt"}));
    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], true);
}

#[test]
fn chatgpt_login_does_not_start_a_login_child() {
    let fx = Fixture::new("chatgpt");
    let mut p = Proc::new(&fx, "chatgpt");
    p.init();
    let attempt = p.login("codex_app_server");
    let ended = p.read_method("_rf/codex/login/ended");
    assert_eq!(ended, json!({"attemptId": attempt, "ok": true}));
    let status = p.request("_rf/codex/status", json!({}));
    assert_eq!(status["result"], json!({"signedIn":true,"authMethod":"chatgpt"}));
}

#[test]
fn api_key_broken_and_old_version_are_fixed_login_errors() {
    for (scenario, code) in [
        ("api-key", "codex_auth_method_unsupported"),
        ("broken-status", "codex_unavailable"),
        ("broken-version", "codex_version_unsupported"),
        ("login-fails", "codex_unavailable"),
    ] {
        let fx = Fixture::new(scenario);
        let mut p = Proc::new(&fx, scenario);
        p.init();
        let attempt = p.login("codex_app_server");
        let ended = p.read_method("_rf/codex/login/ended");
        assert_eq!(ended["attemptId"], attempt, "{scenario}");
        assert_eq!(ended["ok"], false, "{scenario}");
        assert_eq!(ended["code"], code, "{scenario}");
        assert!(ended.get("localId").is_none(), "{scenario}");
        let status = p.request("_rf/codex/status", json!({}));
        if scenario == "login-fails" {
            assert_eq!(status["result"], json!({"signedIn":false,"authMethod":"none"}), "{scenario}");
        } else {
            assert_eq!(error_code(&status), (-32004, Some(code)), "{scenario}");
        }
    }
}

#[test]
fn slow_login_times_out_with_one_terminal_event() {
    let fx = Fixture::new("slow");
    let mut p = Proc::new(&fx, "slow");
    p.init();
    let attempt = p.login("codex_app_server");
    let ended = p.read_method("_rf/codex/login/ended");
    assert_eq!(ended, json!({"attemptId": attempt, "ok": false, "code": "codex_login_timeout"}));
}

#[test]
fn cancel_matches_only_the_named_attempt_and_ends_once() {
    let fx = Fixture::new("cancel");
    let mut p = Proc::new(&fx, "slow");
    p.init();
    let attempt = p.login("codex_app_server");
    let foreign = format!("a_{}", "0".repeat(32));
    let no_op = p.request("_rf/codex/login/cancel", json!({"attemptId": foreign}));
    assert_eq!(no_op["result"], json!({}));
    let cancelled = p.request("_rf/codex/login/cancel", json!({"attemptId": attempt}));
    assert_eq!(cancelled["result"], json!({}));
    let ended = p.read_method("_rf/codex/login/ended");
    assert_eq!(ended, json!({"attemptId": attempt, "ok": false, "code": "codex_login_cancelled"}));
    // A second cancel of the same (now ended) id is an idempotent no-op and emits no event.
    let again = p.request("_rf/codex/login/cancel", json!({"attemptId": attempt}));
    assert_eq!(again["result"], json!({}));
    let bad = p.request("_rf/codex/login/cancel", json!({"attemptId": "nope"}));
    assert_eq!(error_code(&bad), (-32602, Some("invalid_params")));
}

#[test]
fn set_connection_requires_sign_in_and_never_returns_ready_in_c1() {
    let fx = Fixture::new("set");
    let mut p = Proc::new(&fx, "signed-out");
    p.init();
    let signed_out = p.request("_rf/setConnection", json!({"kind":"codex_app_server","params":{}}));
    assert_eq!(error_code(&signed_out), (-32004, Some("codex_signin_required")));

    let attempt = p.login("codex_app_server");
    let _ = p.read_method("_rf/codex/login/ended");
    assert_attempt_id(&attempt);
    let signed_in = p.request("_rf/setConnection", json!({"kind":"codex_app_server","params":{}}));
    assert_eq!(error_code(&signed_in), (-32004, Some("unsupported")));
}

#[test]
fn strict_login_params_and_status_shape() {
    let fx = Fixture::new("strict");
    let mut p = Proc::new(&fx, "signed-out");
    p.init();
    let local = p.request("_rf/login", json!({"kind":"codex_app_server","localId":"x"}));
    assert_eq!(error_code(&local), (-32602, Some("invalid_params")));
    let extra = p.request("_rf/login", json!({"kind":"codex_app_server","x":1}));
    assert_eq!(error_code(&extra), (-32602, Some("invalid_params")));
    let bad_status = p.request("_rf/codex/status", json!({"x":1}));
    assert_eq!(error_code(&bad_status), (-32602, Some("invalid_params")));
}

#[test]
fn cross_namespace_cancel_is_a_no_op_and_the_original_attempt_continues() {
    let fx = Fixture::new("cross");
    let mut p = Proc::new(&fx, "signed-out");
    p.init();
    let claude = p.login("claude_code");
    let foreign = p.request("_rf/codex/login/cancel", json!({"attemptId": claude}));
    assert_eq!(foreign["result"], json!({}));
    let cancelled = p.request("_rf/claude/login/cancel", json!({"attemptId": claude}));
    assert_eq!(cancelled["result"], json!({}));
    let ended = p.read_method("_rf/claude/login/ended");
    assert_eq!(ended, json!({"attemptId": claude, "ok": false, "code": "claude_code_login_cancelled"}));
}
