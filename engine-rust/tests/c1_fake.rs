//! G4-C1 synthetic connection wire over the real `rf-engine-c1-test` child. No HOME store, Keychain,
//! network or real CLI is used: the fixture account store is in memory and the canary is synthetic.

#![cfg(feature = "test-provider")]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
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

    fn cwd(&self) -> String {
        fs::canonicalize(&self.root).unwrap().to_str().unwrap().to_owned()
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
    fn new(fx: &Fixture) -> Self {
        let mut child = Command::new(BIN)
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

    /// Sends `_rf/login`, returns its ack `attemptId`.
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

    fn new_session(&mut self, cwd: &str) -> String {
        let value = self.request("session/new", json!({"cwd":cwd}));
        value["result"]["sessionId"].as_str().unwrap().to_owned()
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

fn query_value<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    url.split_once('?')?.1.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

/// The encoded query must satisfy `open_url.rs`'s ADR 0003 contract for both login forms.
fn assert_authorize_common(url: &str) {
    assert!(url.starts_with("https://auth.openai.com/api/accounts/authorize?"), "{url}");
    assert_eq!(query_value(url, "ext_agent_host_id"), Some("urn%3Auuid%3A00000000-0000-4000-8000-000000000000"));
    assert_eq!(query_value(url, "response_type"), Some("code"));
    assert_eq!(query_value(url, "redirect_uri"), Some("http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback"));
    assert_eq!(
        query_value(url, "scope"),
        Some("openid%20profile%20email%20offline_access%20resource.invoke%20chatgpt.tokens.use.direct")
    );
    assert_eq!(query_value(url, "resource"), Some("https%3A%2F%2Fapi.openai.com%2Fv1"));
    assert_eq!(query_value(url, "code_challenge_method"), Some("S256"));
    for key in ["state", "nonce", "code_challenge"] {
        assert!(query_value(url, key).is_some_and(|value| !value.is_empty()), "{key} missing: {url}");
    }
    assert!(!url.contains('#') && !url.contains('@') && !url.contains("rfct_"), "{url}");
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

fn assert_no_canary(text: &str) {
    assert!(!text.contains("rfct_"), "a synthetic secret reached the wire");
    assert!(!text.contains("SYNTHETIC_CANARY"), "a synthetic secret reached the wire");
}

#[test]
fn capabilities_list_and_exact_params() {
    let fx = Fixture::new("cap");
    let mut p = Proc::new(&fx);
    p.init();
    let caps = p.request("_rf/connection/capabilities", json!({}));
    assert_eq!(caps["result"]["version"], 1);
    assert!(caps["result"]["kinds"][0].get("tools").is_none());
    let claude = capability_row(&caps["result"], "claude_code");
    assert_eq!((claude["canLogin"].as_bool(), claude["canChat"].as_bool()), (Some(true), Some(false)));
    assert_eq!(claude["executionPolicy"], "fixture");
    let codex = capability_row(&caps["result"], "codex_app_server");
    assert_eq!((codex["canLogin"].as_bool(), codex["canChat"].as_bool()), (Some(true), Some(false)));
    assert_eq!(codex["executionPolicy"], "fixture");

    let list = p.request("_rf/listConnections", json!({}));
    for kind in ["claude_code", "codex_app_server"] {
        let row = kind_row(&list["result"], kind);
        assert_eq!((row["available"].as_bool(), row["locked"].is_null()), (Some(true), true));
    }
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], false);
    assert_eq!(list["result"]["active"], json!({"seq":0,"kind":null,"state":"none"}));

    let bad = p.request("_rf/connection/capabilities", json!({"x":1}));
    assert_eq!(error_code(&bad), (-32602, Some("invalid_params")));
    let gone = p.request("_rf/chatgpt/login/start", json!({}));
    assert_eq!(gone["error"]["code"], -32601);
}

#[test]
fn codex_login_ack_open_url_then_ended_and_accounts() {
    let fx = Fixture::new("codex");
    let mut p = Proc::new(&fx);
    p.init();
    let attempt = p.login("codex_app_server");
    let opened = p.read_method("_rf/chatgpt/openUrl");
    assert_eq!(opened["attemptId"], attempt);
    let url = opened["url"].as_str().unwrap();
    assert_authorize_common(url);
    assert_eq!(query_value(url, "client_id"), Some("dynamic_agent_client"), "{url}");
    assert_eq!(query_value(url, "agent_name_hint"), Some("RF%20Code"), "{url}");
    assert_eq!(query_value(url, "login_hint"), None, "{url}");
    let ended = p.read_method("_rf/chatgpt/login/ended");
    assert_eq!(ended["attemptId"], attempt);
    assert_eq!(ended["ok"], true);
    assert!(ended.get("code").is_none());
    let local = ended["localId"].as_str().unwrap();
    assert_eq!(local.len(), 36, "a UUID-shaped localId");

    let accounts = p.request("_rf/chatgpt/accounts/list", json!({}));
    let rows = accounts["result"]["accounts"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["localId"], local);
    assert_eq!(rows[0]["label"], "Test account");
    assert_eq!(rows[0]["planEnabled"], true);
    assert_eq!(rows[0]["active"], true);
    for secret in ["sub", "client_id", "token", "clientId"] {
        assert!(rows[0].get(secret).is_none(), "{secret}");
    }
    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], true);
    assert_eq!(list["result"]["active"]["state"], "none", "login alone is not Ready");

    let renamed = p.request("_rf/chatgpt/accounts/rename", json!({"localId":local,"label":"Renamed"}));
    assert_eq!(renamed["result"], json!({}));
    let accounts = p.request("_rf/chatgpt/accounts/list", json!({}));
    assert_eq!(accounts["result"]["accounts"][0]["label"], "Renamed");

    let active = p.request("_rf/chatgpt/accounts/setActive", json!({"localId":local}));
    assert_eq!(active["result"]["state"], "none");
    let disconnected = p.request("_rf/disconnect", json!({"kind":"codex_app_server"}));
    assert_eq!(disconnected["result"]["state"], "none");
    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], true, "disconnect keeps tokens");

    let set = p.request("_rf/setConnection", json!({"kind":"codex_app_server","params":{"localId":local}}));
    assert_eq!(error_code(&set), (-32004, Some("unsupported")));
    assert_no_canary(&format!("{ended}{accounts}{list}{set}"));
}

