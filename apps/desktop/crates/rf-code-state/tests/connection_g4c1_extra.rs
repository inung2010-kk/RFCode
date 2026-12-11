//! Independent G4-C1 contract probes (§2, §3.2, §6). Only public reducer inputs are used.

use rf_code_state::{
    AppState, AttemptId, Capabilities, Command, ConnectTarget, ConnectionAction, ConnectionBlock, ConnectionFailure,
    ConnectionOutcome, ConnectionState, ConnectionStatus, ConnectionTask, EngineEvent, EnginePhase, EngineStop,
    ExecutionPolicy, Folder, FolderIdentity, Generation, Input, KindCapability, OpId, Provider, ReplyBody, ReplyError,
    SendBlock, StopReason, WorkspaceError, WorkspaceInfo,
};

const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";
const NEXT_ATTEMPT: &str = "a_ffffffffffffffffffffffffffffffff";

fn folder(number: u64) -> Folder {
    Folder {
        path: format!("/synthetic/g4c1/folder-{number}"),
        identity: FolderIdentity {
            dev: "1".into(),
            ino: number.to_string(),
            birth_sec: "1700000000".into(),
            birth_nsec: 0,
        },
    }
}

fn status(seq: u64, state: ConnectionState) -> ConnectionStatus {
    ConnectionStatus {
        seq,
        kind: Some(Provider::ClaudeCode.wire().into()),
        state,
        code: (state == ConnectionState::Error).then(|| "unsupported".into()),
        model: None,
        key_hint: None,
        account: None,
    }
}

fn capabilities(can_chat: bool) -> ReplyBody {
    ReplyBody::Capabilities(
        Provider::ALL
            .into_iter()
            .map(|p| KindCapability {
                kind: p.wire().into(),
                can_login: true,
                can_chat,
                policy: ExecutionPolicy::Fixture,
            })
            .collect(),
    )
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

fn listed(active: ConnectionStatus) -> ReplyBody {
    ReplyBody::Connections { kinds: vec![], active }
}

/// Bind a synthetic folder and session, leaving the two connection snapshots pending.
fn bound(start: Option<(AppState, Vec<Command>)>) -> (AppState, OpId, OpId) {
    let (mut state, commands) = start.unwrap_or_else(|| {
        let mut state = AppState::new();
        assert_eq!(state.reduce(Input::OpenFolder { folder: folder(42), now_ms: 0 }), vec![Command::FlushSaves]);
        let commands = state.reduce(Input::SavesFlushed { ok: true });
        (state, commands)
    });
    let init = op(&commands, |c| match c {
        Command::Initialize { op, .. } => Some(*op),
        _ => None,
    });
    let commands = reply(&mut state, init, Ok(ReplyBody::Initialized));
    let open = op(&commands, |c| match c {
        Command::OpenWorkspace { op, .. } => Some(*op),
        _ => None,
    });
    let current_folder = state.folder().unwrap().folder.clone();
    let commands =
        reply(&mut state, open, Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: current_folder, branch: None })));
    let session = op(&commands, |c| match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    });
    let list = op(&commands, |c| match c {
        Command::ListConnections { op, .. } => Some(*op),
        _ => None,
    });
    let caps = op(&commands, |c| match c {
        Command::ConnectionCapabilities { op, .. } => Some(*op),
        _ => None,
    });
    reply(&mut state, session, Ok(ReplyBody::SessionCreated { session_id: "s_fixture".into() }));
    state.reduce(Input::SetDraft("synthetic question".into()));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    assert!(state.session_id().is_some());
    (state, list, caps)
}

fn boot(seq: u64, active: ConnectionState, can_chat: bool) -> AppState {
    let (mut state, list, caps) = bound(None);
    reply(&mut state, list, Ok(listed(status(seq, active))));
    reply(&mut state, caps, Ok(capabilities(can_chat)));
    state
}

fn ready() -> AppState {
    let state = boot(0, ConnectionState::Ready, true);
    assert!(state.can_send());
    state
}

fn assert_no_prompt(state: &mut AppState) {
    assert!(!state.can_send());
    assert!(!state.reduce(Input::Submit { now_ms: 100 }).iter().any(|c| matches!(c, Command::Prompt { .. })));
}

