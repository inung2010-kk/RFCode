//! Independent raw-NDJSON G4-C1 probes. Every exchange crosses a real fake-child pipe and the
//! public EngineClient; no production parser is copied into the test and no provider is opened.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rf_code_state::{
    AppState, AttemptId, Capabilities, CodexAuth, CodexKey, Command, ConnectTarget, ConnectionAction,
    ConnectionFailure, ConnectionOutcome, ConnectionState, ConnectionStatus, EngineEvent, EngineStop, ExecutionPolicy,
    Folder, FolderIdentity, Generation, Input, KindCapability, OpId, Provider, ReplyBody, ReplyError, RequestId,
    WorkspaceInfo,
};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits, EventReceiver};
use serde_json::{Value, json};

const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";
const RAW_READY: &str = r#"{"seq":0,"kind":"claude_code","state":"ready","model":"fixture"}"#;
const RAW_CAPS: &str =
    r#"{"version":2,"kinds":[{"kind":"claude_code","canLogin":true,"canChat":true,"executionPolicy":"fixture"}]}"#;
const RAW_LIST: &str = r#"{"kinds":[{"kind":"claude_code","label":"Claude Code","available":true,"locked":null,"signedIn":true}],"active":{"seq":0,"kind":"claude_code","state":"ready"}}"#;
const RAW_CODEX_STATUS: &str = r#"{"signedIn":true,"authMethod":"chatgpt"}"#;
static NEXT: AtomicU64 = AtomicU64::new(0);

