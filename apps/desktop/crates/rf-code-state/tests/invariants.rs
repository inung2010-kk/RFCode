//! The GUARD3 G0 F2·F5 approval invariants and the RFEngineKit state rules, one test per claim.
//! Test names are referenced from the G1-A report.

use rf_code_state::{
    AppState, ApprovalRequest, Command, ConnectionState, ConnectionStatus, ConvId, Decision, EngineEvent, EnginePhase,
    EngineStop, Failure, Folder, FolderIdentity, FolderRunId, Generation, HandshakeStep, Input, Message, Notice, OpId,
    OptionKind, PermissionOption, PermissionOutcome, ReplyBody, ReplyError, RequestId, StopReason, WorkspaceInfo,
};

const SESSION: &str = "sess-1";
/// The one conversation of `AppState::new()` is saved when its turn ends (G4-A).
const SAVE: Command = Command::SaveConversation(ConvId(0));

fn opt(id: &str, kind: &str) -> PermissionOption {
    PermissionOption { option_id: id.into(), name: format!("{id} label"), kind: OptionKind::from_wire(kind) }
}

fn request(id: RequestId) -> ApprovalRequest {
    ApprovalRequest {
        request_id: id,
        session_id: SESSION.into(),
        tool_call_id: Some("call-7".into()),
        title: Some("Write  file ✓".into()),
        target: Some("/tmp/공백 있는/../a.txt".into()),
        content_hash: Some("sha256:00FFab".into()),
        options: vec![opt("allow-1", "allow_once"), opt("always-1", "allow_always"), opt("reject-1", "reject_once")],
        raw_params: "{ \"sessionId\":\"sess-1\" ,\"toolCall\":{\"x\":1.50}, \"options\":[] }".into(),
    }
}

fn engine(state: &mut AppState, event: EngineEvent) -> Vec<Command> {
    let generation = state.generation();
    state.reduce(Input::Engine { generation, event })
}

fn reply(state: &mut AppState, op: OpId, result: Result<ReplyBody, ReplyError>) -> Vec<Command> {
    engine(state, EngineEvent::Reply { op, result })
}

fn folder() -> Folder {
    Folder {
        path: "/Users/example/Projects/App".into(),
        identity: FolderIdentity { dev: "1".into(), ino: "42".into(), birth_sec: "1700000000".into(), birth_nsec: 0 },
    }
}

/// G4-B: choose the folder; with nothing to save the engine starts at once.
fn start(state: &mut AppState) -> Vec<Command> {
    let mut out = state.reduce(Input::OpenFolder { folder: folder(), now_ms: 0 });
    assert_eq!(out, vec![Command::FlushSaves]);
    out = state.reduce(Input::SavesFlushed { ok: true });
    out
}

/// `initialize` answered, then `_rf/workspace/open` answered with the same folder.
fn initialized(state: &mut AppState, init: OpId) -> Vec<Command> {
    let out = reply(state, init, Ok(ReplyBody::Initialized));
    let open = out
        .iter()
        .find_map(|c| match c {
            Command::OpenWorkspace { op, folder: f, .. } if *f == folder() => Some(*op),
            _ => None,
        })
        .expect("workspace/open after initialize");
    let out = reply(
        state,
        open,
        Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: folder(), branch: Some("main".into()) })),
    );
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

fn op_of(commands: &[Command]) -> OpId {
    commands
        .iter()
        .find_map(|c| match c {
            Command::Initialize { op, .. } | Command::NewSession { op, .. } | Command::Prompt { op, .. } => Some(*op),
            _ => None,
        })
        .expect("a command with an op")
}

fn ready() -> AppState {
    let mut state = AppState::new();
    let start = start(&mut state);
    let open = initialized(&mut state, op_of(&start));
    reply(&mut state, op_of(&open), Ok(ReplyBody::SessionCreated { session_id: SESSION.into() }));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state
}

/// A running turn and its prompt op.
fn streaming() -> (AppState, OpId) {
    let mut state = ready();
    state.reduce(Input::SetDraft("hello".into()));
    let commands = state.reduce(Input::Submit { now_ms: 1 });
    let op = op_of(&commands);
    assert!(state.turn().is_some());
    (state, op)
}

