//! G4-C1: the connection half of Send and the sign-in attempt rules (contract §2, §3, §6).
//! Test names are referenced from the G4-C1 report.

use rf_code_state::{
    AppState, AttemptId, Command, ConnectTarget, ConnectionAction, ConnectionBlock, ConnectionFailure,
    ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, EngineEvent, EnginePhase, ExecutionPolicy,
    Folder, FolderIdentity, Generation, Input, KindCapability, OpId, Provider, ReplyBody, ReplyError, WorkspaceInfo,
};

const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";
const OTHER_ATTEMPT: &str = "a_ffffffffffffffffffffffffffffffff";

fn engine(state: &mut AppState, event: EngineEvent) -> Vec<Command> {
    let generation = state.generation();
    state.reduce(Input::Engine { generation, event })
}

fn reply(state: &mut AppState, op: OpId, result: Result<ReplyBody, ReplyError>) -> Vec<Command> {
    engine(state, EngineEvent::Reply { op, result })
}

fn folder_at(path: &str, ino: &str) -> Folder {
    Folder {
        path: path.into(),
        identity: FolderIdentity { dev: "1".into(), ino: ino.into(), birth_sec: "1700000000".into(), birth_nsec: 0 },
    }
}

fn folder() -> Folder {
    folder_at("/Users/example/Projects/App", "42")
}

fn status(seq: u64, kind: Option<&str>, state: ConnectionState) -> ConnectionStatus {
    ConnectionStatus {
        seq,
        kind: kind.map(Into::into),
        state,
        code: (state == ConnectionState::Error).then(|| "provider_unavailable".into()),
        model: None,
        key_hint: None,
    }
}

fn ready_status(seq: u64) -> ConnectionStatus {
    status(seq, Some("claude_code"), ConnectionState::Ready)
}

fn cap(kind: &str, can_chat: bool, policy: ExecutionPolicy) -> KindCapability {
    KindCapability { kind: kind.into(), can_login: true, can_chat, policy }
}

fn caps_ok() -> Result<ReplyBody, ReplyError> {
    Ok(ReplyBody::Capabilities(vec![
        cap("claude_code", true, ExecutionPolicy::Fixture),
        cap("codex_app_server", true, ExecutionPolicy::Fixture),
    ]))
}

fn op_where(commands: &[Command], pick: impl Fn(&Command) -> Option<OpId>) -> OpId {
    commands.iter().find_map(pick).unwrap_or_else(|| panic!("command missing in {commands:?}"))
}

fn list_op(commands: &[Command]) -> OpId {
    op_where(commands, |c| match c {
        Command::ListConnections { op, .. } => Some(*op),
        _ => None,
    })
}

fn caps_op(commands: &[Command]) -> OpId {
    op_where(commands, |c| match c {
        Command::ConnectionCapabilities { op, .. } => Some(*op),
        _ => None,
    })
}

fn login_op(commands: &[Command]) -> OpId {
    op_where(commands, |c| match c {
        Command::Login { op, .. } => Some(*op),
        _ => None,
    })
}

fn cancels(commands: &[Command]) -> Vec<(Provider, AttemptId)> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::CancelLogin { provider, attempt, .. } => Some((*provider, attempt.clone())),
            _ => None,
        })
        .collect()
}

fn cancel_op(commands: &[Command]) -> OpId {
    op_where(commands, |c| match c {
        Command::CancelLogin { op, .. } => Some(*op),
        _ => None,
    })
}

fn attempt(text: &str) -> AttemptId {
    AttemptId::parse(text).expect("attempt id")
}

/// Engine ready in the folder with the given bootstrap answers, session open, draft typed.
fn boot(list: Result<ReplyBody, ReplyError>, caps: Result<ReplyBody, ReplyError>) -> AppState {
    let mut state = AppState::new();
    assert_eq!(state.reduce(Input::OpenFolder { folder: folder(), now_ms: 0 }), vec![Command::FlushSaves]);
    let start = state.reduce(Input::SavesFlushed { ok: true });
    let init = op_where(&start, |c| match c {
        Command::Initialize { op, .. } => Some(*op),
        _ => None,
    });
    let out = reply(&mut state, init, Ok(ReplyBody::Initialized));
    let open = op_where(&out, |c| match c {
        Command::OpenWorkspace { op, .. } => Some(*op),
        _ => None,
    });
    let out = reply(
        &mut state,
        open,
        Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: folder(), branch: Some("main".into()) })),
    );
    let session = op_where(&out, |c| match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    });
    let (list_op, caps_op) = (list_op(&out), caps_op(&out));
    reply(&mut state, session, Ok(ReplyBody::SessionCreated { session_id: "s0".into() }));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state.reduce(Input::SetDraft("hello".into()));
    assert_eq!(state.connection_task(), ConnectionTask::Checking, "Send waits for the bootstrap");
    assert!(!state.can_send());
    reply(&mut state, list_op, list);
    reply(&mut state, caps_op, caps);
    state
}

