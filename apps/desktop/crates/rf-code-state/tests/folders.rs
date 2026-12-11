//! G4-B: one open folder, one engine. Test names are referenced from the G4-B report.

use rf_code_state::{
    AppState, ApprovalRequest, Command, ConvId, Decision, EngineEvent, EnginePhase, EngineStop, Failure, Folder,
    FolderIdentity, FolderRunId, FolderStatus, Generation, Input, Message, Notice, OpId, OptionKind, PermissionOption,
    PermissionOutcome, ReplyBody, ReplyError, RequestId, SendBlock, StopReason, StoredMeta, WorkspaceError,
    WorkspaceInfo,
};

fn folder_at(path: &str, ino: &str) -> Folder {
    Folder {
        path: path.into(),
        identity: FolderIdentity { dev: "1".into(), ino: ino.into(), birth_sec: "1700000000".into(), birth_nsec: 5 },
    }
}

fn a() -> Folder {
    folder_at("/Users/example/Projects/A", "42")
}

fn b() -> Folder {
    folder_at("/Users/example/Projects/B 한글", "43")
}

fn engine(state: &mut AppState, event: EngineEvent) -> Vec<Command> {
    let generation = state.generation();
    state.reduce(Input::Engine { generation, event })
}

fn reply(state: &mut AppState, op: OpId, result: Result<ReplyBody, ReplyError>) -> Vec<Command> {
    engine(state, EngineEvent::Reply { op, result })
}

fn find_op(commands: &[Command], pick: fn(&Command) -> Option<OpId>) -> OpId {
    commands.iter().find_map(pick).unwrap_or_else(|| panic!("command missing in {commands:?}"))
}

fn init_op(c: &Command) -> Option<OpId> {
    match c {
        Command::Initialize { op, .. } => Some(*op),
        _ => None,
    }
}

fn open_op(c: &Command) -> Option<OpId> {
    match c {
        Command::OpenWorkspace { op, .. } => Some(*op),
        _ => None,
    }
}

fn session_op(c: &Command) -> Option<OpId> {
    match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    }
}

fn prompt_op(c: &Command) -> Option<OpId> {
    match c {
        Command::Prompt { op, .. } => Some(*op),
        _ => None,
    }
}

fn refresh_op(c: &Command) -> Option<OpId> {
    match c {
        Command::RefreshWorkspace { op, .. } => Some(*op),
        _ => None,
    }
}

fn opened(folder: &Folder) -> Result<ReplyBody, ReplyError> {
    Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: folder.clone(), branch: Some("main".into()) }))
}

/// Up to the `_rf/workspace/open` reply; returns that reply's commands.
fn bind(state: &mut AppState, start: &[Command], folder: &Folder) -> Vec<Command> {
    let out = reply(state, find_op(start, init_op), Ok(ReplyBody::Initialized));
    assert!(out.iter().all(|c| matches!(c, Command::OpenWorkspace { .. })), "only the bind before it matched: {out:?}");
    let out = reply(state, find_op(&out, open_op), opened(folder));
    connected(state, &out);
    out
}

/// G4-C bootstrap: answer this engine's connection snapshot (Claude Code ready, seq 0) and its
/// capabilities (chat allowed, test build), so Send depends only on what each test changes.
fn connected(state: &mut AppState, out: &[Command]) {
    use rf_code_state::{ConnectionState, ConnectionStatus, ExecutionPolicy, KindCapability};
    for c in out {
        match c {
            Command::ListConnections { op, .. } => {
                let active = ConnectionStatus {
                    seq: 0,
                    kind: Some("claude_code".into()),
                    state: ConnectionState::Ready,
                    code: None,
                    model: None,
                    key_hint: None,
                    account: None,
                };
                reply(state, *op, Ok(ReplyBody::Connections { kinds: vec![], active }));
            }
            Command::ConnectionCapabilities { op, .. } => {
                let kind = KindCapability {
                    kind: "claude_code".into(),
                    can_login: true,
                    can_chat: true,
                    policy: ExecutionPolicy::Fixture,
                };
                reply(state, *op, Ok(ReplyBody::Capabilities(vec![kind])));
            }
            _ => {}
        }
    }
}

