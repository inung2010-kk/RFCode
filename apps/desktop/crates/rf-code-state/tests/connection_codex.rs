//! G4-C1-R1: the Codex CLI connection in the reducer (amendment r3 §3.1-3.3, §5.3 5/7/8/9/12/15,
//! app side). Only public reducer inputs are used; no CLI, browser, home directory or account.

use rf_code_state::{
    AppState, AttemptId, Capabilities, CodexAuth, Command, ConnectTarget, ConnectionAction, ConnectionBlock,
    ConnectionFailure, ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, EngineEvent, EnginePhase,
    EngineStop, ExecutionPolicy, Folder, FolderIdentity, Generation, Input, KindCapability, KindInfo, OpId, Provider,
    ReplyBody, ReplyError, WorkspaceInfo,
};

const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";
const CODEX: &str = "codex_app_server";

fn folder(number: u64) -> Folder {
    Folder {
        path: format!("/synthetic/g4c1r1/folder-{number}"),
        identity: FolderIdentity {
            dev: "1".into(),
            ino: number.to_string(),
            birth_sec: "1700000000".into(),
            birth_nsec: 0,
        },
    }
}

fn status(seq: u64, kind: Option<&str>, state: ConnectionState) -> ConnectionStatus {
    ConnectionStatus {
        seq,
        kind: kind.map(Into::into),
        state,
        code: (state == ConnectionState::Error).then(|| "codex_unavailable".into()),
        model: None,
        key_hint: None,
    }
}

fn cap(kind: &str, can_login: bool, can_chat: bool, policy: ExecutionPolicy) -> KindCapability {
    KindCapability { kind: kind.into(), can_login, can_chat, policy }
}

/// C1 as the engine reports it: Codex can log in, never chat.
fn c1_caps() -> Vec<KindCapability> {
    vec![cap("claude_code", true, true, ExecutionPolicy::Fixture), cap(CODEX, true, false, ExecutionPolicy::Disabled)]
}

fn op(commands: &[Command], pick: impl Fn(&Command) -> Option<OpId>) -> OpId {
    commands.iter().find_map(pick).unwrap_or_else(|| panic!("expected command in {commands:?}"))
}

fn event(state: &mut AppState, event: EngineEvent) -> Vec<Command> {
    state.reduce(Input::Engine { generation: state.generation(), event })
}

fn reply(state: &mut AppState, op: OpId, result: Result<ReplyBody, ReplyError>) -> Vec<Command> {
    event(state, EngineEvent::Reply { op, result })
}

/// Finish binding the engine `commands` started (Initialize ...), answering the bootstrap.
fn bind(
    mut state: AppState,
    commands: Vec<Command>,
    kinds: Vec<KindInfo>,
    active: ConnectionStatus,
    caps: Vec<KindCapability>,
) -> AppState {
    let init = op(&commands, |c| match c {
        Command::Initialize { op, .. } => Some(*op),
        _ => None,
    });
    let commands = reply(&mut state, init, Ok(ReplyBody::Initialized));
    let open = op(&commands, |c| match c {
        Command::OpenWorkspace { op, .. } => Some(*op),
        _ => None,
    });
    let current = state.folder().unwrap().folder.clone();
    let commands =
        reply(&mut state, open, Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: current, branch: None })));
    let session = op(&commands, |c| match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    });
    let list = op(&commands, |c| match c {
        Command::ListConnections { op, .. } => Some(*op),
        _ => None,
    });
    let caps_op = op(&commands, |c| match c {
        Command::ConnectionCapabilities { op, .. } => Some(*op),
        _ => None,
    });
    reply(&mut state, session, Ok(ReplyBody::SessionCreated { session_id: "s_fixture".into() }));
    reply(&mut state, list, Ok(ReplyBody::Connections { kinds, active }));
    reply(&mut state, caps_op, Ok(ReplyBody::Capabilities(caps)));
    state.reduce(Input::SetDraft("synthetic question".into()));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state
}