fn listed(active: ConnectionStatus) -> Result<ReplyBody, ReplyError> {
    Ok(ReplyBody::Connections { kinds: vec![], active })
}

fn ready() -> AppState {
    let state = boot(listed(ready_status(0)), caps_ok());
    assert!(state.can_send());
    state
}

fn submit_sends(state: &mut AppState) -> bool {
    state.reduce(Input::Submit { now_ms: 5 }).iter().any(|c| matches!(c, Command::Prompt { .. }))
}

/// A sign-in of `provider` acknowledged with `ATTEMPT`.
fn signing_in(state: &mut AppState, provider: Provider) -> AttemptId {
    let out = state.reduce(Input::SignIn(provider));
    let op = login_op(&out);
    assert!(reply(state, op, Ok(ReplyBody::LoginStarted { attempt: attempt(ATTEMPT) })).is_empty());
    assert_eq!(state.connection_task(), ConnectionTask::SigningIn(provider));
    attempt(ATTEMPT)
}

// ── Send: ready AND canChat AND no task (mutants dropping either half fail here) ────────────

#[test]
fn g4c_send_needs_ready_and_can_chat() {
    // Ready but the engine says this kind cannot chat: a can_send without canChat would send.
    let mut no_chat = boot(
        listed(ready_status(0)),
        Ok(ReplyBody::Capabilities(vec![cap("claude_code", false, ExecutionPolicy::Fixture)])),
    );
    assert_eq!(no_chat.connection_block(), Some(ConnectionBlock::Unavailable));
    assert!(!no_chat.can_send());
    assert!(!submit_sends(&mut no_chat));

    // canChat but the connection is in error: a can_send without Ready would send.
    let mut error = boot(listed(status(0, Some("claude_code"), ConnectionState::Error)), caps_ok());
    assert_eq!(error.connection_block(), Some(ConnectionBlock::Unavailable));
    assert!(!submit_sends(&mut error));

    // No provider at all.
    let mut none = boot(listed(status(0, None, ConnectionState::None)), caps_ok());
    assert_eq!(none.connection_block(), Some(ConnectionBlock::NoProvider));
    assert!(!submit_sends(&mut none));

    // Policy disabled, or the capability is for another kind only.
    let mut disabled = boot(
        listed(ready_status(0)),
        Ok(ReplyBody::Capabilities(vec![cap("claude_code", true, ExecutionPolicy::Disabled)])),
    );
    assert!(!submit_sends(&mut disabled));
    let mut other_kind = boot(
        listed(ready_status(0)),
        Ok(ReplyBody::Capabilities(vec![cap("codex_app_server", true, ExecutionPolicy::Fixture)])),
    );
    assert!(!submit_sends(&mut other_kind));

    // Both halves: it sends.
    let mut ok = ready();
    assert_eq!(ok.connection_block(), None);
    assert!(submit_sends(&mut ok));
}

#[test]
fn g4c_engine_without_capabilities_never_sends() {
    // An engine before G4-C answers `-32601`: nothing is allowed.
    let mut old = boot(listed(ready_status(0)), Err(ReplyError::Remote { code: -32601, message: "nope".into() }));
    assert_eq!(old.connection_block(), Some(ConnectionBlock::Unavailable));
    assert!(!submit_sends(&mut old));
    // A failed snapshot leaves no status: no provider.
    let mut failed = boot(Err(ReplyError::Timeout), caps_ok());
    assert_eq!(failed.connection_block(), Some(ConnectionBlock::NoProvider));
    assert!(!submit_sends(&mut failed));
}

#[test]
fn g4c_same_seq_rejection_does_not_spoil_an_earlier_ready() {
    let mut state = boot(listed(ready_status(3)), caps_ok());
    assert!(state.can_send());
    // The same seq again, now an error: stale.
    engine(&mut state, EngineEvent::Connection(status(3, Some("claude_code"), ConnectionState::Error)));
    assert!(state.can_send());
    // A failed setConnection stays with its action; the status is untouched.
    let out = state.reduce(Input::Connect(ConnectTarget::ClaudeCode { model: None }));
    let op = op_where(&out, |c| match c {
        Command::SetConnection { op, .. } => Some(*op),
        _ => None,
    });
    assert!(!state.can_send(), "a connection task blocks Send");
    reply(&mut state, op, Err(ReplyError::Connection { code: -32010, data: Some("claude_code_not_installed".into()) }));
    assert_eq!(
        state.connection_outcome(),
        Some(&ConnectionOutcome::Failed {
            action: ConnectionAction::Connect(Provider::ClaudeCode),
            failure: ConnectionFailure::Code("claude_code_not_installed".into()),
        })
    );
    assert!(state.can_send(), "the earlier ready still counts");
    // A newer error does count.
    engine(&mut state, EngineEvent::Connection(status(4, Some("claude_code"), ConnectionState::Error)));
    assert!(!state.can_send());
}