fn attempt() -> AttemptId {
    AttemptId::parse(ATTEMPT).unwrap()
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// One response per request, with __ID__ replaced by the actual wire id. The fake waits for
/// stdin EOF after its last fixture; no sleeps, network, credentials or inherited provider CLI.
struct Probe {
    client: EngineClient,
    events: EventReceiver,
    dir: PathBuf,
}

impl Probe {
    fn new(lines: &[String]) -> Self {
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rf-g4c1-wire-{}-{serial}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut script = "#!/bin/sh\nset -eu\n".to_owned();
        for line in lines {
            script.push_str(&format!(
                "IFS= read -r line || exit 0\nprintf '%s\\n' \"$line\" >> {}\nid=$(printf '%s' \"$line\" | /usr/bin/sed -E 's/\"params\":.*//; s/.*\"id\":([0-9]+).*/\\1/')\nprintf '%s\\n' {} | /usr/bin/sed \"s/__ID__/$id/g\"\n",
                shell_quote(dir.join("requests.ndjson").to_str().unwrap()), shell_quote(line),
            ));
        }
        script.push_str("while IFS= read -r line; do :; done\n");
        let path = dir.join("fake-engine.sh");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let limits = EngineLimits { request_timeout: Duration::from_secs(3), ..EngineLimits::default() };
        let mut client = EngineClient::spawn(EngineConfig::for_test(path, &dir, Generation(1), limits)).unwrap();
        let events = client.take_events().unwrap();
        Self { client, events, dir }
    }

    fn next(&self) -> EngineEvent {
        match self.events.recv_timeout(Duration::from_secs(5)).expect("bounded fake-child event") {
            Input::Engine { generation: Generation(1), event } => event,
            other => panic!("unexpected event {other:?}"),
        }
    }

    fn exchange(&mut self, command: Command) -> Result<ReplyBody, ReplyError> {
        self.client.send(command).unwrap();
        match self.next() {
            EngineEvent::Reply { result, .. } => result,
            other => panic!("expected typed reply, got {other:?}"),
        }
    }

    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.dir.join("requests.ndjson"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let report = self.client.shutdown(Duration::from_secs(2));
        // Assertions during unwinding must not cause a second panic.
        if !std::thread::panicking() {
            assert_eq!(report.joined_threads, 5, "every fake worker joined");
        }
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

#[derive(Clone, Copy, Debug)]
enum ResultKind {
    List,
    Caps,
    Status,
    Ack,
    Cancel,
    CodexStatus,
}

impl ResultKind {
    const ALL: [Self; 6] = [Self::List, Self::Caps, Self::Status, Self::Ack, Self::Cancel, Self::CodexStatus];

    fn command(self, op: OpId) -> Command {
        let generation = Generation(1);
        match self {
            Self::List => Command::ListConnections { generation, op },
            Self::Caps => Command::ConnectionCapabilities { generation, op },
            Self::Status => {
                Command::SetConnection { generation, op, target: ConnectTarget::ClaudeCode { model: None } }
            }
            Self::Ack => Command::Login { generation, op, provider: Provider::ClaudeCode },
            Self::Cancel => Command::CancelLogin { generation, op, provider: Provider::ClaudeCode, attempt: attempt() },
            Self::CodexStatus => Command::CodexStatus { generation, op },
        }
    }

    fn raw(self) -> String {
        match self {
            Self::List => RAW_LIST.into(),
            Self::Caps => RAW_CAPS.into(),
            Self::Status => RAW_READY.into(),
            Self::Ack => json!({"attemptId": ATTEMPT}).to_string(),
            Self::Cancel => "{}".into(),
            Self::CodexStatus => RAW_CODEX_STATUS.into(),
        }
    }
}

fn result_line(raw: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":__ID__,"result":{raw}}}"#)
}

fn error_line(raw: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":__ID__,"error":{raw}}}"#)
}

fn reject_results(cases: Vec<(ResultKind, String)>) {
    let lines: Vec<_> = cases.iter().map(|(_, raw)| result_line(raw)).collect();
    let mut probe = Probe::new(&lines);
    for (i, (kind, raw)) in cases.into_iter().enumerate() {
        probe.client.send(kind.command(OpId(i as u64 + 1))).unwrap();
        let mut event = probe.next();
        if matches!(event, EngineEvent::Reply { result: Err(ReplyError::Closed), .. }) {
            event = probe.next();
        }
        match event {
            EngineEvent::Reply { result: Err(ReplyError::Remote { code: -32603, message }), .. }
                if message == "invalid connection result" => {}
            EngineEvent::Stopped(EngineStop::ProtocolViolation) => {
                // In particular a JSON null result is refused at the envelope boundary.
                if i + 1 < lines.len() {
                    probe = Probe::new(&lines[i + 1..]);
                }
            }
            other => panic!("case {i} {kind:?} accepted {raw}: {other:?}"),
        }
    }
}

fn nested<'a>(value: &'a mut Value, path: &[&str]) -> &'a mut Value {
    let mut cursor = value;
    for key in path {
        cursor = if *key == "0" { &mut cursor[0] } else { &mut cursor[*key] };
    }
    cursor
}

#[test]
fn exact_requests_and_typed_results_cover_every_c1_control_method() {
    let generation = Generation(1);
    let op = OpId(17);
    let mut cases = vec![
        (Command::ListConnections { generation, op }, "_rf/listConnections", json!({}), ResultKind::List.raw()),
        (
            Command::ConnectionCapabilities { generation, op },
            "_rf/connection/capabilities",
            json!({}),
            ResultKind::Caps.raw(),
        ),
        (Command::CodexStatus { generation, op }, "_rf/codex/status", json!({}), ResultKind::CodexStatus.raw()),
    ];
    // C1 r8: only Claude Code signs in through RF Code (Codex: see
    // `codex_login_and_cancel_are_refused_before_any_write`).
    cases.push((
        Command::Login { generation, op, provider: Provider::ClaudeCode },
        "_rf/login",
        json!({"kind":"claude_code"}),
        ResultKind::Ack.raw(),
    ));
    cases.push((
        Command::CancelLogin { generation, op, provider: Provider::ClaudeCode, attempt: attempt() },
        "_rf/claude/login/cancel",
        json!({"attemptId":ATTEMPT}),
        "{}".into(),
    ));
    for provider in Provider::ALL {
        cases.push((
            Command::Disconnect { generation, op, provider },
            "_rf/disconnect",
            json!({"kind":provider.wire()}),
            ResultKind::Status.raw(),
        ));
    }
    for model in [None, Some("fixture-model".to_owned())] {
        for target in
            [ConnectTarget::ClaudeCode { model: model.clone() }, ConnectTarget::Codex { model: model.clone() }]
        {
            let mut params = json!({});
            if let Some(model) = &model {
                params["model"] = json!(model);
            }
            let expected = json!({"kind":target.provider().wire(),"params":params});
            cases.push((
                Command::SetConnection { generation, op, target },
                "_rf/setConnection",
                expected,
                ResultKind::Status.raw(),
            ));
        }
    }
    let lines: Vec<_> = cases.iter().map(|(_, _, _, raw)| result_line(raw)).collect();
    let mut probe = Probe::new(&lines);
    for (command, _, _, _) in &cases {
        assert!(probe.exchange(command.clone()).is_ok());
    }
    let requests = probe.requests();
    assert_eq!(requests.len(), cases.len());
    for (request, (_, method, params, _)) in requests.iter().zip(cases) {
        assert_eq!(request.as_object().unwrap().len(), 4);
        assert_eq!(request["jsonrpc"], "2.0");
        assert!(request["id"].is_u64());
        assert_eq!(request["method"], method);
        assert_eq!(request["params"], params);
    }
}

#[test]
fn valid_result_fields_are_preserved_without_promoting_sign_in_to_ready() {
    let lines: Vec<_> = ResultKind::ALL.iter().map(|kind| result_line(&kind.raw())).collect();
    let mut probe = Probe::new(&lines);
    for (i, kind) in ResultKind::ALL.into_iter().enumerate() {
        let result = probe.exchange(kind.command(OpId(i as u64))).unwrap();
        match (kind, result) {
            (ResultKind::List, ReplyBody::Connections { kinds, active }) => {
                assert_eq!(kinds.len(), 1);
                assert_eq!(kinds[0].signed_in, Some(true));
                assert_eq!(active.seq, 0);
                assert_eq!(active.state, ConnectionState::Ready);
            }
            (ResultKind::Caps, ReplyBody::Capabilities(kinds)) => {
                assert_eq!(kinds.len(), 1);
                assert!(kinds[0].can_login && kinds[0].can_chat);
                assert_eq!(kinds[0].policy, ExecutionPolicy::Fixture);
            }
            (ResultKind::Status, ReplyBody::ConnectionChanged(active)) => {
                assert_eq!(active.model.as_deref(), Some("fixture"));
                assert_eq!(active.key_hint, None);
            }
            (ResultKind::Ack, ReplyBody::LoginStarted { attempt: id }) => assert_eq!(id, attempt()),
            (ResultKind::Cancel, ReplyBody::LoginCancelled) => {}
            (ResultKind::CodexStatus, ReplyBody::CodexStatus { signed_in: true }) => {}
            other => panic!("incorrect typed result: {other:?}"),
        }
    }
}

#[test]
fn unknown_fields_are_rejected_at_every_result_object_depth() {
    let paths: &[(ResultKind, &[&str])] = &[
        (ResultKind::List, &[]),
        (ResultKind::List, &["kinds", "0"]),
        (ResultKind::List, &["active"]),
        (ResultKind::Caps, &[]),
        (ResultKind::Caps, &["kinds", "0"]),
        (ResultKind::Status, &[]),
        (ResultKind::Ack, &[]),
        (ResultKind::Cancel, &[]),
        (ResultKind::CodexStatus, &[]),
    ];
    reject_results(
        paths
            .iter()
            .map(|(kind, path)| {
                let mut value: Value = serde_json::from_str(&kind.raw()).unwrap();
                nested(&mut value, path)["unexpected"] = json!("synthetic canary");
                (*kind, value.to_string())
            })
            .collect(),
    );
}

#[test]
fn duplicate_and_escaped_duplicate_result_keys_are_rejected() {
    let fields = [
        (ResultKind::List, "kinds"),
        (ResultKind::List, "available"),
        (ResultKind::List, "seq"),
        (ResultKind::Caps, "version"),
        (ResultKind::Caps, "canChat"),
        (ResultKind::Status, "state"),
        (ResultKind::Ack, "attemptId"),
        (ResultKind::CodexStatus, "signedIn"),
        (ResultKind::CodexStatus, "authMethod"),
    ];
    let mut cases: Vec<_> = fields
        .into_iter()
        .map(|(kind, key)| {
            let needle = format!("\"{key}\":");
            (kind, kind.raw().replacen(&needle, &format!("\"{key}\":null,{needle}"), 1))
        })
        .collect();
    cases.push((ResultKind::Caps, RAW_CAPS.replace("\"canChat\":true", r#""can\u0043hat":true,"canChat":true"#)));
    cases.push((ResultKind::Status, RAW_READY.replace("\"state\":", r#""st\u0061te":"ready","state":"#)));
    reject_results(cases);
}

#[test]
fn required_result_fields_and_root_object_types_are_enforced() {
    let fields: &[(ResultKind, &[&str], &[&str])] = &[
        (ResultKind::List, &[], &["kinds", "active"]),
        (ResultKind::List, &["kinds", "0"], &["kind", "label", "available"]),
        (ResultKind::Caps, &[], &["version", "kinds"]),
        (ResultKind::Caps, &["kinds", "0"], &["kind", "canLogin", "canChat", "executionPolicy"]),
        (ResultKind::Status, &[], &["seq", "state"]),
        (ResultKind::Ack, &[], &["attemptId"]),
        (ResultKind::CodexStatus, &[], &["signedIn", "authMethod"]),
    ];
    let mut cases = vec![];
    for (kind, path, keys) in fields {
        for key in *keys {
            let mut value: Value = serde_json::from_str(&kind.raw()).unwrap();
            nested(&mut value, path).as_object_mut().unwrap().remove(*key);
            cases.push((*kind, value.to_string()));
        }
    }
    for kind in ResultKind::ALL {
        for raw in ["null", "[]", "true", "0", "\"object\""] {
            // Positional struct-array acceptance is isolated in G4C1-SWIFT4-4 below.
            if raw == "[]" && matches!(kind, ResultKind::Cancel) {
                continue;
            }
            cases.push((kind, raw.into()));
        }
    }
    reject_results(cases);
}

#[test]
fn wrong_result_field_types_are_rejected_without_coercion() {
    let fields: &[(ResultKind, &[&str], &str, Value)] = &[
        (ResultKind::List, &[], "kinds", json!({})),
        (ResultKind::List, &["kinds", "0"], "available", json!("true")),
        (ResultKind::List, &["kinds", "0"], "signedIn", json!(1)),
        (ResultKind::List, &["kinds", "0"], "locked", json!(false)),
        (ResultKind::List, &["active"], "state", json!(true)),
        (ResultKind::Caps, &[], "version", json!("1")),
        (ResultKind::Caps, &["kinds", "0"], "canLogin", json!(1)),
        (ResultKind::Caps, &["kinds", "0"], "canChat", json!("true")),
        (ResultKind::Caps, &["kinds", "0"], "executionPolicy", json!([])),
        (ResultKind::Status, &[], "seq", json!("0")),
        (ResultKind::Status, &[], "kind", json!(1)),
        (ResultKind::Status, &[], "code", json!(false)),
        (ResultKind::Status, &[], "model", json!({})),
        (ResultKind::Status, &[], "keyHint", json!([])),
        (ResultKind::Ack, &[], "attemptId", json!(null)),
        (ResultKind::CodexStatus, &[], "signedIn", json!("true")),
        (ResultKind::CodexStatus, &[], "authMethod", json!(1)),
    ];
    reject_results(
        fields
            .iter()
            .map(|(kind, path, key, wrong)| {
                let mut value: Value = serde_json::from_str(&kind.raw()).unwrap();
                nested(&mut value, path)[*key] = wrong.clone();
                (*kind, value.to_string())
            })
            .collect(),
    );
}

#[test]
fn out_of_range_seq_unknown_state_and_invalid_attempt_ids_are_rejected() {
    let mut cases = vec![];
    for seq in ["-1", "0.5", "18446744073709551616", "true", "null"] {
        cases.push((ResultKind::Status, RAW_READY.replace("\"seq\":0", &format!("\"seq\":{seq}"))));
    }
    for state in ["Ready", "connected", "signed_in", ""] {
        cases.push((ResultKind::Status, RAW_READY.replace("\"ready\"", &json!(state).to_string())));
    }
    for id in [
        "a_1",
        "A_0123456789abcdef0123456789abcdef",
        "a_0123456789ABCDEF0123456789abcdef",
        "a_0123456789abcdef0123456789abcdef0",
    ] {
        cases.push((ResultKind::Ack, json!({"attemptId":id}).to_string()));
    }
    cases.push((ResultKind::Status, RAW_READY.replace("\"claude_code\"", "null")));
    cases.push((ResultKind::Status, RAW_READY.replace("\"state\":", "\"code\":\"unsupported\",\"state\":")));
    reject_results(cases);
}

#[test]
fn result_labels_enforce_utf8_byte_limit_and_control_character_rejection() {
    let mut cases = vec![];
    for field in ["model"] {
        for bad in ["x".repeat(257), "가".repeat(86), "line\nbreak".into(), "\0".into()] {
            let mut value: Value = serde_json::from_str(RAW_READY).unwrap();
            value[field] = json!(bad);
            cases.push((ResultKind::Status, value.to_string()));
        }
    }
    reject_results(cases);
    let mut value: Value = serde_json::from_str(RAW_READY).unwrap();
    value["model"] = json!("가".repeat(85) + "x");
    let mut probe = Probe::new(&[result_line(&value.to_string())]);
    let ReplyBody::ConnectionChanged(status) = probe.exchange(ResultKind::Status.command(OpId(1))).unwrap() else {
        panic!("status")
    };
    assert_eq!(status.model.unwrap().len(), 256);
}

#[test]
fn duplicate_registry_entries_are_rejected() {
    let mut cases = vec![];
    for (kind, key) in [(ResultKind::List, "kinds"), (ResultKind::Caps, "kinds")] {
        let mut value: Value = serde_json::from_str(&kind.raw()).unwrap();
        let duplicate = value[key][0].clone();
        value[key].as_array_mut().unwrap().push(duplicate);
        cases.push((kind, value.to_string()));
    }
    reject_results(cases);
}

fn note(method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#)
}

fn reject_notes(cases: Vec<(String, String)>) {
    for (method, raw) in cases {
        let mut probe = Probe::new(&[note(&method, &raw)]);
        probe.client.send(ResultKind::List.command(OpId(1))).unwrap();
        loop {
            match probe.next() {
                EngineEvent::Reply { result: Err(ReplyError::Closed), .. } => {}
                EngineEvent::Stopped(EngineStop::ProtocolViolation) => break,
                other => panic!("malformed {method} {raw} escaped as {other:?}"),
            }
        }
    }
}

fn valid_notes() -> Vec<(&'static str, Value)> {
    vec![
        ("_rf/connection", serde_json::from_str(RAW_READY).unwrap()),
        ("_rf/claude/login/ended", json!({"attemptId":ATTEMPT,"ok":true})),
        ("_rf/claude/login/ended", json!({"attemptId":ATTEMPT,"ok":false,"code":"claude_code_login_timeout"})),
    ]
}

#[test]
fn exact_notification_fields_arrive_as_their_distinct_typed_events() {
    let lines: Vec<_> = valid_notes().into_iter().map(|(method, value)| note(method, &value.to_string())).collect();
    let mut probe = Probe::new(&lines);
    for i in 0..3 {
        probe.client.send(ResultKind::List.command(OpId(i))).unwrap();
        match (i, probe.next()) {
            (0, EngineEvent::Connection(status)) => assert_eq!(status.state, ConnectionState::Ready),
            (1, EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: id, ok: true, code: None }) => {
                assert_eq!(id, attempt());
            }
            (2, EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: id, ok: false, code }) => {
                assert_eq!(id, attempt());
                assert_eq!(code.as_deref(), Some("claude_code_login_timeout"));
            }
            other => panic!("incorrect typed event {other:?}"),
        }
    }
}

#[test]
fn unknown_notification_fields_fail_the_engine_generation_closed() {
    reject_notes(
        valid_notes()
            .into_iter()
            .map(|(method, mut value)| {
                value["unexpected"] = json!(true);
                (method.into(), value.to_string())
            })
            .collect(),
    );
}

#[test]
fn duplicate_and_escaped_duplicate_notification_keys_fail_closed() {
    let mut cases = vec![];
    for (method, value) in valid_notes() {
        let key = if method == "_rf/connection" { "state" } else { "attemptId" };
        let raw = value.to_string();
        let needle = format!("\"{key}\":");
        cases.push((method.into(), raw.replacen(&needle, &format!("\"{key}\":null,{needle}"), 1)));
    }
    cases.push(("_rf/connection".into(), RAW_READY.replace("\"seq\":0", r#""s\u0065q":0,"seq":0"#)));
    reject_notes(cases);
}

#[test]
fn missing_required_notification_fields_and_nonobject_params_fail_closed() {
    let mut cases = vec![];
    for (method, value) in valid_notes() {
        let required = if method == "_rf/connection" { vec!["seq", "state"] } else { vec!["attemptId", "ok"] };
        for key in required {
            let mut bad = value.clone();
            bad.as_object_mut().unwrap().remove(key);
            cases.push((method.into(), bad.to_string()));
        }
        for raw in ["null", "[]", "false", "1", "\"params\""] {
            cases.push((method.into(), raw.into()));
        }
    }
    reject_notes(cases);
}

#[test]
fn wrong_notification_field_types_fail_closed() {
    let mut cases = vec![];
    for (method, value) in valid_notes() {
        for key in value.as_object().unwrap().keys() {
            let mut bad = value.clone();
            bad[key] = json!({"wrong":"type"});
            cases.push((method.into(), bad.to_string()));
        }
    }
    reject_notes(cases);
}

#[test]
fn login_end_success_failure_and_provider_specific_fields_are_enforced() {
    let mut cases = vec![];
    for method in ["_rf/claude/login/ended"] {
        for value in [
            json!({"attemptId":ATTEMPT,"ok":true,"code":"unsupported"}),
            json!({"attemptId":ATTEMPT,"ok":false}),
            json!({"attemptId":ATTEMPT,"ok":false,"code":"Bad code!"}),
            json!({"attemptId":ATTEMPT,"ok":false,"code":"unsupported","localId":"x"}),
            json!({"attemptId":"a_bad","ok":true}),
        ] {
            cases.push((method.into(), value.to_string()));
        }
    }
    cases.push(("_rf/claude/login/ended".into(), json!({"attemptId":ATTEMPT,"ok":true,"localId":"x"}).to_string()));
    reject_notes(cases);
}

#[test]
fn unknown_status_and_login_failure_codes_stay_errors_and_never_ready() {
    let code = "future_provider_error";
    let raw = json!({"seq":1,"kind":"claude_code","state":"error","code":code}).to_string();
    let lines = [
        result_line(&raw),
        note("_rf/connection", &raw),
        note("_rf/claude/login/ended", &json!({"attemptId":ATTEMPT,"ok":false,"code":code}).to_string()),
    ];
    let mut probe = Probe::new(&lines);
    let ReplyBody::ConnectionChanged(status) = probe.exchange(ResultKind::Status.command(OpId(1))).unwrap() else {
        panic!("error status")
    };
    assert_eq!(status.state, ConnectionState::Error);
    assert_eq!(ConnectionFailure::Code(status.code.unwrap()).known_code(), None);
    probe.client.send(ResultKind::List.command(OpId(2))).unwrap();
    assert!(matches!(probe.next(), EngineEvent::Connection(ConnectionStatus { state: ConnectionState::Error, .. })));
    probe.client.send(ResultKind::List.command(OpId(3))).unwrap();
    let EngineEvent::LoginEnded { ok, code: Some(code), .. } = probe.next() else { panic!("login failure") };
    assert!(!ok);
    assert_eq!(ConnectionFailure::Code(code).known_code(), None);
}

#[test]
fn rpc_connection_errors_drop_provider_text_and_unknown_codes_have_no_known_mapping() {
    let errors = [
        r#"{"code":-32004,"message":"SYNTHETIC_PROVIDER_TEXT","data":{"code":"future_provider_error"}}"#,
        r#"{"code":-32004,"message":"SYNTHETIC_PROVIDER_TEXT","data":{"code":"Bad code!"}}"#,
        r#"{"code":-32601,"message":"SYNTHETIC_PROVIDER_TEXT"}"#,
    ];
    let mut probe = Probe::new(&errors.map(error_line));
    for (i, expected) in [Some("future_provider_error"), None, None].into_iter().enumerate() {
        let result = probe.exchange(ResultKind::Caps.command(OpId(i as u64)));
        assert!(!format!("{result:?}").contains("SYNTHETIC_PROVIDER_TEXT"));
        let Err(ReplyError::Connection { data, .. }) = result else { panic!("connection error") };
        assert_eq!(data.as_deref(), expected);
        if let Some(code) = data {
            assert_eq!(ConnectionFailure::Code(code).known_code(), None);
        }
    }
}

fn ready_with_pending_caps() -> (AppState, OpId) {
    let mut state = AppState::new();
    let folder = Folder {
        path: "/synthetic/g4c1".into(),
        identity: FolderIdentity { dev: "1".into(), ino: "42".into(), birth_sec: "1700000000".into(), birth_nsec: 0 },
    };
    state.reduce(Input::OpenFolder { folder: folder.clone(), now_ms: 0 });
    let mut commands = state.reduce(Input::SavesFlushed { ok: true });
    let mut caps = None;
    while let Some(command) = commands.pop() {
        let (op, body) = match command {
            Command::Initialize { op, .. } => (op, ReplyBody::Initialized),
            Command::OpenWorkspace { op, .. } => {
                (op, ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: folder.clone(), branch: None }))
            }
            Command::NewSession { op, .. } => (op, ReplyBody::SessionCreated { session_id: "s_fixture".into() }),
            Command::ListConnections { op, .. } => (
                op,
                ReplyBody::Connections {
                    kinds: vec![],
                    active: ConnectionStatus {
                        seq: 0,
                        kind: Some("claude_code".into()),
                        state: ConnectionState::Ready,
                        code: None,
                        model: None,
                        key_hint: None,
                    },
                },
            ),
            Command::ConnectionCapabilities { op, .. } => {
                caps = Some(op);
                continue;
            }
            _ => continue,
        };
        commands.extend(
            state.reduce(Input::Engine {
                generation: Generation(1),
                event: EngineEvent::Reply { op, result: Ok(body) },
            }),
        );
    }
    state.reduce(Input::SetDraft("synthetic question".into()));
    assert!(state.session_id().is_some());
    (state, caps.unwrap())
}

#[test]
fn wire_capabilities_method_not_found_becomes_unavailable_in_the_reducer() {
    let (mut state, op) = ready_with_pending_caps();
    let mut probe = Probe::new(&[error_line(r#"{"code":-32601,"message":"Method not found"}"#)]);
    let result = probe.exchange(ResultKind::Caps.command(op));
    state.reduce(Input::Engine { generation: Generation(1), event: EngineEvent::Reply { op, result } });
    assert_eq!(state.capabilities(), &Capabilities::Unavailable);
    assert!(!state.can_send());
    assert!(!state.reduce(Input::Submit { now_ms: 1 }).iter().any(|c| matches!(c, Command::Prompt { .. })));
}

#[test]
fn c1r1_fix2_codex_project_and_protocol_errors_cross_wire_and_remain_failures() {
    let codes = ["codex_project_required", "codex_protocol_incompatible"];
    let lines = codes.map(|code| {
        error_line(&json!({"code":-32004,"message":"SYNTHETIC_PROVIDER_TEXT","data":{"code":code}}).to_string())
    });
    let mut probe = Probe::new(&lines);
    let (mut state, caps) = ready_with_pending_caps();
    state.reduce(Input::Engine {
        generation: Generation(1),
        event: EngineEvent::Reply {
            op: caps,
            result: Ok(ReplyBody::Capabilities(vec![KindCapability {
                kind: "codex_app_server".into(),
                can_login: false,
                can_chat: false,
                policy: ExecutionPolicy::Disabled,
            }])),
        },
    });
    for code in codes {
        let commands = state.reduce(Input::CheckCodex);
        let [command @ Command::CodexStatus { op, .. }] = commands.as_slice() else { panic!("one status check") };
        let result = probe.exchange(command.clone());
        assert_eq!(result, Err(ReplyError::Connection { code: -32004, data: Some(code.into()) }));
        let out =
            state.reduce(Input::Engine { generation: Generation(1), event: EngineEvent::Reply { op: *op, result } });
        assert!(out.is_empty(), "failure never triggers another request");
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
        let failure = ConnectionFailure::Code(code.into());
        assert_eq!(failure.known_code(), Some(code));
        assert_eq!(
            state.connection_outcome(),
            Some(&ConnectionOutcome::Failed { action: ConnectionAction::CheckCodex, failure }),
        );
        assert!(!state.can_send());
    }
}

#[test]
fn tools_future_or_malformed_execution_policy_never_enables_chat() {
    for policy in [json!("tools"), json!("future_policy"), json!(null), json!(true), json!(1)] {
        let (mut state, op) = ready_with_pending_caps();
        let mut caps: Value = serde_json::from_str(RAW_CAPS).unwrap();
        caps["kinds"][0]["executionPolicy"] = policy;
        let mut probe = Probe::new(&[result_line(&caps.to_string())]);
        let result = probe.exchange(ResultKind::Caps.command(op));
        assert!(result.is_err());
        state.reduce(Input::Engine { generation: Generation(1), event: EngineEvent::Reply { op, result } });
        assert_eq!(state.capabilities(), &Capabilities::Unavailable);
        assert!(!state.active_capability().is_some_and(|c| c.can_chat));
        assert!(!state.can_send());
    }
}

#[test]
fn other_capability_versions_are_incompatible_and_missing_can_chat_fails_closed() {
    let versions = [0, 1, 3, u64::MAX];
    let lines: Vec<_> = versions
        .iter()
        .map(|version| {
            let mut value: Value = serde_json::from_str(RAW_CAPS).unwrap();
            value["version"] = json!(version);
            result_line(&value.to_string())
        })
        .collect();
    let mut probe = Probe::new(&lines);
    for (i, version) in versions.into_iter().enumerate() {
        let result = probe.exchange(ResultKind::Caps.command(OpId(i as u64 + 1)));
        assert_eq!(result, Ok(ReplyBody::CapabilitiesIncompatible), "version {version} must not fall back");
    }
    let mut cases = vec![];
    let mut value: Value = serde_json::from_str(RAW_CAPS).unwrap();
    value["kinds"][0].as_object_mut().unwrap().remove("canChat");
    cases.push((ResultKind::Caps, value.to_string()));
    reject_results(cases);
}

#[test]
fn duplicate_error_data_codes_must_fail_closed_instead_of_last_key_winning() {
    let raw = r#"{"code":-32004,"message":"Connection unavailable","data":{"code":"connection_locked","code":"unsupported"}}"#;
    let mut probe = Probe::new(&[error_line(raw)]);
    probe.client.send(ResultKind::Caps.command(OpId(1))).unwrap();
    loop {
        match probe.next() {
            EngineEvent::Reply { result: Err(ReplyError::Closed), .. } => {}
            EngineEvent::Stopped(EngineStop::ProtocolViolation) => break,
            other => panic!("duplicate error keys were accepted: {other:?}"),
        }
    }
}

#[test]
fn status_result_requires_kind_field_even_when_no_provider_is_active() {
    reject_results(vec![(ResultKind::Status, r#"{"seq":0,"state":"none"}"#.into())]);
}

#[test]
fn status_notification_requires_kind_field_even_when_no_provider_is_active() {
    reject_notes(vec![("_rf/connection".into(), r#"{"seq":0,"state":"none"}"#.into())]);
}

#[test]
fn positional_result_arrays_cannot_replace_exact_result_objects() {
    let cases = [
        (ResultKind::List, json!([[], [0, null, "none", null, null, null, null]])),
        (ResultKind::Caps, json!([1, []])),
        (ResultKind::Status, json!([0, "claude_code", "ready", null, null, null, null])),
        (ResultKind::Ack, json!([ATTEMPT])),
        (ResultKind::Cancel, json!([])),
        (ResultKind::CodexStatus, json!([true, "chatgpt"])),
    ];
    let mut accepted = vec![];
    for (kind, raw) in cases {
        let mut probe = Probe::new(&[result_line(&raw.to_string())]);
        probe.client.send(kind.command(OpId(1))).unwrap();
        if let EngineEvent::Reply { result: Ok(body), .. } = probe.next() {
            accepted.push((kind, body));
        }
    }
    assert!(accepted.is_empty(), "positional arrays accepted as objects: {accepted:?}");
}

#[test]
fn nested_positional_arrays_cannot_replace_capability_or_active_status_objects() {
    let cases = [
        (ResultKind::Caps, json!({"version":2,"kinds":[["claude_code",true,true,"fixture"]]})),
        (ResultKind::List, json!({"kinds":[],"active":[0,"claude_code","ready",null,null,null,null]})),
    ];
    let mut accepted = vec![];
    for (kind, raw) in cases {
        let mut probe = Probe::new(&[result_line(&raw.to_string())]);
        probe.client.send(kind.command(OpId(1))).unwrap();
        if let EngineEvent::Reply { result: Ok(body), .. } = probe.next() {
            accepted.push((kind, body));
        }
    }
    assert!(accepted.is_empty(), "nested positional arrays accepted: {accepted:?}");
}

#[test]
fn positional_notification_arrays_cannot_replace_exact_params_objects() {
    let cases = [
        ("_rf/connection", json!([0, "claude_code", "ready", null, null, null, null])),
        ("_rf/claude/login/ended", json!([ATTEMPT, true, null])),
    ];
    let mut accepted = vec![];
    for (method, raw) in cases {
        let mut probe = Probe::new(&[note(method, &raw.to_string())]);
        probe.client.send(ResultKind::List.command(OpId(1))).unwrap();
        let incoming = probe.next();
        if matches!(incoming, EngineEvent::Connection(_) | EngineEvent::LoginEnded { .. }) {
            accepted.push(method);
        }
    }
    assert!(accepted.is_empty(), "positional notification arrays accepted: {accepted:?}");
}

#[test]
fn deprecated_chatgpt_notifications_have_one_outcome_connection_features_off() {
    let cases = [
        ("_rf/chatgpt/openUrl", json!({"attemptId":ATTEMPT,"url":"https://example.invalid/"})),
        ("_rf/chatgpt/login/ended", json!({"attemptId":ATTEMPT,"ok":true})),
        ("_rf/chatgpt/accounts/changed", json!([1, 2])),
        ("_rf/chatgpt/future", json!(null)),
        // C1 r8: the removed Codex login family is an older protocol too, never a login end.
        ("_rf/codex/login/ended", json!({"attemptId":ATTEMPT,"ok":true})),
        ("_rf/codex/login/ended", json!({"attemptId":ATTEMPT,"ok":false,"code":"unsupported"})),
        ("_rf/codex/login/cancel", json!({"attemptId":ATTEMPT})),
        ("_rf/codex/login/future", json!([1])),
    ];
    for (method, raw) in cases {
        let mut probe = Probe::new(&[note(method, &raw.to_string())]);
        probe.client.send(ResultKind::List.command(OpId(1))).unwrap();
        let incoming = probe.next();
        assert!(matches!(incoming, EngineEvent::ConnectionIncompatible), "{method} gave {incoming:?}");
    }
}

#[test]
fn codex_login_and_cancel_are_refused_before_any_write() {
    // C1 r8: the user signs the Codex CLI in with `codex login` in Terminal. The client refuses
    // a Codex login or cancel itself; the engine sees only the status request after them.
    let mut probe = Probe::new(&[result_line(RAW_CODEX_STATUS)]);
    let generation = Generation(1);
    let refused = [
        Command::Login { generation, op: OpId(1), provider: Provider::Codex },
        Command::CancelLogin { generation, op: OpId(2), provider: Provider::Codex, attempt: attempt() },
    ];
    for command in refused {
        let error = probe.client.send(command).unwrap_err();
        assert!(matches!(error, rf_engine_client::ClientError::NoCodexSignIn), "{error:?}");
    }
    assert!(probe.exchange(Command::CodexStatus { generation, op: OpId(3) }).is_ok());
    let requests = probe.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0]["method"], "_rf/codex/status");
    assert_eq!(requests[0]["params"], json!({}));
}

// ── G4-C2 contract v1.1: respond / dismiss ───────────────────────────────────────────────

fn codex_key(generation: u64, id: RequestId) -> CodexKey {
    CodexKey { generation, id }
}

fn respond(op: u64, key: CodexKey) -> Command {
    Command::CodexRespond { generation: Generation(1), op: OpId(op), key, index: 0, fields: None }
}

#[test]
fn c2_respond_and_dismiss_carry_exact_keys_and_read_queued() {
    let big = codex_key(u64::MAX, RequestId::Str("7".into()));
    let lines = [
        result_line(r#"{"key":{"generation":3,"id":7},"delivery":"queued"}"#),
        result_line(r#"{"key":{"generation":18446744073709551615,"id":"7"},"delivery":"queued"}"#),
        error_line(r#"{"code":-32602,"message":"engine text","data":{"code":"codex_invalid_choice"}}"#),
    ];
    let mut probe = Probe::new(&lines);
    let seven = codex_key(3, RequestId::Int(7));
    assert_eq!(probe.exchange(respond(1, seven.clone())), Ok(ReplyBody::CodexDelivery { key: seven.clone() }));
    let dismiss = Command::CodexDismiss { generation: Generation(1), op: OpId(2), key: big.clone() };
    assert_eq!(probe.exchange(dismiss), Ok(ReplyBody::CodexDelivery { key: big }));
    // A refused answer is a typed error, not a violation.
    match probe.exchange(respond(3, codex_key(3, RequestId::Int(i64::MIN)))) {
        Err(ReplyError::Connection { .. }) => {}
        other => panic!("expected a connection error, got {other:?}"),
    }
    let requests = probe.requests();
    let params: Vec<_> = requests.iter().map(|r| (r["method"].clone(), r["params"].clone())).collect();
    assert_eq!(
        params,
        vec![
            (json!("_rf/codex/respond"), json!({"key":{"generation":3,"id":7},"index":0})),
            (json!("_rf/codex/dismiss"), json!({"key":{"generation":18446744073709551615u64,"id":"7"}})),
            (json!("_rf/codex/respond"), json!({"key":{"generation":3,"id":i64::MIN},"index":0})),
        ]
    );
}

#[test]
fn c2_a_malformed_delivery_result_stops_the_client() {
    let bad = [
        r#"{"key":{"generation":3,"id":7},"delivery":"written"}"#,
        r#"{"key":{"generation":3,"id":7}}"#,
        r#"{"key":{"generation":3,"id":7},"delivery":"queued","extra":1}"#,
        r#"{"key":{"generation":3,"id":7.0},"delivery":"queued"}"#,
        r#"{"key":{"generation":-1,"id":7},"delivery":"queued"}"#,
        r#"{"key":{"generation":3,"id":null},"delivery":"queued"}"#,
        r#"{"key":{"generation":3,"id":""},"delivery":"queued"}"#,
        r#"{"key":{"generation":3,"id":9223372036854775808},"delivery":"queued"}"#,
        r#"{"key":{"generation":3},"delivery":"queued"}"#,
        r#"{"delivery":"queued"}"#,
        r#"null"#,
    ];
    for raw in bad {
        let mut probe = Probe::new(&[result_line(raw)]);
        probe.client.send(respond(1, codex_key(3, RequestId::Int(7)))).unwrap();
        loop {
            match probe.next() {
                EngineEvent::Reply { result: Err(ReplyError::Closed), .. } => {}
                EngineEvent::Stopped(EngineStop::ProtocolViolation) => break,
                other => panic!("malformed delivery {raw} escaped as {other:?}"),
            }
        }
    }
}
