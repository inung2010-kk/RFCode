//! G2-E: real engine binaries over the app's own stdio transport.
//!
//! `tests/real_engine.sh` builds the release engine and the debug-only `rf-engine-g2-test` binary.
//! No account, Keychain, provider network or real tool is touched.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rf_code_state::{
    Command, EngineEvent, Generation, Input, OpId, PermissionOutcome, ReplyBody, ReplyError, SessionActivity,
    StopReason,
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
    spawn_in(path, cwd())
}

fn spawn_in(path: &Path, cwd: PathBuf) -> (EngineClient, rf_engine_client::EventReceiver) {
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(path, cwd, Generation(1), limits())).expect("spawn engine");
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

/// Send `command` and wait for the reply to `op`.
fn ask(
    client: &mut EngineClient,
    events: &rf_engine_client::EventReceiver,
    command: Command,
    op: u64,
) -> Result<ReplyBody, ReplyError> {
    client.send(command).unwrap();
    finish(events, op)
}

fn open(client: &mut EngineClient, events: &rf_engine_client::EventReceiver, op: u64) -> Result<String, ReplyError> {
    match ask(client, events, Command::NewSession { generation: Generation(1), op: OpId(op) }, op)? {
        ReplyBody::SessionCreated { session_id } => Ok(session_id),
        other => panic!("session/new: {other:?}"),
    }
}