fn boot_with(active: ConnectionStatus, caps: Vec<KindCapability>) -> AppState {
    let mut state = AppState::new();
    assert_eq!(state.reduce(Input::OpenFolder { folder: folder(42), now_ms: 0 }), vec![Command::FlushSaves]);
    let commands = state.reduce(Input::SavesFlushed { ok: true });
    bind(state, commands, vec![], active, caps)
}

fn boot() -> AppState {
    boot_with(status(0, None, ConnectionState::None), c1_caps())
}

fn assert_no_prompt(state: &mut AppState) {
    assert!(!state.can_send());
    assert!(!state.reduce(Input::Submit { now_ms: 100 }).iter().any(|c| matches!(c, Command::Prompt { .. })));
}

fn check(state: &mut AppState) -> OpId {
    let commands = state.reduce(Input::CheckCodex);
    assert_eq!(commands.len(), 1, "{commands:?}");
    let pending = op(&commands, |c| match c {
        Command::CodexStatus { op, .. } => Some(*op),
        _ => None,
    });
    assert_eq!(state.connection_task(), ConnectionTask::Checking);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Checking));
    pending
}

fn signed_in(value: bool) -> Result<ReplyBody, ReplyError> {
    Ok(ReplyBody::CodexStatus { signed_in: value })
}

fn refused(code: &str) -> Result<ReplyBody, ReplyError> {
    Err(ReplyError::Connection { code: -32004, data: Some(code.into()) })
}

fn login(state: &mut AppState, provider: Provider) -> AttemptId {
    let commands = state.reduce(Input::SignIn(provider));
    let pending = op(&commands, |c| match c {
        Command::Login { op, provider: p, .. } if *p == provider => Some(*op),
        _ => None,
    });
    let attempt = AttemptId::parse(ATTEMPT).unwrap();
    assert!(reply(state, pending, Ok(ReplyBody::LoginStarted { attempt: attempt.clone() })).is_empty());
    attempt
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

// ── §5.3-7 / §3.3: status check lifetime ────────────────────────────────────────────────────

#[test]
fn codex_check_commits_only_the_two_valid_answers() {
    for (answer, auth) in [(true, CodexAuth::SignedIn), (false, CodexAuth::SignedOut)] {
        let mut state = boot();
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked, "a new engine starts unchecked");
        let pending = check(&mut state);
        assert_no_prompt(&mut state);
        assert!(reply(&mut state, pending, signed_in(answer)).is_empty(), "no follow-up, no polling");
        assert_eq!(state.codex_auth(), auth);
        assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::CodexChecked));
        assert_eq!(state.connection_task(), ConnectionTask::Idle);
        // Signed in is never a connection, and never Send.
        assert_eq!(state.connection().unwrap().state, ConnectionState::None);
        assert_no_prompt(&mut state);
    }
}

#[test]
fn codex_check_error_invalidates_the_cache_and_busy_keeps_it() {
    for (result, kept) in [
        (refused("codex_unavailable"), false),
        (refused("codex_auth_method_unsupported"), false),
        (refused("codex_unsafe"), false),
        (refused("future_unknown_code"), false),
        (Err(ReplyError::Timeout), false),
        (Err(ReplyError::Closed), false),
        // A client-refused object (true/none, false/chatgpt, …) arrives as a general error.
        (Err(ReplyError::Remote { code: -32603, message: "malformed status".into() }), false),
        (Err(ReplyError::Connection { code: -32001, data: Some("connection_busy".into()) }), true),
    ] {
        let mut state = boot();
        let first = check(&mut state);
        reply(&mut state, first, signed_in(true));
        assert_eq!(state.codex_auth(), CodexAuth::SignedIn);
        let second = check(&mut state);
        reply(&mut state, second, result.clone());
        let expected = if kept { CodexAuth::SignedIn } else { CodexAuth::Unchecked };
        assert_eq!(state.codex_auth(), expected, "{result:?}");
        assert!(
            matches!(
                state.connection_outcome(),
                Some(ConnectionOutcome::Failed { action: ConnectionAction::CheckCodex, .. })
            ),
            "{result:?}"
        );
        assert_no_prompt(&mut state);
    }
}