fn login(state: &mut AppState, provider: Provider, id: &str) -> AttemptId {
    let commands = state.reduce(Input::SignIn { provider, local_id: None });
    let pending = op(&commands, |c| match c {
        Command::Login { op, .. } => Some(*op),
        _ => None,
    });
    let attempt = AttemptId::parse(id).unwrap();
    reply(state, pending, Ok(ReplyBody::LoginStarted { attempt: attempt.clone() }));
    attempt
}

fn ended(provider: Provider, attempt: AttemptId, code: Option<&str>) -> EngineEvent {
    EngineEvent::LoginEnded { provider, attempt, ok: code.is_none(), local_id: None, code: code.map(Into::into) }
}

#[test]
fn seq_zero_bootstrap_waits_for_both_snapshots_in_either_order() {
    for caps_first in [false, true] {
        let (mut state, list, caps) = bound(None);
        assert_eq!(state.capabilities(), &Capabilities::Unknown);
        assert_no_prompt(&mut state);
        if caps_first {
            reply(&mut state, caps, Ok(capabilities(true)));
        } else {
            reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
        }
        assert_eq!(state.connection_block(), Some(ConnectionBlock::Checking));
        assert_no_prompt(&mut state);
        if caps_first {
            reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
        } else {
            reply(&mut state, caps, Ok(capabilities(true)));
        }
        assert_eq!(state.connection().unwrap().seq, 0);
        assert!(state.can_send());
    }
}

#[test]
fn equal_and_lower_seq_notifications_leave_the_entire_snapshot_unchanged() {
    for newest in [0, 9, u64::MAX] {
        let mut state = boot(newest, ConnectionState::Ready, true);
        let before = state.connection().cloned();
        for seq in [0, newest.saturating_sub(1), newest] {
            let mut stale = status(seq, ConnectionState::Error);
            stale.account = Some("Different account".into());
            assert!(event(&mut state, EngineEvent::Connection(stale)).is_empty());
            assert_eq!(state.connection(), before.as_ref());
            assert!(state.can_send());
        }
    }
}

#[test]
fn newer_status_replaces_ready_and_unknown_code_stays_a_general_error() {
    let mut state = ready();
    let mut failed = status(1, ConnectionState::Error);
    failed.code = Some("future_provider_error".into());
    event(&mut state, EngineEvent::Connection(failed.clone()));
    assert_eq!(state.connection(), Some(&failed));
    assert_eq!(ConnectionFailure::Code(failed.code.unwrap()).known_code(), None);
    assert_eq!(state.connection_block().unwrap().text(), "Connection unavailable");
    assert_no_prompt(&mut state);
}

#[test]
fn bootstrap_response_cannot_overwrite_a_newer_notification() {
    let (mut state, list, caps) = bound(None);
    event(&mut state, EngineEvent::Connection(status(8, ConnectionState::Error)));
    reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
    reply(&mut state, caps, Ok(capabilities(true)));
    assert_eq!(state.connection(), Some(&status(8, ConnectionState::Error)));
    assert_no_prompt(&mut state);
}

#[test]
fn same_or_lower_seq_status_results_cannot_spoil_ready() {
    for seq in [0, 6, 7] {
        let mut state = boot(7, ConnectionState::Ready, true);
        let commands = state.reduce(Input::Connect(ConnectTarget::ClaudeCode { model: None }));
        let pending = op(&commands, |c| match c {
            Command::SetConnection { op, .. } => Some(*op),
            _ => None,
        });
        reply(&mut state, pending, Ok(ReplyBody::ConnectionChanged(status(seq, ConnectionState::Error))));
        assert_eq!(state.connection(), Some(&status(7, ConnectionState::Ready)));
        assert!(state.can_send());
    }
}

#[test]
fn refused_operations_keep_ready_and_attach_only_an_action_failure() {
    for data in ["connection_locked", "connection_busy", "future_provider_error"] {
        let mut state = boot(7, ConnectionState::Ready, true);
        let commands = state.reduce(Input::Disconnect(Provider::ClaudeCode));
        let pending = op(&commands, |c| match c {
            Command::Disconnect { op, .. } => Some(*op),
            _ => None,
        });
        assert_no_prompt(&mut state);
        reply(&mut state, pending, Err(ReplyError::Connection { code: -32004, data: Some(data.into()) }));
        assert_eq!(state.connection(), Some(&status(7, ConnectionState::Ready)));
        assert_eq!(
            state.connection_outcome(),
            Some(&ConnectionOutcome::Failed {
                action: ConnectionAction::Disconnect(Provider::ClaudeCode),
                failure: ConnectionFailure::Code(data.into()),
            })
        );
        assert!(state.can_send());
    }
}