/// A running turn with approval `id` shown.
fn pending(id: RequestId) -> (AppState, OpId) {
    let (mut state, op) = streaming();
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(id.clone())));
    assert!(out.is_empty());
    assert_eq!(state.pending_approval().map(|p| &p.request_id), Some(&id));
    (state, op)
}

fn respond(generation: u64, id: RequestId, outcome: PermissionOutcome) -> Command {
    Command::RespondPermission { generation: Generation(generation), request_id: id, outcome }
}

fn rejected(id: RequestId) -> Command {
    respond(1, id, PermissionOutcome::Selected { option_id: "reject-1".into() })
}

fn responses(commands: &[Command]) -> usize {
    commands.iter().filter(|c| matches!(c, Command::RespondPermission { .. })).count()
}

// ── F2: an error response (or any end of the turn) discards the pending approval ──────────────

#[test]
fn f2_error_response_refuses_and_discards_pending() {
    let (mut state, op) = pending(RequestId::Int(5));
    let out = reply(&mut state, op, Err(ReplyError::Remote { code: -32603, message: "boom".into() }));
    assert_eq!(out, vec![rejected(RequestId::Int(5)), SAVE]);
    assert_eq!(state.pending_approval(), None);
    assert_eq!(state.phase(), &EnginePhase::Ready);
    assert!(state.is_answered(&RequestId::Int(5)));
}

#[test]
fn f2_timeout_refuses_and_discards_pending() {
    let (mut state, op) = pending(RequestId::Int(5));
    let out = reply(&mut state, op, Err(ReplyError::Timeout));
    assert_eq!(out, vec![rejected(RequestId::Int(5)), SAVE]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f2_prompt_finished_refuses_and_discards_pending() {
    let (mut state, op) = pending(RequestId::Int(5));
    let out = reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    assert_eq!(out, vec![rejected(RequestId::Int(5)), SAVE]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f2_allow_after_error_response_sends_nothing() {
    let (mut state, op) = pending(RequestId::Int(5));
    reply(&mut state, op, Err(ReplyError::Remote { code: -1, message: String::new() }));
    let out = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(5), decision: Decision::AllowOnce });
    assert!(out.is_empty());
}

#[test]
fn f2_engine_stopped_discards_pending_without_writing() {
    let (mut state, _) = pending(RequestId::Int(5));
    let out = engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(1) }));
    assert_eq!(out, vec![SAVE], "no engine write, only the transcript is saved");
    assert_eq!(state.pending_approval(), None);
    assert_eq!(state.phase(), &EnginePhase::Failed(Failure::Stopped(EngineStop::Exited { code: Some(1) })));
    let late = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(5), decision: Decision::AllowOnce });
    assert!(late.is_empty());
}

#[test]
fn f2_protocol_violation_discards_pending_without_writing() {
    let (mut state, _) = pending(RequestId::Int(5));
    let out = engine(&mut state, EngineEvent::Stopped(EngineStop::ProtocolViolation));
    assert_eq!(out, vec![SAVE]);
    assert_eq!(state.pending_approval(), None);
}

// ── F2: approvals exist only while a turn streams ────────────────────────────────────────────

#[test]
fn f2_permission_while_starting_is_refused_not_shown() {
    let mut state = AppState::new();
    start(&mut state);
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(1))));
    assert_eq!(out, vec![rejected(RequestId::Int(1))]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f2_permission_while_ready_is_refused_not_shown() {
    let mut state = ready();
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(1))));
    assert_eq!(out, vec![rejected(RequestId::Int(1))]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f2_permission_while_cancelling_is_refused_not_shown() {
    let (mut state, _) = streaming();
    state.reduce(Input::StopTurn);
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(1))));
    assert_eq!(out, vec![rejected(RequestId::Int(1))]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f2_permission_for_another_session_is_refused() {
    let (mut state, _) = streaming();
    let mut other = request(RequestId::Int(1));
    other.session_id = "sess-other".into();
    let out = engine(&mut state, EngineEvent::PermissionRequested(other));
    assert_eq!(out, vec![rejected(RequestId::Int(1))]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f2_second_concurrent_permission_is_refused_first_kept() {
    let (mut state, _) = pending(RequestId::Int(1));
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(2))));
    assert_eq!(out, vec![rejected(RequestId::Int(2))]);
    assert_eq!(state.pending_approval().map(|p| &p.request_id), Some(&RequestId::Int(1)));
}