/// The engine ready in `folder`, the active conversation on session `session`.
fn ready_in(folder: &Folder, session: &str) -> AppState {
    let mut state = AppState::new();
    assert_eq!(state.reduce(Input::OpenFolder { folder: folder.clone(), now_ms: 1 }), vec![Command::FlushSaves]);
    let start = state.reduce(Input::SavesFlushed { ok: true });
    let out = bind(&mut state, &start, folder);
    reply(&mut state, find_op(&out, session_op), Ok(ReplyBody::SessionCreated { session_id: session.into() }));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state
}

fn ask(state: &mut AppState, text: &str) -> OpId {
    state.reduce(Input::SetDraft(text.into()));
    find_op(&state.reduce(Input::Submit { now_ms: 10 }), prompt_op)
}

fn approval(id: i64, session: &str) -> ApprovalRequest {
    ApprovalRequest {
        request_id: RequestId::Int(id),
        session_id: session.into(),
        tool_call_id: None,
        title: Some("Simulated write (no file changes)".into()),
        target: Some("/Users/example/Projects/A/g4b-simulation.txt".into()),
        content_hash: None,
        options: vec![
            PermissionOption { option_id: "a".into(), name: "a".into(), kind: OptionKind::from_wire("allow_once") },
            PermissionOption { option_id: "r".into(), name: "r".into(), kind: OptionKind::from_wire("reject_once") },
        ],
        raw_params: "{}".into(),
    }
}

#[test]
fn g4b_first_screen_starts_no_engine_and_cannot_send() {
    let mut state = AppState::new();
    assert_eq!(state.phase(), &EnginePhase::Idle);
    assert_eq!(state.folder(), None);
    state.reduce(Input::SetDraft("hello".into()));
    assert_eq!(state.send_block(), Some(SendBlock::NoFolder));
    assert!(!state.can_send());
    assert!(state.reduce(Input::Submit { now_ms: 1 }).is_empty());
    assert!(state.reduce(Input::NewConversation { now_ms: 2 }).is_empty());
    assert!(state.reduce(Input::RestartEngine).is_empty());
    assert!(state.reduce(Input::RefreshFolder).is_empty());
}

#[test]
fn g4b_engine_starts_in_the_chosen_folder_and_waits_for_the_bind() {
    let mut state = AppState::new();
    state.reduce(Input::OpenFolder { folder: a(), now_ms: 1 });
    let start = state.reduce(Input::SavesFlushed { ok: true });
    assert_eq!(start[0], Command::SpawnEngine { generation: Generation(1), run: FolderRunId(1), cwd: a().path });
    let out = reply(&mut state, find_op(&start, init_op), Ok(ReplyBody::Initialized));
    assert!(matches!(&out[..], [Command::OpenWorkspace { folder, .. }] if *folder == a()));
    assert!(matches!(state.phase(), EnginePhase::Binding { .. }));
    state.reduce(Input::SetDraft("hi".into()));
    assert!(!state.can_send(), "no Send before the bind matched");
    let out = reply(&mut state, find_op(&out, open_op), opened(&a()));
    assert!(out.iter().any(|c| matches!(c, Command::NewSession { .. })));
    assert_eq!(state.folder().map(|f| f.branch.as_deref()), Some(Some("main")));
    assert_eq!(state.folder().map(|f| &f.status), Some(&FolderStatus::Bound));
}