#[test]
fn relogin_uses_an_issued_client_id_and_no_agent_name_hint() {
    let fx = Fixture::new("relogin");
    let mut p = Proc::new(&fx);
    p.init();
    let first = p.login("codex_app_server");
    let opened = p.read_method("_rf/chatgpt/openUrl");
    let url = opened["url"].as_str().unwrap();
    assert_authorize_common(url);
    assert_eq!(query_value(url, "client_id"), Some("dynamic_agent_client"), "{url}");
    assert_eq!(query_value(url, "agent_name_hint"), Some("RF%20Code"), "{url}");
    let ended = p.read_method("_rf/chatgpt/login/ended");
    assert_eq!(ended["attemptId"], first);
    let local = ended["localId"].as_str().unwrap().to_owned();

    let again = p.request("_rf/login", json!({"kind":"codex_app_server","localId":local}));
    assert!(again.get("error").is_none(), "{again}");
    let attempt = again["result"]["attemptId"].as_str().unwrap().to_owned();
    assert_attempt_id(&attempt);
    let opened = p.read_method("_rf/chatgpt/openUrl");
    assert_eq!(opened["attemptId"], attempt);
    let url = opened["url"].as_str().unwrap();
    assert_authorize_common(url);
    assert_eq!(query_value(url, "client_id"), Some("oaiapp_fixture"), "{url}");
    assert_eq!(query_value(url, "agent_name_hint"), None, "{url}");
    assert_eq!(query_value(url, "login_hint"), None, "{url}");
    let ended = p.read_method("_rf/chatgpt/login/ended");
    assert_eq!(ended["attemptId"], attempt);
    assert_eq!(ended["ok"], true);
    assert_eq!(ended["localId"], local, "relogin must keep the same local account");
    assert_no_canary(url);
}