#[test]
fn g4c_status_of_an_old_engine_is_ignored() {
    let mut state = boot(listed(status(0, None, ConnectionState::None)), caps_ok());
    let old = Generation(state.generation().0 - 1);
    state.reduce(Input::Engine { generation: old, event: EngineEvent::Connection(ready_status(9)) });
    assert!(!state.can_send());
    assert_eq!(state.connection_block(), Some(ConnectionBlock::NoProvider));
}

#[test]
fn g4c_connection_task_blocks_send_until_answered() {
    let mut state = ready();
    let out = state.reduce(Input::Disconnect(Provider::ClaudeCode));
    let op = op_where(&out, |c| match c {
        Command::Disconnect { op, .. } => Some(*op),
        _ => None,
    });
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Busy));
    assert!(!submit_sends(&mut state));
    // Only one task at a time.
    assert!(state.reduce(Input::SignIn(Provider::ClaudeCode)).is_empty());
    reply(&mut state, op, Ok(ReplyBody::ConnectionChanged(status(1, None, ConnectionState::None))));
    assert_eq!(state.connection_task(), ConnectionTask::Idle);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::NoProvider));
}

// ── sign-in attempts ─────────────────────────────────────────────────────────────────────────

#[test]
fn g4c_sign_in_success_is_not_ready_by_itself() {
    let mut state = boot(listed(status(0, None, ConnectionState::None)), caps_ok());
    let id = signing_in(&mut state, Provider::ClaudeCode);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::SigningIn));
    let out = engine(
        &mut state,
        EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: id, ok: true, code: None },
    );
    assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::SignedIn(Provider::ClaudeCode)));
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Checking), "it asks the engine again");
    reply(&mut state, list_op(&out), listed(status(1, None, ConnectionState::None)));
    reply(&mut state, caps_op(&out), caps_ok());
    assert!(!state.can_send(), "only a ready status allows Send");
}

#[test]
fn g4c_late_login_end_is_ignored() {
    let mut state = ready();
    let id = signing_in(&mut state, Provider::ClaudeCode);
    let out = state.reduce(Input::CancelSignIn);
    assert_eq!(cancels(&out), vec![(Provider::ClaudeCode, id.clone())]);
    reply(&mut state, cancel_op(&out), Ok(ReplyBody::LoginCancelled));
    assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::SignInCancelled(Provider::ClaudeCode)));
    assert_eq!(state.connection_task(), ConnectionTask::Idle);
    // The end of the cancelled attempt arrives late: nothing changes, nothing is sent.
    let out = engine(
        &mut state,
        EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: id, ok: true, code: None },
    );
    assert!(out.is_empty());
    assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::SignInCancelled(Provider::ClaudeCode)));
    // A foreign attempt's end is ignored too.
    let id = signing_in(&mut state, Provider::ClaudeCode);
    let out = engine(
        &mut state,
        EngineEvent::LoginEnded {
            provider: Provider::ClaudeCode,
            attempt: attempt(OTHER_ATTEMPT),
            ok: false,

            code: Some("claude_code_login_failed".into()),
        },
    );
    assert!(out.is_empty());
    assert_eq!(state.connection_task(), ConnectionTask::SigningIn(Provider::ClaudeCode));
    // The current one's cancelled end reads as cancelled.
    engine(
        &mut state,
        EngineEvent::LoginEnded {
            provider: Provider::ClaudeCode,
            attempt: id,
            ok: false,

            code: Some("claude_code_login_cancelled".into()),
        },
    );
    assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::SignInCancelled(Provider::ClaudeCode)));
}

#[test]
fn g4c_cancel_before_the_ack_is_sent_with_the_ack() {
    let mut state = ready();
    let out = state.reduce(Input::SignIn(Provider::ClaudeCode));
    let op = login_op(&out);
    assert!(cancels(&state.reduce(Input::CancelSignIn)).is_empty(), "no attempt to name yet");
    let out = reply(&mut state, op, Ok(ReplyBody::LoginStarted { attempt: attempt(ATTEMPT) }));
    assert_eq!(cancels(&out), vec![(Provider::ClaudeCode, attempt(ATTEMPT))]);
    // Its end, when it comes, changes nothing.
    let out = engine(
        &mut state,
        EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: attempt(ATTEMPT), ok: true, code: None },
    );
    assert!(out.is_empty());
    assert_eq!(state.connection_task(), ConnectionTask::SigningIn(Provider::ClaudeCode));
}