#[test]
fn g4b_bind_of_another_folder_is_lost_and_not_restartable() {
    let mut state = AppState::new();
    state.reduce(Input::OpenFolder { folder: a(), now_ms: 1 });
    let start = state.reduce(Input::SavesFlushed { ok: true });
    let out = reply(&mut state, find_op(&start, init_op), Ok(ReplyBody::Initialized));
    // Same path, another directory (replaced between choice and spawn).
    let swapped = folder_at(&a().path, "99");
    let out = reply(&mut state, find_op(&out, open_op), opened(&swapped));
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
    assert_eq!(state.phase(), &EnginePhase::Failed(Failure::Workspace(WorkspaceError::Changed)));
    assert_eq!(state.send_block(), Some(SendBlock::FolderChanged));
    assert!(state.reduce(Input::RestartEngine).is_empty(), "a lost folder needs a new choice");
}

#[test]
fn g4b_workspace_error_codes_mark_the_folder_lost() {
    for error in WorkspaceError::ALL {
        let mut state = AppState::new();
        state.reduce(Input::OpenFolder { folder: a(), now_ms: 1 });
        let start = state.reduce(Input::SavesFlushed { ok: true });
        let out = reply(&mut state, find_op(&start, init_op), Ok(ReplyBody::Initialized));
        reply(&mut state, find_op(&out, open_op), Err(ReplyError::Workspace(error)));
        assert_eq!(state.folder().map(|f| &f.status), Some(&FolderStatus::Lost(error)));
        assert!(!state.can_send());
    }
}

#[test]
fn g4b_other_bind_errors_fail_but_can_restart_in_the_same_folder() {
    let mut state = AppState::new();
    state.reduce(Input::OpenFolder { folder: a(), now_ms: 1 });
    let start = state.reduce(Input::SavesFlushed { ok: true });
    let out = reply(&mut state, find_op(&start, init_op), Ok(ReplyBody::Initialized));
    reply(&mut state, find_op(&out, open_op), Err(ReplyError::Timeout));
    let restart = state.reduce(Input::RestartEngine);
    assert!(matches!(
        &restart[..],
        [Command::ShutdownEngine { .. }, Command::SpawnEngine { generation: Generation(2), run: FolderRunId(1), cwd }, Command::Initialize { .. }]
            if *cwd == a().path
    ));
}

#[test]
fn g4b_invalid_folders_are_ignored() {
    let mut state = AppState::new();
    let mut relative = a();
    relative.path = "Projects/A".into();
    let mut control = a();
    control.path = "/Users/a\nb".into();
    let mut zero = a();
    zero.identity.ino = "042".into();
    let mut nsec = a();
    nsec.identity.birth_nsec = 1_000_000_000;
    let mut long = a();
    long.path = format!("/{}", "x".repeat(4096));
    for bad in [relative, control, zero, nsec, long] {
        assert!(state.reduce(Input::OpenFolder { folder: bad, now_ms: 1 }).is_empty());
    }
    assert!(!state.switching());
}

#[test]
fn g4b_switch_order_refuse_cancel_save_stop_then_start() {
    let mut state = ready_in(&a(), "s0");
    let first = state.active_id();
    ask(&mut state, "question in A");
    engine(&mut state, EngineEvent::PermissionRequested(approval(7, "s0")));
    assert!(state.busy());

    let out = state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    assert_eq!(
        out,
        vec![
            Command::RespondPermission {
                generation: Generation(1),
                request_id: RequestId::Int(7),
                outcome: PermissionOutcome::Selected { option_id: "r".into() },
            },
            Command::CancelTurn { generation: Generation(1), session_id: "s0".into() },
            Command::SaveConversation(first),
            Command::FlushSaves,
        ]
    );
    assert!(!state.busy());
    assert_eq!(state.conversation(first).unwrap().messages().last(), Some(&Message::Notice(Notice::TurnCancelled)));

    // The flush alone is not enough while the save is unanswered (G4B-H1).
    assert!(state.reduce(Input::SavesFlushed { ok: true }).is_empty());
    // Saved: stop the old engine; nothing new starts yet.
    let out = state.reduce(Input::ConversationSaved { id: first, ok: true });
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
    assert_eq!(state.phase(), &EnginePhase::Switching);
    // Its own Stopped does not fail anything, and is not the go signal.
    assert!(engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(0) })).is_empty());
    assert!(state.reduce(Input::EngineShutDown { generation: Generation(0) }).is_empty());

    // The worker reports the process group gone: the new engine starts in B.
    let start = state.reduce(Input::EngineShutDown { generation: Generation(1) });
    assert_eq!(start[0], Command::SpawnEngine { generation: Generation(2), run: FolderRunId(2), cwd: b().path });
    // The conversation of A stays in A; B gets a new one.
    assert_ne!(state.active_id(), first);
    assert_eq!(state.conversation(first).unwrap().workspace(), Some(&a()));
    assert_eq!(state.active().workspace(), Some(&b()));
    let out = bind(&mut state, &start, &b());
    assert!(out.iter().any(|c| matches!(c, Command::NewSession { generation: Generation(2), .. })));
}

