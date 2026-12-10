//! G2-E: real engine binaries over the app's own stdio transport.
//!
//! `tests/real_engine.sh` builds the release engine and the debug-only `rf-engine-g2-test` binary.
//! No account, Keychain, provider network or real tool is touched.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rf_code_state::{
    Command, EngineEvent, Generation, Input, OpId, PermissionOutcome, ReplyBody, ReplyError, StopReason,
};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits};

fn binary(var: &str) -> PathBuf {
    env::var_os(var).map(PathBuf::from).unwrap_or_else(|| panic!("{var} must point at a built rf-engine binary"))
}

fn cwd() -> PathBuf {
    fs::canonicalize(env::temp_dir()).expect("canonical temp cwd")
}

fn limits() -> EngineLimits {
    EngineLimits {
        initialize_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        ..EngineLimits::default()
    }
}

fn spawn(path: &Path) -> (EngineClient, rf_engine_client::EventReceiver) {
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(path, cwd(), Generation(1), limits())).expect("spawn engine");
    let events = client.take_events().expect("one event receiver");
    (client, events)
}

fn init(client: &mut EngineClient, events: &rf_engine_client::EventReceiver) {
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    match recv(events, Duration::from_secs(5)) {
        Input::Engine { event: EngineEvent::Reply { op: OpId(1), result: Ok(ReplyBody::Initialized) }, .. } => {}
        other => panic!("initialize: {other:?}"),
    }
}

fn new_session(client: &mut EngineClient, events: &rf_engine_client::EventReceiver) -> String {
    client.send(Command::NewSession { generation: Generation(1), op: OpId(2) }).unwrap();
    match recv(events, Duration::from_secs(5)) {
        Input::Engine {
            event: EngineEvent::Reply { op: OpId(2), result: Ok(ReplyBody::SessionCreated { session_id }) },
            ..
        } => session_id,
        other => panic!("session/new: {other:?}"),
    }
}

fn recv(events: &rf_engine_client::EventReceiver, timeout: Duration) -> Input {
    events.recv_timeout(timeout).expect("event before deadline")
}

fn prompt(client: &mut EngineClient, session_id: &str, op: u64, text: &str) {
    client
        .send(Command::Prompt {
            generation: Generation(1),
            op: OpId(op),
            session_id: session_id.to_owned(),
            text: text.to_owned(),
        })
        .unwrap();
}

fn finish(events: &rf_engine_client::EventReceiver, op: u64) -> Result<ReplyBody, ReplyError> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match recv(events, deadline.saturating_duration_since(Instant::now())) {
            Input::Engine { event: EngineEvent::Reply { op: got, result }, .. } if got == OpId(op) => return result,
            Input::Engine { .. } => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
}

#[test]
#[ignore = "needs the built rf-engine; run tests/real_engine.sh"]
fn production_engine_creates_a_session_and_prompt_without_a_connection_errors() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_REAL_BINARY"));
    init(&mut client, &events);
    let session_id = new_session(&mut client, &events);
    assert!(session_id.starts_with("s_") && session_id.len() == 34, "{session_id}");
    prompt(&mut client, &session_id, 3, "[g2:stream]");
    let result = finish(&events, 3);
    assert!(matches!(result, Err(ReplyError::Remote { code: -32603, .. })), "{result:?}");
    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
}

#[test]
#[ignore = "needs the built rf-engine-g2-test; run tests/real_engine.sh"]
fn g2_test_engine_streams_text_then_ends_the_turn() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_G2_TEST_BINARY"));
    init(&mut client, &events);
    let session_id = new_session(&mut client, &events);
    prompt(&mut client, &session_id, 3, "[g2:stream]");
    let mut text = String::new();
    loop {
        match recv(&events, Duration::from_secs(10)) {
            Input::Engine { event: EngineEvent::AgentChunk { text: chunk, .. }, .. } => text.push_str(&chunk),
            Input::Engine { event: EngineEvent::Reply { op: OpId(3), result }, .. } => {
                assert_eq!(result, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
                break;
            }
            Input::Engine { .. } => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(text, "Hello from G2.");
    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
}

fn permission_roundtrip(allow: bool) -> (String, String) {
    let (mut client, events) = spawn(&binary("RF_ENGINE_G2_TEST_BINARY"));
    init(&mut client, &events);
    let session_id = new_session(&mut client, &events);
    prompt(&mut client, &session_id, 3, "[g2:permission]");
    let approval = loop {
        match recv(&events, Duration::from_secs(10)) {
            Input::Engine { event: EngineEvent::PermissionRequested(approval), .. } => break approval,
            Input::Engine { .. } => {}
            other => panic!("unexpected event before permission: {other:?}"),
        }
    };
    assert_eq!(approval.target.as_deref(), Some("simulation-only"));
    assert!(approval.content_hash.as_deref().is_some_and(|h| h.starts_with("sha256:") && h.len() == 71));
    assert_eq!(approval.options.len(), 2);
    assert_eq!(approval.options[0].kind, rf_code_state::OptionKind::AllowOnce);
    assert_eq!(approval.options[1].kind, rf_code_state::OptionKind::RejectOnce);
    assert!(approval.raw_params.contains("simulation-only"));
    let outcome = if allow {
        PermissionOutcome::Selected { option_id: "allow-once".into() }
    } else {
        PermissionOutcome::Selected { option_id: "reject-once".into() }
    };
    client
        .send(Command::RespondPermission { generation: Generation(1), request_id: approval.request_id, outcome })
        .unwrap();
    let mut text = String::new();
    loop {
        match recv(&events, Duration::from_secs(10)) {
            Input::Engine { event: EngineEvent::AgentChunk { text: chunk, .. }, .. } => text.push_str(&chunk),
            Input::Engine { event: EngineEvent::Reply { op: OpId(3), result }, .. } => {
                let expected = if allow {
                    Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn })
                } else {
                    Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Refusal })
                };
                assert_eq!(result, expected);
                break;
            }
            Input::Engine { .. } => {}
            other => panic!("unexpected event after permission: {other:?}"),
        }
    }
    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
    (approval.raw_params, text)
}

#[test]
#[ignore = "needs the built rf-engine-g2-test; run tests/real_engine.sh"]
fn g2_test_engine_permission_allow_is_simulation_only() {
    let (raw, text) = permission_roundtrip(true);
    assert!(raw.contains("Simulated tool (no execution)"), "{raw}");
    // Text sent before the permission request is intentionally not part of this assertion.
    assert_eq!(text, "Simulated approval accepted; no tool executed.");
}

#[test]
#[ignore = "needs the built rf-engine-g2-test; run tests/real_engine.sh"]
fn g2_test_engine_permission_deny_is_refusal() {
    let (_raw, text) = permission_roundtrip(false);
    assert_eq!(text, "");
}

#[test]
#[ignore = "needs the built rf-engine-g2-test; run tests/real_engine.sh"]
fn g2_test_engine_slow_stream_cancels() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_G2_TEST_BINARY"));
    init(&mut client, &events);
    let session_id = new_session(&mut client, &events);
    prompt(&mut client, &session_id, 3, "[g2:slow]");
    // Wait for at least one chunk, then stop the turn.
    loop {
        match recv(&events, Duration::from_secs(5)) {
            Input::Engine { event: EngineEvent::AgentChunk { .. }, .. } => break,
            Input::Engine { .. } => {}
            other => panic!("unexpected event before cancel: {other:?}"),
        }
    }
    client.send(Command::CancelTurn { generation: Generation(1), session_id }).unwrap();
    assert_eq!(finish(&events, 3), Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Cancelled }));
    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
}