#[test]
fn g4c_window_close_cancels_the_attempt_and_leaves_nothing() {
    let mut state = ready();
    let id = signing_in(&mut state, Provider::ClaudeCode);
    let out = state.reduce(Input::WindowClosing);
    assert_eq!(cancels(&out), vec![(Provider::ClaudeCode, id.clone())]);
    assert!(out.iter().any(|c| matches!(c, Command::ShutdownEngine { .. })));
    assert_eq!(state.signing_in(), None);
    // Its end arriving while closing changes nothing.
    let out = engine(
        &mut state,
        EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: id, ok: true, code: None },
    );
    assert!(out.is_empty());
}

#[test]
fn g4c_folder_switch_cancels_the_attempt_and_an_abandoned_ack() {
    // Acknowledged attempt: cancelled at the switch.
    let mut state = ready();
    let id = signing_in(&mut state, Provider::ClaudeCode);
    let out = state.reduce(Input::OpenFolder { folder: folder_at("/Users/example/Projects/B", "43"), now_ms: 9 });
    assert_eq!(cancels(&out), vec![(Provider::ClaudeCode, id)]);
    assert_eq!(state.signing_in(), None);

    // Not acknowledged yet: its ack, when it comes, is cancelled at once.
    let mut state = ready();
    let op = login_op(&state.reduce(Input::SignIn(Provider::ClaudeCode)));
    let out = state.reduce(Input::OpenFolder { folder: folder_at("/Users/example/Projects/B", "43"), now_ms: 9 });
    assert!(cancels(&out).is_empty());
    let out = reply(&mut state, op, Ok(ReplyBody::LoginStarted { attempt: attempt(ATTEMPT) }));
    assert_eq!(cancels(&out), vec![(Provider::ClaudeCode, attempt(ATTEMPT))]);
    assert_eq!(state.signing_in(), None);
}

#[test]
fn g4c_settings_close_cancels_only_the_current_attempt() {
    let mut state = ready();
    // Nothing runs: closing Settings sends nothing.
    assert!(state.reduce(Input::CancelSignIn).is_empty());
    let id = signing_in(&mut state, Provider::ClaudeCode);
    let out = state.reduce(Input::CancelSignIn);
    assert_eq!(out.len(), 1);
    assert_eq!(cancels(&out), vec![(Provider::ClaudeCode, id)]);
    // A second close does not send it again.
    assert!(state.reduce(Input::CancelSignIn).is_empty());
}

#[test]
fn g4c_failed_cancel_ends_the_attempt_and_shows_the_failure() {
    let mut state = ready();
    signing_in(&mut state, Provider::ClaudeCode);
    let out = state.reduce(Input::CancelSignIn);
    reply(&mut state, cancel_op(&out), Err(ReplyError::Timeout));
    assert_eq!(state.connection_task(), ConnectionTask::Idle);
    assert!(matches!(
        state.connection_outcome(),
        Some(ConnectionOutcome::Failed { failure: ConnectionFailure::Timeout, .. })
    ));
}

#[test]
fn g4c_no_folder_no_connection_work() {
    let mut state = AppState::new();
    assert!(!state.can_change_connection());
    for input in [
        Input::CheckConnections,
        Input::SignIn(Provider::ClaudeCode),
        Input::Connect(ConnectTarget::ClaudeCode { model: None }),
        Input::Disconnect(Provider::ClaudeCode),
        Input::CancelSignIn,
        Input::CheckCodex,
        Input::SignIn(Provider::Codex),
    ] {
        assert!(state.reduce(input).is_empty());
    }
    assert_eq!(state.connection_task(), ConnectionTask::Idle);
}

/// C1 r8: RF Code never signs the Codex CLI in; the user runs `codex login` in Terminal.
#[test]
fn c1r8_codex_sign_in_sends_nothing_and_starts_nothing() {
    let mut state = ready();
    assert!(state.reduce(Input::SignIn(Provider::Codex)).is_empty());
    assert_eq!(state.signing_in(), None);
    assert_eq!(state.connection_task(), ConnectionTask::Idle);
    assert!(state.reduce(Input::CancelSignIn).is_empty(), "nothing to cancel");
    // Check still works.
    let out = state.reduce(Input::CheckCodex);
    assert!(out.iter().any(|c| matches!(c, Command::CodexStatus { .. })), "{out:?}");
    assert!(!out.iter().any(|c| matches!(c, Command::Login { .. } | Command::CancelLogin { .. })));
}