#[test]
fn g4b_late_chunk_and_allow_from_the_old_folder_change_nothing() {
    let mut state = ready_in(&a(), "s0");
    let first = state.active_id();
    ask(&mut state, "q");
    engine(&mut state, EngineEvent::PermissionRequested(approval(7, "s0")));
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    state.reduce(Input::ConversationSaved { id: first, ok: true });
    state.reduce(Input::SavesFlushed { ok: true });
    let start = state.reduce(Input::EngineShutDown { generation: Generation(1) });
    let out = bind(&mut state, &start, &b());
    reply(&mut state, find_op(&out, session_op), Ok(ReplyBody::SessionCreated { session_id: "s0".into() }));
    let before = state.conversation(first).unwrap().messages().to_vec();

    // Generation 1 events (same session id as the new run's) are stale.
    let stale = Generation(1);
    for event in [
        EngineEvent::AgentChunk { session_id: "s0".into(), text: "late".into() },
        EngineEvent::PermissionRequested(approval(8, "s0")),
        EngineEvent::Reply { op: OpId(1), result: Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }) },
        EngineEvent::Stopped(EngineStop::Killed),
    ] {
        assert!(state.reduce(Input::Engine { generation: stale, event }).is_empty());
    }
    // A late Allow for the old approval reaches nobody.
    assert!(
        state
            .reduce(Input::ResolveApproval { request_id: RequestId::Int(7), decision: Decision::AllowOnce })
            .is_empty()
    );
    assert_eq!(state.conversation(first).unwrap().messages(), &before[..]);
    assert!(state.active().messages().is_empty());
    assert_eq!(state.phase(), &EnginePhase::Ready);
}

#[test]
fn g4b_failed_save_aborts_the_switch() {
    let mut state = ready_in(&a(), "s0");
    let first = state.active_id();
    let op = ask(&mut state, "q");
    reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    // The turn-end save was still in flight when the switch began, and it failed.
    assert!(state.reduce(Input::ConversationSaved { id: first, ok: false }).is_empty());
    let out = state.reduce(Input::SavesFlushed { ok: true });
    assert!(out.is_empty(), "the old engine keeps running: {out:?}");
    assert!(state.switch_aborted());
    assert!(!state.switching());
    assert_eq!(state.folder().map(|f| &f.folder), Some(&a()));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state.reduce(Input::SetDraft("next".into()));
    assert!(state.can_send());
}