#[test]
fn f2_permission_while_closing_is_refused() {
    let (mut state, _) = streaming();
    state.reduce(Input::WindowClosing);
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(1))));
    assert_eq!(out, vec![rejected(RequestId::Int(1))]);
    assert_eq!(state.phase(), &EnginePhase::Closing);
}

#[test]
fn f2_resolve_with_wrong_id_sends_nothing() {
    let (mut state, _) = pending(RequestId::Int(1));
    let out = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(2), decision: Decision::AllowOnce });
    assert!(out.is_empty());
    assert!(state.pending_approval().is_some());
}

#[test]
fn f2_stop_turn_refuses_pending_cancels_and_drops_chunks() {
    let (mut state, op) = pending(RequestId::Int(3));
    let out = state.reduce(Input::StopTurn);
    assert_eq!(
        out,
        vec![
            rejected(RequestId::Int(3)),
            Command::CancelTurn { generation: Generation(1), session_id: SESSION.into() }
        ]
    );
    engine(&mut state, EngineEvent::AgentChunk { session_id: SESSION.into(), text: "late".into() });
    assert!(!state.messages().iter().any(|m| matches!(m, Message::Agent { .. })));
    assert!(!state.can_send());
    reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Cancelled }));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    assert_eq!(state.messages().last(), Some(&Message::Notice(Notice::TurnCancelled)));
}

#[test]
fn f2_window_closing_refuses_cancels_and_shuts_down_once() {
    let (mut state, _) = pending(RequestId::Int(3));
    let out = state.reduce(Input::WindowClosing);
    assert_eq!(
        out,
        vec![
            rejected(RequestId::Int(3)),
            Command::CancelTurn { generation: Generation(1), session_id: SESSION.into() },
            SAVE,
            Command::ShutdownEngine { generation: Generation(1) },
        ]
    );
    assert!(state.reduce(Input::WindowClosing).is_empty());
    engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(0) }));
    assert_eq!(state.phase(), &EnginePhase::Closed);
}

// ── F5: a request id is answered at most once; duplicates are refused ────────────────────────

#[test]
fn f5_answered_id_repeated_is_not_shown_nor_answered_again() {
    let (mut state, _) = pending(RequestId::Int(9));
    let first = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(9), decision: Decision::Deny });
    assert_eq!(responses(&first), 1);
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(9))));
    assert_eq!(responses(&out), 0);
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }, SAVE]);
    assert_eq!(state.pending_approval(), None);
    assert_eq!(state.phase(), &EnginePhase::Failed(Failure::DuplicateRequestId));
}

#[test]
fn f5_pending_id_repeated_fails_closed_with_one_refusal() {
    let (mut state, _) = pending(RequestId::Str("p".into()));
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Str("p".into()))));
    assert_eq!(
        out,
        vec![rejected(RequestId::Str("p".into())), Command::ShutdownEngine { generation: Generation(1) }, SAVE]
    );
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f5_refused_id_repeated_is_not_answered_again() {
    let mut state = ready();
    let first = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(4))));
    assert_eq!(responses(&first), 1);
    let second = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(4))));
    assert_eq!(responses(&second), 0);
}

#[test]
fn f5_double_resolve_sends_one_answer() {
    let (mut state, _) = pending(RequestId::Int(9));
    let a = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(9), decision: Decision::AllowOnce });
    let b = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(9), decision: Decision::AllowOnce });
    let c = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(9), decision: Decision::Deny });
    assert_eq!(responses(&a) + responses(&b) + responses(&c), 1);
}

#[test]
fn f5_int_and_string_ids_are_distinct() {
    let (mut state, _) = pending(RequestId::Int(1));
    state.reduce(Input::ResolveApproval { request_id: RequestId::Int(1), decision: Decision::Deny });
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Str("1".into()))));
    assert!(out.is_empty());
    assert_eq!(state.pending_approval().map(|p| &p.request_id), Some(&RequestId::Str("1".into())));
}