#[test]
fn a_second_login_is_busy_and_cancel_ends_once() {
    let fx = Fixture::new("busy");
    let mut p = Proc::new(&fx);
    p.init();
    let first = p.login("codex_app_server");
    let busy = p.request("_rf/login", json!({"kind":"claude_code"}));
    assert_eq!(error_code(&busy), (-32001, Some("connection_busy")));
    let cancelled = p.request("_rf/chatgpt/login/cancel", json!({"attemptId":first}));
    assert_eq!(cancelled["result"], json!({}));
    let ended = p.read_method("_rf/chatgpt/login/ended");
    assert_eq!(ended["attemptId"], first);
    assert_eq!(ended["ok"], false);
    assert_eq!(ended["code"], "chatgpt_login_cancelled");
    // Late completion must not create an account.
    let accounts = p.request("_rf/chatgpt/accounts/list", json!({}));
    assert_eq!(accounts["result"]["accounts"].as_array().unwrap().len(), 0);
    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], false);
    // A finished id is an idempotent no-op.
    let again = p.request("_rf/chatgpt/login/cancel", json!({"attemptId":first}));
    assert_eq!(again["result"], json!({}));
}

#[test]
fn claude_login_has_no_open_url_and_cancel_ends() {
    let fx = Fixture::new("claude");
    let mut p = Proc::new(&fx);
    p.init();
    let attempt = p.login("claude_code");
    // The next message must be ended, never an openUrl.
    let value = p.read();
    assert_eq!(value["method"], "_rf/claude/login/ended", "{value}");
    assert_eq!(value["params"]["attemptId"], attempt);
    assert_eq!(value["params"]["ok"], true);

    let second = p.login("claude_code");
    let cancelled = p.request("_rf/claude/login/cancel", json!({"attemptId":second}));
    assert_eq!(cancelled["result"], json!({}));
    let ended = p.read_method("_rf/claude/login/ended");
    assert_eq!(ended["attemptId"], second);
    assert_eq!(ended["ok"], false);
    assert_eq!(ended["code"], "claude_code_login_cancelled");

    let wrong = p.request("_rf/login", json!({"kind":"claude_code","localId":"x"}));
    assert_eq!(error_code(&wrong), (-32602, Some("invalid_params")));
}

#[test]
fn sign_out_keeps_metadata_but_blocks_chat_and_clears_active() {
    let fx = Fixture::new("signout");
    let mut p = Proc::new(&fx);
    p.init();
    let attempt = p.login("codex_app_server");
    let ended = p.read_method("_rf/chatgpt/login/ended");
    let local = ended["localId"].as_str().unwrap().to_owned();
    assert_eq!(ended["attemptId"], attempt);
    let signout = p.request("_rf/chatgpt/accounts/signOut", json!({"localId":local}));
    assert_eq!(signout["result"], json!({"remoteRevoked":true,"localDeleted":true}));
    let list = p.request("_rf/listConnections", json!({}));
    assert_eq!(kind_row(&list["result"], "codex_app_server")["signedIn"], false);
    let set = p.request("_rf/setConnection", json!({"kind":"codex_app_server","params":{"localId":local}}));
    assert_eq!(error_code(&set), (-32004, Some("chatgpt_signin_required")));
    // Metadata remains for re-login; the fake registry still knows the localId.
    let relogin = p.request("_rf/login", json!({"kind":"codex_app_server","localId":local}));
    assert!(relogin["result"]["attemptId"].as_str().is_some_and(|id| id.starts_with("a_")));
    let _ = p.request("_rf/chatgpt/login/cancel", json!({"attemptId":relogin["result"]["attemptId"]}));
    assert_no_canary(&format!("{ended}{signout}{list}{set}{relogin}"));
}

#[test]
fn capabilities_and_login_ack_work_while_all_prompt_slots_are_busy() {
    let fx = Fixture::new("busy-gate");
    let mut p = Proc::new(&fx);
    p.init();
    let byok = p.request(
        "_rf/setConnection",
        json!({"kind":"byok","params":{"baseUrl":"https://synthetic.invalid/v1","model":"c1-synthetic"}}),
    );
    assert_eq!(byok["result"]["state"], "ready");
    let mut sessions = Vec::new();
    for _ in 0..32 {
        sessions.push(p.new_session(&fx.cwd()));
    }
    for (index, session) in sessions.iter().enumerate() {
        p.send(json!({"jsonrpc":"2.0","id":1000 + index as u64,"method":"session/prompt",
            "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:slow]"}]}}));
    }
    let caps = p.request("_rf/connection/capabilities", json!({}));
    assert_eq!(caps["result"]["version"], 1, "{caps}");
    let login = p.request("_rf/login", json!({"kind":"claude_code"}));
    let attempt = login["result"]["attemptId"].as_str().unwrap().to_owned();
    assert_attempt_id(&attempt);
    let cancel = p.request("_rf/claude/login/cancel", json!({"attemptId":attempt}));
    assert_eq!(cancel["result"], json!({}));
    let ended = p.read_method("_rf/claude/login/ended");
    assert_eq!(ended["code"], "claude_code_login_cancelled");
}