#[test]
fn g4b2_switch_aborted_stays_set_until_the_next_choice() {
    // G4B1-L1: the app shows the card only when this flag goes false -> true, because later
    // answers (a normal save, a failed save with its own card) leave it set.
    let mut state = ready_in(&a(), "s0");
    let first = asked_and_answered(&mut state);
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    state.reduce(Input::ConversationSaved { id: first, ok: false });
    state.reduce(Input::SavesFlushed { ok: true });
    assert!(state.switch_aborted());

    // Back in A: a turn that saves fine, then one whose save fails, change nothing here.
    for ok in [true, false] {
        state.reduce(Input::SetDraft("again".into()));
        let op = find_op(&state.reduce(Input::Submit { now_ms: 60 }), prompt_op);
        reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
        state.reduce(Input::ConversationSaved { id: first, ok });
        assert!(state.switch_aborted(), "ok={ok}");
        assert!(!state.switching());
    }

    // A new choice clears it, so a second stopped switch is news again.
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 70 });
    assert!(!state.switch_aborted());
}

/// Turn end in A, its save queued; returns the conversation.
fn asked_and_answered(state: &mut AppState) -> ConvId {
    let first = state.active_id();
    let op = ask(state, "q");
    let out = reply(state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    assert!(out.contains(&Command::SaveConversation(first)), "turn end saves: {out:?}");
    first
}

#[test]
fn g4b1_retry_after_a_failed_switch_save_saves_again() {
    // G4B-H1 (a): the failed save must not be forgotten by the next try.
    let mut state = ready_in(&a(), "s0");
    let first = asked_and_answered(&mut state);
    state.reduce(Input::ConversationSaved { id: first, ok: true });
    state.reduce(Input::SetDraft("more".into()));
    let op = find_op(&state.reduce(Input::Submit { now_ms: 20 }), prompt_op);
    reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    state.reduce(Input::SavesFlushed { ok: true });
    assert!(state.reduce(Input::ConversationSaved { id: first, ok: false }).is_empty());
    assert!(state.switch_aborted());
    assert_eq!(state.folder().map(|f| &f.folder), Some(&a()));

    // Disk still full, the user tries again at once: the conversation is written again and the
    // switch waits for that answer.
    let out = state.reduce(Input::OpenFolder { folder: b(), now_ms: 60 });
    assert_eq!(out, vec![Command::SaveConversation(first), Command::FlushSaves]);
    assert!(!state.switch_aborted());
    assert!(state.reduce(Input::SavesFlushed { ok: true }).is_empty(), "waits for the save");
    assert!(state.reduce(Input::ConversationSaved { id: first, ok: false }).is_empty());
    assert!(state.switch_aborted(), "a second failure stops it again");
    assert_eq!(state.phase(), &EnginePhase::Ready);

    // Space freed: the third try writes it, then switches.
    let out = state.reduce(Input::OpenFolder { folder: b(), now_ms: 70 });
    assert_eq!(out, vec![Command::SaveConversation(first), Command::FlushSaves]);
    assert!(state.reduce(Input::ConversationSaved { id: first, ok: true }).is_empty());
    let out = state.reduce(Input::SavesFlushed { ok: true });
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
}

#[test]
fn g4b1_an_old_failed_save_does_not_block_a_later_switch() {
    // G4B-H1 (b): a save that failed before the switch and was written later decides nothing.
    let mut state = ready_in(&a(), "s0");
    let first = asked_and_answered(&mut state);
    state.reduce(Input::ConversationSaved { id: first, ok: false });
    assert!(!state.switch_aborted(), "no switch was waiting");
    // The next turn end writes it (the failed save left it changed).
    state.reduce(Input::SetDraft("more".into()));
    let op = find_op(&state.reduce(Input::Submit { now_ms: 20 }), prompt_op);
    let out = reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    assert!(out.contains(&Command::SaveConversation(first)));
    state.reduce(Input::ConversationSaved { id: first, ok: true });

    // Nothing changed is left: the switch goes on at the flush.
    let out = state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    assert_eq!(out, vec![Command::FlushSaves]);
    let out = state.reduce(Input::SavesFlushed { ok: true });
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
    assert!(!state.switch_aborted());
}

#[test]
fn g4b1_a_failed_save_before_the_switch_is_written_by_it() {
    // The failed turn-end save left the conversation changed: the switch writes it again and
    // goes on when that works.
    let mut state = ready_in(&a(), "s0");
    let first = asked_and_answered(&mut state);
    state.reduce(Input::ConversationSaved { id: first, ok: false });
    let out = state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    assert_eq!(out, vec![Command::SaveConversation(first), Command::FlushSaves]);
    state.reduce(Input::SavesFlushed { ok: true });
    let out = state.reduce(Input::ConversationSaved { id: first, ok: true });
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
}

#[test]
fn g4b1_send_into_a_replaced_folder_loses_it() {
    // G4B-H2 (app side): the engine checks the root at Send; its workspace_changed or
    // workspace_missing answer marks the folder lost and blocks Send.
    for error in [WorkspaceError::Changed, WorkspaceError::Missing] {
        let mut state = ready_in(&a(), "s0");
        let op = ask(&mut state, "q");
        let out = reply(&mut state, op, Err(ReplyError::Workspace(error)));
        assert!(out.contains(&Command::ShutdownEngine { generation: Generation(1) }), "{out:?}");
        assert!(state.turn().is_none());
        assert_eq!(state.folder().map(|f| &f.status), Some(&FolderStatus::Lost(error)));
        assert_eq!(state.phase(), &EnginePhase::Failed(Failure::Workspace(error)));
        assert_eq!(state.send_block(), Some(SendBlock::FolderChanged));
        state.reduce(Input::SetDraft("again".into()));
        assert!(!state.can_send());
        assert!(state.reduce(Input::Submit { now_ms: 30 }).is_empty());
        assert!(state.reduce(Input::RestartEngine).is_empty(), "only a new choice continues");
        assert!(matches!(state.messages().first(), Some(Message::User { .. })), "the text stays");
    }
}

#[test]
fn g4b1_a_path_error_in_a_turn_fails_only_that_turn() {
    // A path_* code is about one path inside the folder, not the folder.
    let mut state = ready_in(&a(), "s0");
    let op = ask(&mut state, "q");
    let out = reply(&mut state, op, Err(ReplyError::Workspace(WorkspaceError::PathRace)));
    assert!(!out.iter().any(|c| matches!(c, Command::ShutdownEngine { .. })), "{out:?}");
    assert_eq!(state.folder().map(|f| &f.status), Some(&FolderStatus::Bound));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state.reduce(Input::SetDraft("again".into()));
    assert!(state.can_send());
}

#[test]
fn g4b_newest_choice_wins_during_a_switch() {
    let mut state = ready_in(&a(), "s0");
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    let c = folder_at("/Users/example/Projects/C", "44");
    assert!(state.reduce(Input::OpenFolder { folder: c.clone(), now_ms: 60 }).is_empty());
    state.reduce(Input::SavesFlushed { ok: true });
    let start = state.reduce(Input::EngineShutDown { generation: Generation(1) });
    assert!(matches!(&start[0], Command::SpawnEngine { cwd, .. } if *cwd == c.path));
}

#[test]
fn g4b_choosing_the_bound_folder_again_only_checks_it() {
    let mut state = ready_in(&a(), "s0");
    let out = state.reduce(Input::OpenFolder { folder: a(), now_ms: 5 });
    let check = find_op(&out, refresh_op);
    assert_eq!(out.len(), 1);
    state.reduce(Input::SetDraft("x".into()));
    assert_eq!(state.send_block(), Some(SendBlock::Checking));
    assert!(state.reduce(Input::RefreshFolder).is_empty(), "one check at a time");
    reply(&mut state, check, opened(&a()));
    assert!(state.can_send());
}

#[test]
fn g4b_refresh_mismatch_stops_turns_and_asks_for_a_new_choice() {
    let mut state = ready_in(&a(), "s0");
    ask(&mut state, "q");
    engine(&mut state, EngineEvent::PermissionRequested(approval(3, "s0")));
    let out = state.reduce(Input::RefreshFolder);
    let check = find_op(&out, refresh_op);
    let out = reply(&mut state, check, Err(ReplyError::Workspace(WorkspaceError::Missing)));
    assert!(out.contains(&Command::ShutdownEngine { generation: Generation(1) }));
    assert!(out.iter().any(|c| matches!(c, Command::RespondPermission { request_id: RequestId::Int(3), .. })));
    assert!(state.turn().is_none());
    assert_eq!(state.folder().map(|f| &f.status), Some(&FolderStatus::Lost(WorkspaceError::Missing)));
    assert_eq!(state.send_block(), Some(SendBlock::FolderChanged));
    // The text stays.
    assert!(matches!(state.messages().first(), Some(Message::User { .. })));
}

#[test]
fn g4b_lost_folder_continues_only_through_a_new_choice() {
    let mut state = ready_in(&a(), "s0");
    let check = find_op(&state.reduce(Input::RefreshFolder), refresh_op);
    reply(&mut state, check, opened(&folder_at(&a().path, "77")));
    engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(0) }));
    assert!(state.reduce(Input::RestartEngine).is_empty());
    // Chosen again (it is a new directory now): a new run.
    let renewed = folder_at(&a().path, "77");
    assert_eq!(state.reduce(Input::OpenFolder { folder: renewed.clone(), now_ms: 9 }), vec![Command::FlushSaves]);
    state.reduce(Input::SavesFlushed { ok: true });
    let start = state.reduce(Input::EngineShutDown { generation: Generation(1) });
    assert!(matches!(&start[0], Command::SpawnEngine { generation: Generation(2), run: FolderRunId(2), .. }));
}