#[test]
fn late_check_after_disconnect_commits_nothing() {
    for answer in [true, false] {
        let mut state = boot();
        let pending = check(&mut state);
        // A Disconnect cannot start while checking (one task at a time) …
        assert!(state.reduce(Input::Disconnect(Provider::Codex)).is_empty());
        // … so the check is answered by a late result after the Disconnect that follows it.
        reply(&mut state, pending, signed_in(answer));
        let commands = state.reduce(Input::Disconnect(Provider::Codex));
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked, "Disconnect forgets the observation");
        let disconnect = op(&commands, |c| match c {
            Command::Disconnect { op, .. } => Some(*op),
            _ => None,
        });
        // The same op id answered twice (a duplicated late reply) is ignored as unknown.
        assert!(reply(&mut state, pending, signed_in(!answer)).is_empty());
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
        reply(&mut state, disconnect, Ok(ReplyBody::ConnectionChanged(status(1, None, ConnectionState::None))));
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
    }
}

#[test]
fn late_check_after_folder_switch_or_restart_commits_nothing() {
    for answer in [true, false] {
        // Folder switch: FolderRunId changes (Some(a) → Some(b)) and the generation ends.
        let mut state = boot();
        let old_generation = state.generation();
        let pending = check(&mut state);
        state.reduce(Input::OpenFolder { folder: folder(43), now_ms: 1 });
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
        let late = Input::Engine {
            generation: old_generation,
            event: EngineEvent::Reply { op: pending, result: signed_in(answer) },
        };
        assert!(state.reduce(late).is_empty());
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
        state.reduce(Input::SavesFlushed { ok: true });
        let start = state.reduce(Input::EngineShutDown { generation: old_generation });
        let mut state = bind(state, start, vec![], status(0, None, ConnectionState::None), c1_caps());
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked, "the new folder's engine starts unchecked");
        let late = Input::Engine {
            generation: old_generation,
            event: EngineEvent::Reply { op: pending, result: signed_in(answer) },
        };
        assert!(state.reduce(late).is_empty());
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked, "no revival in the new generation");
        assert_no_prompt(&mut state);

        // Restart of the same folder: same FolderRunId, new generation.
        let mut state = boot();
        let pending = check(&mut state);
        let old_generation = state.generation();
        event(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(1) }));
        let start = state.reduce(Input::RestartEngine);
        let mut state = bind(state, start, vec![], status(0, None, ConnectionState::None), c1_caps());
        let late = Input::Engine {
            generation: old_generation,
            event: EngineEvent::Reply { op: pending, result: signed_in(answer) },
        };
        assert!(state.reduce(late).is_empty());
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
        assert_no_prompt(&mut state);
    }
}

#[test]
fn a_new_engine_never_inherits_the_old_cache() {
    let mut state = boot();
    let pending = check(&mut state);
    reply(&mut state, pending, signed_in(true));
    assert_eq!(state.codex_auth(), CodexAuth::SignedIn);
    let old_generation = state.generation();
    event(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(1) }));
    let start = state.reduce(Input::RestartEngine);
    assert!(state.generation() > old_generation);
    let state = bind(state, start, vec![], status(0, None, ConnectionState::None), c1_caps());
    assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
}

