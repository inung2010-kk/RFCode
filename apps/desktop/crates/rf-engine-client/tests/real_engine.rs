//! G2-B: real `rf-engine` binaries over the same stdio transport the app uses.
//!
//! Run through `tests/real_engine.sh`; every test is `#[ignore]` so a normal `cargo test` stays
//! hermetic. `RF_ENGINE_REAL_BINARY` is the release `rf-engine`, `RF_ENGINE_SLOW_BINARY` is the
//! `slow_engine` example from the same engine-rust tree. No account, key, Keychain or network is
//! touched: both binaries are local and only speak JSON-RPC on pipes.
//!
//! Current engine contract (2026-12-10): the release binary implements `initialize` and
//! `session/prompt`; `session/new` is not registered yet and no ACP approval is emitted. The
//! tests record that gap instead of pretending the full G2 round trip exists.

use std::env;
use std::path::PathBuf;
use std::time::Duration;

use rf_code_state::{Command, EngineEvent, Generation, Input, OpId, ReplyBody, ReplyError, StopReason};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits};

fn binary(var: &str) -> PathBuf {
    env::var_os(var).map(PathBuf::from).unwrap_or_else(|| panic!("{var} must point at a built rf-engine binary"))
}

fn limits() -> EngineLimits {
    EngineLimits {
        initialize_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        ..EngineLimits::default()
    }
}

fn spawn(path: &PathBuf) -> (EngineClient, rf_engine_client::EventReceiver) {
    let mut client = EngineClient::spawn(EngineConfig::for_test(path, env::temp_dir(), Generation(1), limits()))
        .expect("spawn real engine");
    let events = client.take_events().expect("one event receiver");
    (client, events)
}

fn reply(input: Input) -> (OpId, Result<ReplyBody, ReplyError>) {
    match input {
        Input::Engine { event: EngineEvent::Reply { op, result }, .. } => (op, result),
        other => panic!("expected Reply, got {other:?}"),
    }
}

#[test]
#[ignore = "needs the built real rf-engine; run tests/real_engine.sh"]
fn real_engine_initializes_and_reports_the_session_new_gap() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_REAL_BINARY"));
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    let (op, result) = reply(events.recv_timeout(Duration::from_secs(5)).expect("initialize reply"));
    assert_eq!(op, OpId(1));
    assert_eq!(result, Ok(ReplyBody::Initialized));

    client.send(Command::NewSession { generation: Generation(1), op: OpId(2) }).unwrap();
    let (op, result) = reply(events.recv_timeout(Duration::from_secs(5)).expect("session/new reply"));
    assert_eq!(op, OpId(2));
    // The release engine has no session/new handler yet: this is the G2 integration gap.
    assert!(
        matches!(result, Err(ReplyError::Remote { code: -32601, .. })),
        "session/new is not implemented by the engine yet: {result:?}"
    );

    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
}

#[test]
#[ignore = "needs the built real rf-engine; run tests/real_engine.sh"]
fn real_engine_prompt_without_a_connection_is_an_error_not_a_hang() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_REAL_BINARY"));
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    let (_, result) = reply(events.recv_timeout(Duration::from_secs(5)).expect("initialize reply"));
    assert_eq!(result, Ok(ReplyBody::Initialized));

    client
        .send(Command::Prompt { generation: Generation(1), op: OpId(2), session_id: "s1".into(), text: "hello".into() })
        .unwrap();
    let (op, result) = reply(events.recv_timeout(Duration::from_secs(5)).expect("prompt reply"));
    assert_eq!(op, OpId(2));
    // No active connection: prompt.rs sends `_rf/error no_connection` then -32603, which the
    // client maps to a remote reply error. The important part is that it returns.
    assert!(matches!(result, Err(ReplyError::Remote { code: -32603, .. })), "{result:?}");

    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
}

#[test]
#[ignore = "needs the built slow_engine example; run tests/real_engine.sh"]
fn slow_engine_prompt_then_cancel_roundtrip() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_SLOW_BINARY"));
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    let (_, result) = reply(events.recv_timeout(Duration::from_secs(5)).expect("initialize reply"));
    assert_eq!(result, Ok(ReplyBody::Initialized));

    client
        .send(Command::Prompt {
            generation: Generation(1),
            op: OpId(2),
            session_id: "s1".into(),
            text: "hold until cancel".into(),
        })
        .unwrap();
    client.send(Command::CancelTurn { generation: Generation(1), session_id: "s1".into() }).unwrap();

    let (op, result) = reply(events.recv_timeout(Duration::from_secs(5)).expect("cancelled prompt reply"));
    assert_eq!(op, OpId(2));
    assert_eq!(result, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Cancelled }));

    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.joined_threads, 5, "{report:?}");
}