#[test]
fn g4b_conversation_of_another_folder_is_read_only_here() {
    let mut state = ready_in(&b(), "s0");
    state.reduce(Input::Restored(vec![StoredMeta {
        id: ConvId(100),
        title: "A".into(),
        created_ms: 1,
        updated_ms: 1,
    }]));
    state.reduce(Input::SelectConversation(ConvId(100)));
    let body = vec![Message::User { turn: 0, text: "q".into() }];
    let out = state.reduce(Input::Loaded { id: ConvId(100), messages: Some(body.clone()), workspace: Some(a()) });
    assert!(out.is_empty(), "no session in another folder: {out:?}");
    state.reduce(Input::SetDraft("x".into()));
    assert_eq!(state.send_block(), Some(SendBlock::ChooseFolder));
    assert!(!state.can_send());
    assert!(state.reduce(Input::ContinueHere).is_empty(), "a bound conversation never moves");

    // Same path, other identity: the folder changed.
    state.reduce(Input::Restored(vec![StoredMeta {
        id: ConvId(200),
        title: "B".into(),
        created_ms: 2,
        updated_ms: 2,
    }]));
    state.reduce(Input::SelectConversation(ConvId(200)));
    state.reduce(Input::Loaded { id: ConvId(200), messages: Some(body), workspace: Some(folder_at(&b().path, "1")) });
    assert_eq!(state.send_block(), Some(SendBlock::FolderChanged));
}