#[test]
fn check_needs_a_codex_capability_an_unlocked_kind_and_no_other_task() {
    // No Codex capability.
    let mut state = boot_with(
        status(0, None, ConnectionState::None),
        vec![cap("claude_code", true, true, ExecutionPolicy::Fixture)],
    );
    assert!(state.reduce(Input::CheckCodex).is_empty());
    // Locked in this build (`release_gate`).
    let mut state = AppState::new();
    state.reduce(Input::OpenFolder { folder: folder(42), now_ms: 0 });
    let commands = state.reduce(Input::SavesFlushed { ok: true });
    let locked = KindInfo {
        kind: CODEX.into(),
        label: "Codex CLI (ChatGPT)".into(),
        available: false,
        locked: Some("release_gate".into()),
        signed_in: Some(false),
    };
    let mut state = bind(state, commands, vec![locked], status(0, None, ConnectionState::None), c1_caps());
    assert!(state.reduce(Input::CheckCodex).is_empty());
    assert!(state.reduce(Input::SignIn(Provider::Codex)).is_empty());
    // Another task runs (a Claude sign-in shares the engine's one auth slot).
    let mut state = boot();
    login(&mut state, Provider::ClaudeCode);
    assert!(state.reduce(Input::CheckCodex).is_empty());
    // No folder: there is no engine to ask (one engine per folder), so nothing is sent.
    let mut empty = AppState::new();
    assert!(empty.reduce(Input::CheckCodex).is_empty());
}

// ── §5.3-5 / §5.3-12: Codex Send stays off in C1 ───────────────────────────────────────────

#[test]
fn codex_ready_never_sends_whatever_the_capability_says() {
    // Mutants "canChat forced true" and "user_codex mapped to text_only" both land here.
    for policy in
        [ExecutionPolicy::Disabled, ExecutionPolicy::Fixture, ExecutionPolicy::TextOnly, ExecutionPolicy::UserCodex]
    {
        for can_chat in [false, true] {
            let mut state =
                boot_with(status(0, Some(CODEX), ConnectionState::Ready), vec![cap(CODEX, true, can_chat, policy)]);
            assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable), "{policy:?}/{can_chat}");
            assert_no_prompt(&mut state);
            let pending = check(&mut state);
            reply(&mut state, pending, signed_in(true));
            assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable));
            assert_no_prompt(&mut state);
        }
    }
}

#[test]
fn user_codex_policy_is_not_a_send_reason_for_other_kinds_either() {
    let mut state = boot_with(
        status(0, Some("claude_code"), ConnectionState::Ready),
        vec![cap("claude_code", true, true, ExecutionPolicy::UserCodex)],
    );
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable));
    assert_no_prompt(&mut state);
}

#[test]
fn codex_sign_in_success_is_only_an_observation() {
    let mut state = boot();
    let attempt = login(&mut state, Provider::Codex);
    assert_eq!(state.connection_task(), ConnectionTask::SigningIn(Provider::Codex));
    let commands = event(
        &mut state,
        EngineEvent::LoginEnded { provider: Provider::Codex, attempt: attempt.clone(), ok: true, code: None },
    );
    assert_eq!(state.codex_auth(), CodexAuth::SignedIn);
    assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::SignedIn(Provider::Codex)));
    assert!(commands.iter().any(|c| matches!(c, Command::ListConnections { .. })));
    assert!(!commands.iter().any(|c| matches!(c, Command::CodexStatus { .. })), "no automatic re-check");
    assert_no_prompt(&mut state);
    // Duplicate end: nothing.
    assert!(
        event(&mut state, EngineEvent::LoginEnded { provider: Provider::Codex, attempt, ok: true, code: None })
            .is_empty()
    );
}