#[test]
fn foreign_generation_cannot_consume_current_ops_or_finish_current_login() {
    for provider in Provider::ALL {
        let mut state = ready();
        let attempt = login(&mut state, provider, ATTEMPT);
        let before = state.connection().cloned();
        for generation in [Generation(0), Generation(state.generation().0 + 1)] {
            for incoming in
                [EngineEvent::Connection(status(99, ConnectionState::Error)), ended(provider, attempt.clone(), None)]
            {
                assert!(state.reduce(Input::Engine { generation, event: incoming }).is_empty());
                assert_eq!(state.connection(), before.as_ref());
                assert_eq!(state.signing_in(), Some(provider));
            }
        }
    }
    let (mut state, list, caps) = bound(None);
    for (pending, body) in [(list, listed(status(0, ConnectionState::Ready))), (caps, capabilities(true))] {
        assert!(
            state
                .reduce(Input::Engine {
                    generation: Generation(0),
                    event: EngineEvent::Reply { op: pending, result: Ok(body.clone()) },
                })
                .is_empty()
        );
        reply(&mut state, pending, Ok(body));
    }
    assert!(state.can_send(), "foreign replies did not consume the current pending operations");
}

#[test]
fn folder_run_and_generation_advance_and_old_folder_events_are_ignored() {
    let mut state = ready();
    let old_generation = state.generation();
    let old_run = state.folder().unwrap().run;
    let attempt = login(&mut state, Provider::ChatGpt, ATTEMPT);
    state.reduce(Input::OpenFolder { folder: folder(43), now_ms: 1 });
    assert!(event(&mut state, ended(Provider::ChatGpt, attempt.clone(), None)).is_empty());
    assert_eq!(state.signing_in(), None);
    state.reduce(Input::SavesFlushed { ok: true });
    let start = state.reduce(Input::EngineShutDown { generation: old_generation });
    assert!(start.iter().any(|c| matches!(c, Command::SpawnEngine { generation, run, .. }
        if generation.0 > old_generation.0 && run.0 > old_run.0)));
    let (mut state, list, caps) = bound(Some((state, start)));
    assert_eq!(state.connection(), None);
    assert_eq!(state.capabilities(), &Capabilities::Unknown);
    for event in
        [EngineEvent::Connection(status(u64::MAX, ConnectionState::Ready)), ended(Provider::ChatGpt, attempt, None)]
    {
        assert!(state.reduce(Input::Engine { generation: old_generation, event }).is_empty());
    }
    reply(&mut state, caps, Ok(capabilities(true)));
    assert_no_prompt(&mut state);
    reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
    assert!(state.can_send(), "new engine accepts its own seq0 after a larger old-run seq");
}

#[test]
fn restart_resets_capabilities_and_status_before_the_new_snapshot() {
    let mut state = ready();
    let old_generation = state.generation();
    let run = state.folder().unwrap().run;
    event(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(1) }));
    let start = state.reduce(Input::RestartEngine);
    assert_eq!(state.folder().unwrap().run, run, "restart alone keeps the chosen folder run");
    assert!(state.generation() > old_generation);
    let (mut state, list, caps) = bound(Some((state, start)));
    reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
    assert_eq!(state.capabilities(), &Capabilities::Unknown);
    assert_no_prompt(&mut state);
    reply(&mut state, caps, Ok(capabilities(true)));
    assert!(state.can_send());
}