#[test]
fn g4b_v1_conversation_binds_only_through_continue_here() {
    let mut state = ready_in(&a(), "s0");
    state.reduce(Input::Restored(vec![StoredMeta {
        id: ConvId(100),
        title: "v1".into(),
        created_ms: 1,
        updated_ms: 1,
    }]));
    state.reduce(Input::SelectConversation(ConvId(100)));
    let body = vec![Message::User { turn: 0, text: "q".into() }, Message::Agent { turn: 0, text: "a".into() }];
    let out = state.reduce(Input::Loaded { id: ConvId(100), messages: Some(body), workspace: None });
    assert!(out.is_empty(), "no session before the explicit choice: {out:?}");
    state.reduce(Input::SetDraft("follow-up".into()));
    assert_eq!(state.send_block(), Some(SendBlock::NeedsBinding));

    let out = state.reduce(Input::ContinueHere);
    assert_eq!(out[0], Command::SaveConversation(ConvId(100)), "the first binding is saved");
    let op = find_op(&out, session_op);
    reply(&mut state, op, Ok(ReplyBody::SessionCreated { session_id: "s1".into() }));
    assert_eq!(state.active().workspace(), Some(&a()));
    assert!(state.can_send());
    state.reduce(Input::Submit { now_ms: 5 });
    assert!(state.messages().contains(&Message::Notice(Notice::ContextNotCarried)), "context is still not carried");
}