/// G4-A (FORGE2 ADR 0007): two sessions in one engine, list, close cancels a running turn once,
/// a second close is `session_not_found`, the 33rd session is `session_limit`, and the other
/// session keeps working through all of it.
#[test]
#[ignore = "needs the built G4 rf-engine-g2-test; run tests/real_engine.sh"]
fn g4a_test_engine_sessions_list_close_and_limit() {
    let (mut client, events) = spawn(&binary("RF_ENGINE_G2_TEST_BINARY"));
    init(&mut client, &events);
    let a = open(&mut client, &events, 2).expect("session a");
    let b = open(&mut client, &events, 3).expect("session b");
    assert_ne!(a, b);

    prompt(&mut client, &a, 4, "[g2:slow]");
    loop {
        match recv(&events, Duration::from_secs(5)) {
            Input::Engine { event: EngineEvent::AgentChunk { session_id, .. }, .. } => {
                assert_eq!(session_id, a);
                break;
            }
            Input::Engine { .. } => {}
            other => panic!("unexpected event before list: {other:?}"),
        }
    }
    let Ok(ReplyBody::Sessions(list)) =
        ask(&mut client, &events, Command::ListSessions { generation: Generation(1), op: OpId(5) }, 5)
    else {
        panic!("list")
    };
    let state = |id: &str| list.iter().find(|s| s.session_id == id).map(|s| s.activity);
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(state(&a), Some(SessionActivity::Running));
    assert_eq!(state(&b), Some(SessionActivity::Idle));
    assert!(list.iter().all(|s| s.created_ms > 1_700_000_000_000), "{list:?}");

    // Close a while it streams: the prompt ends cancelled exactly once, close answers {}.
    client.send(Command::CloseSession { generation: Generation(1), op: OpId(6), session_id: a.clone() }).unwrap();
    let (mut prompt_end, mut closed) = (None, None);
    let deadline = Instant::now() + Duration::from_secs(10);
    while prompt_end.is_none() || closed.is_none() {
        match recv(&events, deadline.saturating_duration_since(Instant::now())) {
            Input::Engine { event: EngineEvent::Reply { op: OpId(4), result }, .. } => {
                assert!(prompt_end.replace(result).is_none(), "prompt answered twice");
            }
            Input::Engine { event: EngineEvent::Reply { op: OpId(6), result }, .. } => closed = Some(result),
            Input::Engine { .. } => {}
            other => panic!("unexpected event during close: {other:?}"),
        }
    }
    assert_eq!(prompt_end, Some(Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Cancelled })));
    assert_eq!(closed, Some(Ok(ReplyBody::SessionClosed)));
    let again = ask(
        &mut client,
        &events,
        Command::CloseSession { generation: Generation(1), op: OpId(7), session_id: a.clone() },
        7,
    );
    assert!(matches!(again, Err(ReplyError::Remote { code: -32602, .. })), "{again:?}");
    prompt(&mut client, &a, 8, "[g2:stream]");
    let gone = finish(&events, 8);
    assert!(matches!(gone, Err(ReplyError::Remote { code: -32602, .. })), "{gone:?}");

    // b plus 31 more is the cap of 32; the next one is refused and nothing else changes.
    for op in 10..41 {
        open(&mut client, &events, op).unwrap_or_else(|e| panic!("session {op}: {e:?}"));
    }
    let over = open(&mut client, &events, 41);
    assert!(matches!(over, Err(ReplyError::Remote { code: -32003, .. })), "{over:?}");

    prompt(&mut client, &b, 42, "[g2:stream]");
    let mut text = String::new();
    loop {
        match recv(&events, Duration::from_secs(10)) {
            Input::Engine { event: EngineEvent::AgentChunk { session_id, text: chunk }, .. } => {
                assert_eq!(session_id, b);
                text.push_str(&chunk);
            }
            Input::Engine { event: EngineEvent::Reply { op: OpId(42), result }, .. } => {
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

/// G4-B: the production engine started in a chosen folder binds it only with the identity the
/// app's own check produced; a wrong identity is `workspace_changed`; refresh answers the same
/// folder; session/new then works in it. The folder is under the test target dir (not temp, not
/// home itself), made fresh for this run.
#[test]
#[ignore = "needs the built rf-engine with _rf/workspace/open; run tests/real_engine.sh"]
fn g4b_production_engine_binds_the_chosen_folder_only() {
    use rf_code_state::{Folder, FolderIdentity, WorkspaceError};
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("g4b-root-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("root");
    let home = env::home_dir().expect("home");
    let selected = rf_path_policy::validate_selection(&root, &home).expect("the app accepts this folder");
    let id = selected.identity();
    let folder = Folder {
        path: selected.path().to_str().expect("utf-8").to_owned(),
        identity: FolderIdentity {
            dev: id.dev.clone(),
            ino: id.ino.clone(),
            birth_sec: id.birth_sec.clone(),
            birth_nsec: id.birth_nsec,
        },
    };
    let (mut client, events) = spawn_in(&binary("RF_ENGINE_REAL_BINARY"), selected.path().to_path_buf());
    init(&mut client, &events);

    let mut wrong = folder.clone();
    wrong.identity.ino = format!("{}", wrong.identity.ino.parse::<u64>().unwrap() + 1);
    let refused =
        ask(&mut client, &events, Command::OpenWorkspace { generation: Generation(1), op: OpId(2), folder: wrong }, 2);
    assert_eq!(refused, Err(ReplyError::Workspace(WorkspaceError::Changed)), "{refused:?}");

    // The app ends a run whose folder was refused (the state loses the folder): a fresh engine.
    drop(client);
    let (mut client, events) = spawn_in(&binary("RF_ENGINE_REAL_BINARY"), selected.path().to_path_buf());
    init(&mut client, &events);
    let opened = ask(
        &mut client,
        &events,
        Command::OpenWorkspace { generation: Generation(1), op: OpId(2), folder: folder.clone() },
        2,
    );
    match opened {
        Ok(ReplyBody::WorkspaceOpened(info)) => {
            assert_eq!(info.folder, folder);
            assert_eq!(info.branch, None, "not a git work tree");
        }
        other => panic!("open: {other:?}"),
    }
    let refreshed = ask(&mut client, &events, Command::RefreshWorkspace { generation: Generation(1), op: OpId(3) }, 3);
    assert!(matches!(&refreshed, Ok(ReplyBody::WorkspaceOpened(info)) if info.folder == folder), "{refreshed:?}");
    let session = open(&mut client, &events, 4).expect("session in the bound folder");
    assert!(session.starts_with("s_"), "{session}");
    let report = client.shutdown(Duration::from_secs(1));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    let _ = fs::remove_dir_all(&root);
}