#[test]
fn f5_answered_ids_are_per_generation() {
    let (mut state, _) = pending(RequestId::Int(1));
    state.reduce(Input::ResolveApproval { request_id: RequestId::Int(1), decision: Decision::Deny });
    engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(1) }));
    let restart = state.reduce(Input::RestartEngine);
    assert_eq!(state.generation(), Generation(2));
    assert!(!state.is_answered(&RequestId::Int(1)));
    let open = initialized(&mut state, op_of(&restart));
    reply(&mut state, op_of(&open), Ok(ReplyBody::SessionCreated { session_id: SESSION.into() }));
    state.reduce(Input::SetDraft("again".into()));
    state.reduce(Input::Submit { now_ms: 1 });
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(RequestId::Int(1))));
    assert!(out.is_empty());
    assert!(state.pending_approval().is_some());
}

// ── F5: the request is kept as received; allow is only the engine's allow_once id ────────────

#[test]
fn f5_approval_request_is_kept_as_received() {
    let sent = request(RequestId::Str("req-✓".into()));
    let (mut state, _) = streaming();
    engine(&mut state, EngineEvent::PermissionRequested(sent.clone()));
    let shown = state.pending_approval().expect("shown");
    assert_eq!(shown, &sent);
    assert_eq!(shown.raw_params, sent.raw_params);
    assert_eq!(shown.options, sent.options);
    assert_eq!(shown.target, sent.target);
    assert_eq!(shown.content_hash, sent.content_hash);
}

#[test]
fn f5_allow_sends_the_engines_allow_once_id() {
    let (mut state, _) = pending(RequestId::Int(2));
    let out = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(2), decision: Decision::AllowOnce });
    assert_eq!(out, vec![respond(1, RequestId::Int(2), PermissionOutcome::Selected { option_id: "allow-1".into() })]);
    assert_eq!(state.pending_approval(), None);
}

#[test]
fn f5_allow_without_allow_once_option_sends_nothing() {
    let mut only_always = request(RequestId::Int(2));
    only_always.options = vec![opt("always-1", "allow_always"), opt("reject-1", "reject_once")];
    let (mut state, _) = streaming();
    engine(&mut state, EngineEvent::PermissionRequested(only_always));
    let out = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(2), decision: Decision::AllowOnce });
    assert!(out.is_empty());
    assert!(state.pending_approval().is_some());
    let deny = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(2), decision: Decision::Deny });
    assert_eq!(deny, vec![rejected(RequestId::Int(2))]);
}

#[test]
fn f5_deny_without_reject_once_option_cancels() {
    let mut no_reject = request(RequestId::Int(2));
    no_reject.options = vec![opt("allow-1", "allow_once"), opt("never", "reject_always")];
    let (mut state, _) = streaming();
    engine(&mut state, EngineEvent::PermissionRequested(no_reject));
    let out = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(2), decision: Decision::Deny });
    assert_eq!(out, vec![respond(1, RequestId::Int(2), PermissionOutcome::Cancelled)]);
}

// ── Generations, handshake, connection status, conversation (RFEngineKit semantics) ──────────

#[test]
fn stale_generation_inputs_are_ignored() {
    let (mut state, op) = streaming();
    let stale = Generation(0);
    for event in [
        EngineEvent::PermissionRequested(request(RequestId::Int(1))),
        EngineEvent::AgentChunk { session_id: SESSION.into(), text: "x".into() },
        EngineEvent::Reply { op, result: Err(ReplyError::Timeout) },
        EngineEvent::Stopped(EngineStop::Killed),
    ] {
        assert!(state.reduce(Input::Engine { generation: stale, event }).is_empty());
    }
    assert!(state.turn().is_some_and(|turn| turn.pending.is_none()));
    assert_eq!(state.messages().len(), 1);
}

#[test]
fn handshake_error_fails_and_shuts_down() {
    let mut state = AppState::new();
    let start = start(&mut state);
    assert_eq!(start[0], Command::SpawnEngine { generation: Generation(1), run: FolderRunId(1), cwd: folder().path });
    let out = reply(&mut state, op_of(&start), Err(ReplyError::Timeout));
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
    assert_eq!(
        state.phase(),
        &EnginePhase::Failed(Failure::Handshake { step: HandshakeStep::Initialize, error: ReplyError::Timeout })
    );
}