#[test]
fn g4b_first_question_binds_a_conversation_made_before_the_folder() {
    let mut state = AppState::new();
    let first = state.active_id();
    state.reduce(Input::SetDraft("typed before choosing".into()));
    state.reduce(Input::OpenFolder { folder: a(), now_ms: 1 });
    let start = state.reduce(Input::SavesFlushed { ok: true });
    let out = bind(&mut state, &start, &a());
    reply(&mut state, find_op(&out, session_op), Ok(ReplyBody::SessionCreated { session_id: "s".into() }));
    assert_eq!(state.active_id(), first);
    assert_eq!(state.active().workspace(), None);
    state.reduce(Input::Submit { now_ms: 2 });
    assert_eq!(state.active().workspace(), Some(&a()));
}

#[test]
fn g4b_blank_conversation_follows_the_new_folder_and_drafts_do_not() {
    let mut state = ready_in(&a(), "s0");
    let blank = state.active_id();
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    state.reduce(Input::SavesFlushed { ok: true });
    state.reduce(Input::EngineShutDown { generation: Generation(1) });
    assert_eq!(state.active_id(), blank, "an empty conversation is reused");
    assert_eq!(state.active().workspace(), Some(&b()));

    let mut state = ready_in(&a(), "s0");
    let drafted = state.active_id();
    state.reduce(Input::SetDraft("for A".into()));
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    state.reduce(Input::SavesFlushed { ok: true });
    state.reduce(Input::EngineShutDown { generation: Generation(1) });
    assert_ne!(state.active_id(), drafted, "the draft stays with A");
    assert_eq!(state.conversation(drafted).unwrap().draft(), "for A");
    assert_eq!(state.conversation(drafted).unwrap().workspace(), Some(&a()));
}

#[test]
fn g4b_window_closing_during_a_switch_starts_nothing() {
    let mut state = ready_in(&a(), "s0");
    state.reduce(Input::OpenFolder { folder: b(), now_ms: 50 });
    state.reduce(Input::SavesFlushed { ok: true });
    state.reduce(Input::WindowClosing);
    assert!(state.reduce(Input::EngineShutDown { generation: Generation(1) }).is_empty());
    engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(0) }));
    assert_eq!(state.phase(), &EnginePhase::Closed);
}

#[test]
fn g4b_workspace_codes_need_their_rpc_code() {
    for error in WorkspaceError::ALL {
        assert_eq!(WorkspaceError::from_wire(error.rpc_code(), error.code()), Some(error));
        let other = if error.rpc_code() == -32602 { -32603 } else { -32602 };
        assert_eq!(WorkspaceError::from_wire(other, error.code()), None);
    }
    assert_eq!(WorkspaceError::from_wire(-32602, "session_not_found"), None);
}

#[test]
fn g4b_folder_commands_carry_generation_and_flush_does_not() {
    assert_eq!(Command::FlushSaves.generation(), None);
    assert_eq!(Command::RefreshWorkspace { generation: Generation(3), op: OpId(1) }.generation(), Some(Generation(3)));
    assert_eq!(
        Command::OpenWorkspace { generation: Generation(3), op: OpId(1), folder: a() }.generation(),
        Some(Generation(3))
    );
}