#[test]
fn send_truth_table_checks_all_32_combinations_and_connection_reason_text() {
    // The public folder gate is made unavailable by an outstanding refresh, preserving all
    // other gates independently. Lost/missing folders are exercised separately below.
    for mask in 0..32 {
        let legacy = mask & 1 != 0;
        let folder_confirmed = mask & 2 != 0;
        let ready = mask & 4 != 0;
        let can_chat = mask & 8 != 0;
        let idle = mask & 16 != 0;
        let mut state = boot(0, if ready { ConnectionState::Ready } else { ConnectionState::None }, can_chat);
        if !legacy {
            state.reduce(Input::SetDraft(" \n\t".into()));
        }
        if !folder_confirmed {
            state.reduce(Input::RefreshFolder);
            assert_eq!(state.send_block(), Some(SendBlock::Checking));
        }
        if !idle {
            state.reduce(Input::CheckConnections);
        }
        let reason = if !idle {
            Some("Checking connection")
        } else if !ready {
            Some("Connect a provider")
        } else if !can_chat {
            Some("Connection unavailable")
        } else {
            None
        };
        assert_eq!(state.connection_block().map(ConnectionBlock::text), reason, "mask={mask:05b}");
        let expected = legacy && folder_confirmed && ready && can_chat && idle;
        assert_eq!(state.can_send(), expected, "mask={mask:05b}");
        let commands = state.reduce(Input::Submit { now_ms: 100 });
        assert_eq!(commands.iter().any(|c| matches!(c, Command::Prompt { .. })), expected, "mask={mask:05b}");
    }
}

#[test]
fn every_connection_task_blocks_send_with_its_own_reason() {
    for task in [0, 1, 2, 3] {
        let mut state = ready();
        let (input, reason) = match task {
            0 => (Input::CheckConnections, "Checking connection"),
            1 => (Input::SignIn { provider: Provider::ChatGpt, local_id: None }, "Sign-in in progress"),
            2 => (Input::Connect(ConnectTarget::ClaudeCode { model: None }), "Connection change in progress"),
            _ => (Input::Disconnect(Provider::ClaudeCode), "Connection change in progress"),
        };
        assert!(!state.reduce(input).is_empty());
        assert_eq!(state.connection_block().unwrap().text(), reason);
        assert_no_prompt(&mut state);
    }
}

#[test]
fn ready_and_chat_do_not_bypass_a_missing_or_lost_folder() {
    let mut missing = AppState::new();
    missing.reduce(Input::SetDraft("question".into()));
    assert_eq!(missing.send_block(), Some(SendBlock::NoFolder));
    assert_no_prompt(&mut missing);
    let mut lost = ready();
    let commands = lost.reduce(Input::RefreshFolder);
    let pending = op(&commands, |c| match c {
        Command::RefreshWorkspace { op, .. } => Some(*op),
        _ => None,
    });
    reply(&mut lost, pending, Err(ReplyError::Workspace(WorkspaceError::Changed)));
    // Even a subsequent forged Ready notification cannot make this folder usable.
    event(&mut lost, EngineEvent::Connection(status(99, ConnectionState::Ready)));
    assert_eq!(lost.send_block(), Some(SendBlock::FolderChanged));
    assert_no_prompt(&mut lost);
}

#[test]
fn active_turn_blocks_a_second_prompt_until_terminal_reply() {
    let mut state = ready();
    let commands = state.reduce(Input::Submit { now_ms: 1 });
    let pending = op(&commands, |c| match c {
        Command::Prompt { op, .. } => Some(*op),
        _ => None,
    });
    state.reduce(Input::SetDraft("second question".into()));
    assert_eq!(state.connection_block(), None);
    assert_no_prompt(&mut state);
    reply(&mut state, pending, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    assert!(state.can_send());
}

#[test]
fn capabilities_method_not_found_is_unavailable_even_with_ready() {
    let (mut state, list, caps) = bound(None);
    reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
    reply(&mut state, caps, Err(ReplyError::Connection { code: -32601, data: None }));
    assert_eq!(state.capabilities(), &Capabilities::Unavailable);
    assert_eq!(state.connection_block().unwrap().text(), "Connection unavailable");
    assert_no_prompt(&mut state);
}

#[test]
fn disabled_or_missing_capability_never_allows_chat() {
    for kinds in [
        vec![],
        vec![KindCapability {
            kind: Provider::ClaudeCode.wire().into(),
            can_login: true,
            can_chat: true,
            policy: ExecutionPolicy::Disabled,
        }],
        vec![KindCapability {
            kind: Provider::ChatGpt.wire().into(),
            can_login: true,
            can_chat: true,
            policy: ExecutionPolicy::TextOnly,
        }],
    ] {
        let (mut state, list, caps) = bound(None);
        reply(&mut state, list, Ok(listed(status(0, ConnectionState::Ready))));
        reply(&mut state, caps, Ok(ReplyBody::Capabilities(kinds)));
        assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable));
        assert_no_prompt(&mut state);
    }
}