#[test]
fn codex_sign_in_failure_codes_read_as_failures_and_cancel_as_cancel() {
    for code in [
        "codex_login_interaction_required",
        "codex_login_timeout",
        "codex_auth_method_unsupported",
        "codex_not_found",
        "chatgpt_login_failed",
        "future_unknown_code",
    ] {
        let mut state = boot();
        let attempt = login(&mut state, Provider::Codex);
        event(
            &mut state,
            EngineEvent::LoginEnded { provider: Provider::Codex, attempt, ok: false, code: Some(code.into()) },
        );
        assert_eq!(
            state.connection_outcome(),
            Some(&ConnectionOutcome::Failed {
                action: ConnectionAction::SignIn(Provider::Codex),
                failure: ConnectionFailure::Code(code.into()),
            })
        );
        let known = ConnectionFailure::Code(code.into()).known_code().is_some();
        assert_eq!(known, code.starts_with("codex_"), "{code}: old chatgpt_* and unknown codes are general");
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
        assert_no_prompt(&mut state);
    }
    let mut state = boot();
    let attempt = login(&mut state, Provider::Codex);
    event(
        &mut state,
        EngineEvent::LoginEnded {
            provider: Provider::Codex,
            attempt,
            ok: false,
            code: Some("codex_login_cancelled".into()),
        },
    );
    assert_eq!(state.connection_outcome(), Some(&ConnectionOutcome::SignInCancelled(Provider::Codex)));
}

#[test]
fn codex_connect_is_validated_and_refusals_stay_with_the_action() {
    let mut state = boot();
    assert!(state.reduce(Input::Connect(ConnectTarget::Codex { model: Some(" ".into()) })).is_empty());
    let commands = state.reduce(Input::Connect(ConnectTarget::Codex { model: None }));
    let pending = op(&commands, |c| match c {
        Command::SetConnection { op, target: ConnectTarget::Codex { model: None }, .. } => Some(*op),
        _ => None,
    });
    reply(&mut state, pending, refused("codex_version_unsupported"));
    assert_eq!(
        state.connection_outcome(),
        Some(&ConnectionOutcome::Failed {
            action: ConnectionAction::Connect(Provider::Codex),
            failure: ConnectionFailure::Code("codex_version_unsupported".into()),
        })
    );
    assert_eq!(state.connection().unwrap().state, ConnectionState::None);
    assert_no_prompt(&mut state);
}

// ── §5.3-8: cancel in the attempt's own namespace ──────────────────────────────────────────

#[test]
fn cancel_goes_to_the_attempts_own_namespace_once() {
    for provider in Provider::ALL {
        let mut state = boot();
        let attempt = login(&mut state, provider);
        let commands = state.reduce(Input::CancelSignIn);
        assert_eq!(cancels(&commands), vec![(provider, attempt.clone())]);
        assert!(state.reduce(Input::CancelSignIn).is_empty(), "once");
        // The other namespace's end with the same id is not this attempt.
        let other = match provider {
            Provider::ClaudeCode => Provider::Codex,
            Provider::Codex => Provider::ClaudeCode,
        };
        assert!(
            event(
                &mut state,
                EngineEvent::LoginEnded { provider: other, attempt: attempt.clone(), ok: true, code: None }
            )
            .is_empty()
        );
        // Settings closed: a later success commits nothing.
        assert!(event(&mut state, EngineEvent::LoginEnded { provider, attempt, ok: true, code: None }).is_empty());
        assert_ne!(state.connection_outcome(), Some(&ConnectionOutcome::SignedIn(provider)));
        assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
    }
}

#[test]
fn foreign_namespace_end_leaves_the_attempt_running() {
    let mut state = boot();
    let attempt = login(&mut state, Provider::Codex);
    assert!(
        event(
            &mut state,
            EngineEvent::LoginEnded { provider: Provider::ClaudeCode, attempt: attempt.clone(), ok: true, code: None }
        )
        .is_empty()
    );
    assert_eq!(state.signing_in(), Some(Provider::Codex));
    assert_eq!(state.current_login_attempt(), Some(&attempt));
}

// ── §5.3-9: deprecated notifications / old capabilities ────────────────────────────────────