#[test]
fn disconnect_cancels_a_running_turn() {
    let fx = Fixture::new("disconnect");
    let mut p = Proc::new(&fx);
    p.init();
    let byok = p.request(
        "_rf/setConnection",
        json!({"kind":"byok","params":{"baseUrl":"https://synthetic.invalid/v1","model":"c1-synthetic"}}),
    );
    assert_eq!(byok["result"]["state"], "ready", "{byok}");
    let session = p.new_session(&fx.cwd());
    let prompt_id = p.next;
    p.next += 1;
    p.send(json!({"jsonrpc":"2.0","id":prompt_id,"method":"session/prompt",
        "params":{"sessionId":session,"prompt":[{"type":"text","text":"[g2:slow]"}]}}));
    loop {
        let value = p.read();
        if value["method"] == "session/update" {
            break;
        }
    }
    let disconnected = p.request("_rf/disconnect", json!({"kind":"byok"}));
    assert_eq!(disconnected["result"]["state"], "none");
    loop {
        let value = p.read();
        if value["id"] == json!(prompt_id) {
            assert_eq!(value["result"]["stopReason"], "cancelled");
            break;
        }
    }
    // A login-kind disconnect with no active login connection keeps the current Status.
    let claude = p.request("_rf/disconnect", json!({"kind":"claude_code"}));
    assert_eq!((&claude["result"]["kind"], &claude["result"]["state"]), (&Value::Null, &json!("none")));
}

#[test]
fn strict_params_never_echo_a_request_value() {
    let fx = Fixture::new("strict");
    let mut p = Proc::new(&fx);
    p.init();
    let canary = "rfct_C1_REQUEST_CANARY";
    for (method, params) in [
        ("_rf/login", json!({"kind":"byok"})),
        ("_rf/login", json!({"kind":"codex_app_server","extra":1})),
        ("_rf/login", json!({"kind":"codex_app_server","localId":1})),
        ("_rf/login", json!({"kind":canary})),
        ("_rf/chatgpt/accounts/setActive", json!({"localId":canary,"extra":1})),
        ("_rf/chatgpt/login/cancel", json!({"attemptId":"a_short"})),
        ("_rf/claude/login/cancel", json!({"attemptId":format!("a_{}", "A".repeat(32))})),
    ] {
        let value = p.request(method, params);
        assert_eq!(error_code(&value), (-32602, Some("invalid_params")), "{method}");
        assert!(!value.to_string().contains(canary));
    }
    // A well-formed but unknown localId is a registry lookup failure, not invalid syntax.
    let unknown = p.request("_rf/chatgpt/accounts/signOut", json!({"localId":canary}));
    assert_eq!(error_code(&unknown), (-32004, Some("chatgpt_signin_required")));
    assert!(!unknown.to_string().contains(canary));
}

#[test]
fn the_fixture_writes_no_files_and_no_secret_reaches_output() {
    let fx = Fixture::new("nosave");
    let mut p = Proc::new(&fx);
    p.init();
    let attempt = p.login("codex_app_server");
    let opened = p.read_method("_rf/chatgpt/openUrl");
    let ended = p.read_method("_rf/chatgpt/login/ended");
    let accounts = p.request("_rf/chatgpt/accounts/list", json!({}));
    let text = format!("{attempt}{opened}{ended}{accounts}");
    assert_no_canary(&text);
    drop(p);
    fn walk(path: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            out.push(entry.path());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), out);
            }
        }
    }
    let mut files = Vec::new();
    walk(&fx.home, &mut files);
    assert!(files.is_empty(), "the fake store wrote to HOME: {files:?}");
}