#[test]
fn cancel_ack_and_timeout_both_tombstone_late_login_endings() {
    for provider in Provider::ALL {
        for result in [Ok(ReplyBody::LoginCancelled), Err(ReplyError::Timeout)] {
            let mut state = ready();
            let attempt = login(&mut state, provider, ATTEMPT);
            let commands = state.reduce(Input::CancelSignIn);
            let pending = op(&commands, |c| match c {
                Command::CancelLogin { op, .. } => Some(*op),
                _ => None,
            });
            reply(&mut state, pending, result);
            let outcome = state.connection_outcome().cloned();
            let connection = state.connection().cloned();
            assert!(event(&mut state, ended(provider, attempt, None)).is_empty());
            assert_eq!(state.connection_outcome(), outcome.as_ref());
            assert_eq!(state.connection(), connection.as_ref());
            assert_eq!(state.signing_in(), None);
        }
    }
}

#[test]
fn provider_timeout_then_late_success_cannot_finish_a_new_attempt() {
    for provider in Provider::ALL {
        let mut state = ready();
        let old = login(&mut state, provider, ATTEMPT);
        let code = match provider {
            Provider::ClaudeCode => "claude_code_login_timeout",
            Provider::ChatGpt => "chatgpt_login_timeout",
        };
        event(&mut state, ended(provider, old.clone(), Some(code)));
        assert_eq!(
            state.connection_outcome(),
            Some(&ConnectionOutcome::Failed {
                action: ConnectionAction::SignIn(provider),
                failure: ConnectionFailure::Code(code.into()),
            })
        );
        login(&mut state, provider, NEXT_ATTEMPT);
        assert!(event(&mut state, ended(provider, old, None)).is_empty());
        assert_eq!(state.signing_in(), Some(provider));
        assert_eq!(state.connection_outcome(), None);
        assert_no_prompt(&mut state);
    }
}

#[test]
fn timed_out_login_ack_does_not_accept_a_late_ack_or_success() {
    for provider in Provider::ALL {
        let mut state = ready();
        let commands = state.reduce(Input::SignIn { provider, local_id: None });
        let pending = op(&commands, |c| match c {
            Command::Login { op, .. } => Some(*op),
            _ => None,
        });
        reply(&mut state, pending, Err(ReplyError::Timeout));
        let outcome = state.connection_outcome().cloned();
        let attempt = AttemptId::parse(ATTEMPT).unwrap();
        assert!(reply(&mut state, pending, Ok(ReplyBody::LoginStarted { attempt: attempt.clone() })).is_empty());
        assert!(event(&mut state, ended(provider, attempt, None)).is_empty());
        assert_eq!(state.connection_outcome(), outcome.as_ref());
        assert_eq!(state.signing_in(), None);
    }
}

#[test]
#[ignore = "G4C1-SWIFT4-1: login/ended success is accepted after Cancel before its acknowledgement"]
fn cancel_request_immediately_rejects_late_success_before_cancel_ack() {
    for provider in Provider::ALL {
        let mut state = ready();
        let attempt = login(&mut state, provider, ATTEMPT);
        state.reduce(Input::CancelSignIn);
        let before = state.connection_outcome().cloned();
        let commands = event(&mut state, ended(provider, attempt, None));
        assert!(commands.is_empty(), "a cancelled attempt must not refresh connections: {commands:?}");
        assert_eq!(state.connection_outcome(), before.as_ref());
        assert_ne!(state.connection_outcome(), Some(&ConnectionOutcome::SignedIn(provider)));
    }
}

#[test]
fn successful_sign_in_without_ready_cannot_enable_send() {
    for provider in Provider::ALL {
        let mut state = boot(0, ConnectionState::None, true);
        let attempt = login(&mut state, provider, ATTEMPT);
        event(&mut state, ended(provider, attempt, None));
        assert_eq!(state.connection().unwrap().state, ConnectionState::None);
        assert_eq!(state.connection_task(), ConnectionTask::Checking);
        assert_no_prompt(&mut state);
    }
}