#[test]
fn deprecated_notification_turns_connection_features_off() {
    let mut state = boot_with(status(0, Some("claude_code"), ConnectionState::Ready), c1_caps());
    assert!(state.can_send());
    let attempt = login(&mut state, Provider::Codex);
    let commands = event(&mut state, EngineEvent::ConnectionIncompatible);
    // The provider work is cancelled in its own namespace; nothing is opened.
    assert_eq!(cancels(&commands), vec![(Provider::Codex, attempt.clone())]);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(state.signing_in(), None);
    assert_eq!(state.capabilities(), &Capabilities::Incompatible);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable));
    assert_no_prompt(&mut state);
    // Nothing connection-related can start again on this engine.
    for input in [
        Input::CheckCodex,
        Input::CheckConnections,
        Input::SignIn(Provider::Codex),
        Input::SignIn(Provider::ClaudeCode),
        Input::Connect(ConnectTarget::ClaudeCode { model: None }),
        Input::Disconnect(Provider::ClaudeCode),
    ] {
        assert!(state.reduce(input).is_empty());
    }
    // The attempt's late end and a repeat notification change nothing.
    assert!(
        event(&mut state, EngineEvent::LoginEnded { provider: Provider::Codex, attempt, ok: true, code: None })
            .is_empty()
    );
    assert!(event(&mut state, EngineEvent::ConnectionIncompatible).is_empty());
    assert_eq!(state.capabilities(), &Capabilities::Incompatible);
}

#[test]
fn deprecated_notification_drops_a_running_check() {
    let mut state = boot();
    let pending = check(&mut state);
    event(&mut state, EngineEvent::ConnectionIncompatible);
    reply(&mut state, pending, signed_in(true));
    assert_eq!(state.codex_auth(), CodexAuth::Unchecked);
    assert_no_prompt(&mut state);
}

#[test]
fn old_capabilities_version_is_incompatible_and_sticky() {
    let mut state = AppState::new();
    state.reduce(Input::OpenFolder { folder: folder(42), now_ms: 0 });
    let commands = state.reduce(Input::SavesFlushed { ok: true });
    let init = op(&commands, |c| match c {
        Command::Initialize { op, .. } => Some(*op),
        _ => None,
    });
    let commands = reply(&mut state, init, Ok(ReplyBody::Initialized));
    let open = op(&commands, |c| match c {
        Command::OpenWorkspace { op, .. } => Some(*op),
        _ => None,
    });
    let commands =
        reply(&mut state, open, Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: folder(42), branch: None })));
    let list = op(&commands, |c| match c {
        Command::ListConnections { op, .. } => Some(*op),
        _ => None,
    });
    let caps = op(&commands, |c| match c {
        Command::ConnectionCapabilities { op, .. } => Some(*op),
        _ => None,
    });
    reply(
        &mut state,
        list,
        Ok(ReplyBody::Connections { kinds: vec![], active: status(0, Some("claude_code"), ConnectionState::Ready) }),
    );
    reply(&mut state, caps, Ok(ReplyBody::CapabilitiesIncompatible));
    assert_eq!(state.capabilities(), &Capabilities::Incompatible);
    assert_no_prompt(&mut state);
    assert!(state.reduce(Input::CheckConnections).is_empty());
    assert!(state.reduce(Input::SignIn(Provider::ClaudeCode)).is_empty());
}

#[test]
fn incompatibility_belongs_to_one_engine() {
    let mut state = boot();
    event(&mut state, EngineEvent::ConnectionIncompatible);
    let old_generation = state.generation();
    // A late incompatible notice of the old engine does not reach the next one.
    event(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(1) }));
    let start = state.reduce(Input::RestartEngine);
    let mut state = bind(state, start, vec![], status(0, Some("claude_code"), ConnectionState::Ready), c1_caps());
    assert!(
        state
            .reduce(Input::Engine { generation: old_generation, event: EngineEvent::ConnectionIncompatible })
            .is_empty()
    );
    assert_eq!(state.capabilities(), &Capabilities::Known(c1_caps()));
    assert!(state.can_send());
    assert_ne!(Generation(0), state.generation());
}