#[test]
fn unexpected_reply_body_fails_closed() {
    let mut state = AppState::new();
    let start = start(&mut state);
    let out = reply(&mut state, op_of(&start), Ok(ReplyBody::SessionCreated { session_id: "x".into() }));
    assert_eq!(out, vec![Command::ShutdownEngine { generation: Generation(1) }]);
    assert_eq!(state.phase(), &EnginePhase::Failed(Failure::UnexpectedReply));
}

#[test]
fn restart_only_from_failed() {
    let mut state = ready();
    assert!(state.reduce(Input::RestartEngine).is_empty());
    // Choosing the bound folder again only checks it (G4-B): no new engine.
    let again = state.reduce(Input::OpenFolder { folder: folder(), now_ms: 9 });
    assert!(matches!(&again[..], [Command::RefreshWorkspace { generation: Generation(1), .. }]));
    assert_eq!(state.generation(), Generation(1));
}

#[test]
fn stale_connection_status_is_ignored() {
    let mut state = ready();
    let status = |seq, model: &str| ConnectionStatus {
        seq,
        kind: Some("byok".into()),
        state: ConnectionState::Ready,
        code: None,
        model: Some(model.into()),
        key_hint: Some("ab12".into()),
        account: None,
    };
    engine(&mut state, EngineEvent::Connection(status(2, "new")));
    engine(&mut state, EngineEvent::Connection(status(2, "same-seq")));
    engine(&mut state, EngineEvent::Connection(status(1, "old")));
    assert_eq!(state.connection().and_then(|c| c.model.as_deref()), Some("new"));
}

#[test]
fn submit_moves_the_draft_verbatim() {
    let mut state = ready();
    state.reduce(Input::SetDraft("  두 줄\n  text ".into()));
    let out = state.reduce(Input::Submit { now_ms: 1 });
    assert!(matches!(&out[..], [Command::Prompt { text, .. }] if text == "  두 줄\n  text "));
    assert_eq!(state.draft(), "");
    assert_eq!(state.messages(), &[Message::User { turn: 1, text: "  두 줄\n  text ".into() }]);
}

#[test]
fn blank_draft_or_running_turn_cannot_send() {
    let mut state = ready();
    state.reduce(Input::SetDraft(" \n\t".into()));
    assert!(!state.can_send());
    assert!(state.reduce(Input::Submit { now_ms: 1 }).is_empty());
    let (mut busy, _) = streaming();
    busy.reduce(Input::SetDraft("next".into()));
    assert!(!busy.can_send());
    assert!(busy.reduce(Input::Submit { now_ms: 1 }).is_empty());
}

#[test]
fn chunks_append_to_the_current_turn_only() {
    let (mut state, op) = streaming();
    engine(&mut state, EngineEvent::AgentChunk { session_id: SESSION.into(), text: "Hel".into() });
    engine(&mut state, EngineEvent::AgentChunk { session_id: SESSION.into(), text: "lo".into() });
    engine(&mut state, EngineEvent::AgentChunk { session_id: "other".into(), text: "!!".into() });
    reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }));
    engine(&mut state, EngineEvent::AgentChunk { session_id: SESSION.into(), text: "after".into() });
    assert_eq!(state.messages().last(), Some(&Message::Agent { turn: 1, text: "Hello".into() }));
}

// ── G2-A: the app's worker reports a child that never started ─────────────────────────────────

#[test]
fn g2_spawn_failure_fails_without_writing_and_can_restart() {
    let mut state = AppState::new();
    start(&mut state);
    let out = engine(&mut state, EngineEvent::Stopped(EngineStop::SpawnFailed));
    assert!(out.is_empty(), "a child that never started takes no writes: {out:?}");
    assert_eq!(state.phase(), &EnginePhase::Failed(Failure::Stopped(EngineStop::SpawnFailed)));
    assert_eq!(state.messages(), &[Message::Notice(Notice::EngineFailed(Failure::Stopped(EngineStop::SpawnFailed)))]);
    let restart = state.reduce(Input::RestartEngine);
    assert!(matches!(
        &restart[..],
        [Command::SpawnEngine { generation: Generation(2), .. }, Command::Initialize { generation: Generation(2), .. }]
    ));
}
