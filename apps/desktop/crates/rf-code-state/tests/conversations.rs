//! G4-A: several conversations over one engine. Each conversation owns its session and turn;
//! replies route by op, chunks and approvals by session id. Test names are referenced from the
//! G4-A report.

use rf_code_state::{
    AppState, ApprovalRequest, Command, ConvId, Decision, EngineEvent, EnginePhase, EngineStop, Folder, FolderIdentity,
    Input, Message, Notice, OpId, OptionKind, PermissionOption, PermissionOutcome, ReplyBody, ReplyError, RequestId,
    SESSION_CAP, Session, StopReason, StoredMeta, WorkspaceInfo, error_code,
};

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

fn created(state: &mut AppState, op: OpId, session: &str) -> Vec<Command> {
    reply(state, op, Ok(ReplyBody::SessionCreated { session_id: session.into() }))
}

fn chunk(state: &mut AppState, session: &str, text: &str) -> Vec<Command> {
    engine(state, EngineEvent::AgentChunk { session_id: session.into(), text: text.into() })
}

fn new_session_op(commands: &[Command]) -> Option<OpId> {
    commands.iter().find_map(|c| match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    })
}

fn prompt_op(commands: &[Command]) -> OpId {
    commands
        .iter()
        .find_map(|c| match c {
            Command::Prompt { op, .. } => Some(*op),
            _ => None,
        })
        .expect("a prompt")
}

fn closes(commands: &[Command]) -> Vec<String> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::CloseSession { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
        .collect()
}

/// Engine ready, the first conversation (id 0) on session "s0".
fn ready() -> AppState {
    let mut state = AppState::new();
    let start = start(&mut state);
    let init = start
        .iter()
        .find_map(|c| match c {
            Command::Initialize { op, .. } => Some(*op),
            _ => None,
        })
        .unwrap();
    let out = initialized(&mut state, init);
    created(&mut state, new_session_op(&out).unwrap(), "s0");
    assert_eq!(state.phase(), &EnginePhase::Ready);
    state
}

/// A new conversation at `now_ms` with its session `session` open.
fn open_new(state: &mut AppState, now_ms: u64, session: &str) -> ConvId {
    let out = state.reduce(Input::NewConversation { now_ms });
    created(state, new_session_op(&out).expect("session/new"), session);
    state.active_id()
}

fn ask(state: &mut AppState, text: &str, now_ms: u64) -> OpId {
    state.reduce(Input::SetDraft(text.into()));
    prompt_op(&state.reduce(Input::Submit { now_ms }))
}

fn finished(state: &mut AppState, op: OpId) -> Vec<Command> {
    reply(state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }))
}

fn request(id: i64, session: &str) -> ApprovalRequest {
    ApprovalRequest {
        request_id: RequestId::Int(id),
        session_id: session.into(),
        tool_call_id: None,
        title: None,
        target: None,
        content_hash: None,
        options: vec![
            PermissionOption { option_id: "a".into(), name: "a".into(), kind: OptionKind::from_wire("allow_once") },
            PermissionOption { option_id: "r".into(), name: "r".into(), kind: OptionKind::from_wire("reject_once") },
        ],
        raw_params: "{}".into(),
    }
}

fn meta(id: u64, title: &str) -> StoredMeta {
    StoredMeta { id: ConvId(id), title: title.into(), created_ms: id, updated_ms: id }
}

#[test]
fn g4a_chunks_route_by_session_while_two_turns_run() {
    let mut state = ready();
    let first = state.active_id();
    let a = ask(&mut state, "first question", 10);
    let second = open_new(&mut state, 20, "s1");
    let b = ask(&mut state, "second question", 30);
    assert_ne!(first, second);

    chunk(&mut state, "s0", "A1 ");
    chunk(&mut state, "s1", "B1");
    chunk(&mut state, "s0", "A2");
    chunk(&mut state, "nobody", "dropped");

    let agent = |state: &AppState, id| {
        state.conversation(id).unwrap().messages().iter().find_map(|m| match m {
            Message::Agent { text, .. } => Some(text.clone()),
            _ => None,
        })
    };
    assert_eq!(agent(&state, first).as_deref(), Some("A1 A2"));
    assert_eq!(agent(&state, second).as_deref(), Some("B1"));

    // Replies route by op: ending the first turn leaves the second running.
    assert_eq!(finished(&mut state, a), vec![Command::SaveConversation(first)]);
    assert!(state.conversation(first).unwrap().turn().is_none());
    assert!(state.conversation(second).unwrap().turn().is_some());
    assert_eq!(finished(&mut state, b), vec![Command::SaveConversation(second)]);
}

#[test]
fn g4a_approvals_belong_to_their_conversation() {
    let mut state = ready();
    let first = state.active_id();
    ask(&mut state, "q1", 10);
    let second = open_new(&mut state, 20, "s1");
    ask(&mut state, "q2", 30);

    assert!(engine(&mut state, EngineEvent::PermissionRequested(request(1, "s0"))).is_empty());
    assert!(engine(&mut state, EngineEvent::PermissionRequested(request(2, "s1"))).is_empty());
    // The view shows the active conversation's approval only.
    assert_eq!(state.active_id(), second);
    assert_eq!(state.pending_approval().map(|p| &p.request_id), Some(&RequestId::Int(2)));

    // An approval in a background conversation is still answered by its id.
    let out = state.reduce(Input::ResolveApproval { request_id: RequestId::Int(1), decision: Decision::Deny });
    assert_eq!(
        out,
        vec![Command::RespondPermission {
            generation: state.generation(),
            request_id: RequestId::Int(1),
            outcome: PermissionOutcome::Selected { option_id: "r".into() },
        }]
    );
    assert!(state.conversation(first).unwrap().turn().unwrap().pending.is_none());
    assert!(state.pending_approval().is_some(), "the other conversation's approval stays");

    // Stop in the active conversation refuses its approval and cancels only its session.
    let out = state.reduce(Input::StopTurn);
    assert!(out.contains(&Command::CancelTurn { generation: state.generation(), session_id: "s1".into() }));
    assert!(!out.iter().any(|c| matches!(c, Command::CancelTurn { session_id, .. } if session_id == "s0")));
}

#[test]
fn g4a_a_second_approval_in_one_turn_is_refused() {
    let mut state = ready();
    ask(&mut state, "q", 10);
    engine(&mut state, EngineEvent::PermissionRequested(request(1, "s0")));
    let out = engine(&mut state, EngineEvent::PermissionRequested(request(2, "s0")));
    assert_eq!(out.len(), 1, "refused: {out:?}");
    assert_eq!(state.pending_approval().map(|p| &p.request_id), Some(&RequestId::Int(1)));
}

#[test]
fn g4a_new_conversation_reuses_a_blank_one() {
    let mut state = ready();
    let first = state.active_id();
    assert!(state.reduce(Input::NewConversation { now_ms: 5 }).is_empty(), "already blank: no new session");
    assert_eq!(state.active_id(), first);
    assert_eq!(state.conversations().len(), 1);

    let op = ask(&mut state, "hello", 10);
    finished(&mut state, op);
    let second = open_new(&mut state, 20, "s1");
    assert_ne!(second, first);
    assert_eq!(state.conversations().len(), 2);
    assert_eq!(state.conversations()[0].id(), second, "newest first");
}

#[test]
fn g4a_ids_are_unique_even_in_the_same_millisecond() {
    let mut state = ready();
    let op = ask(&mut state, "a", 0);
    finished(&mut state, op);
    let b = open_new(&mut state, 0, "s1");
    let op = ask(&mut state, "b", 0);
    finished(&mut state, op);
    let c = open_new(&mut state, 0, "s2");
    let ids: std::collections::HashSet<_> = state.conversations().iter().map(|c| c.id()).collect();
    assert_eq!(ids.len(), 3);
    assert!(b.0 < c.0);
}

#[test]
fn g4a_title_is_the_start_of_the_first_question() {
    let mut state = ready();
    ask(&mut state, "  How do I\nsplit a string?  ", 10);
    assert_eq!(state.active().title(), Some("How do I"), "its first non-blank line, trimmed");
    let long = "가".repeat(500);
    let mut state = ready();
    ask(&mut state, &long, 10);
    assert!(state.active().title().unwrap().chars().count() == rf_code_state::TITLE_MAX_CHARS);
}

#[test]
fn g4a_restored_conversations_load_on_select_and_say_context_is_not_carried() {
    let mut state = ready();
    state.reduce(Input::Restored(vec![meta(100, "old one"), meta(300, "newer")]));
    assert_eq!(state.conversations().len(), 3);
    assert!(state.conversations().iter().all(|c| c.id() != ConvId(100) || !c.is_loaded()));

    // Selecting asks for the body first; no session until it is in.
    let out = state.reduce(Input::SelectConversation(ConvId(100)));
    assert_eq!(out, vec![Command::LoadConversation(ConvId(100))]);
    assert!(!state.can_send());

    let body = vec![Message::User { turn: 0, text: "q".into() }, Message::Agent { turn: 0, text: "a".into() }];
    let out = state.reduce(Input::Loaded { id: ConvId(100), messages: Some(body), workspace: Some(folder()) });
    let op = new_session_op(&out).expect("a fresh session");
    created(&mut state, op, "s9");
    // G4-B: resuming checks the folder once; Send waits for it.
    let check = out
        .iter()
        .find_map(|c| match c {
            Command::RefreshWorkspace { op, .. } => Some(*op),
            _ => None,
        })
        .expect("folder checked on resume");
    state.reduce(Input::SetDraft("follow-up".into()));
    assert!(!state.can_send());
    reply(&mut state, check, Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: folder(), branch: None })));

    state.reduce(Input::SetDraft("follow-up".into()));
    assert!(state.can_send());
    state.reduce(Input::Submit { now_ms: 400 });
    let notices = state.messages().iter().filter(|m| **m == Message::Notice(Notice::ContextNotCarried)).count();
    assert_eq!(notices, 1);
    assert_eq!(state.messages()[2], Message::Notice(Notice::ContextNotCarried), "said before the new question");
    assert_eq!(state.conversations()[0].id(), ConvId(100), "moved to the top by its new time");
}

#[test]
fn g4a_unreadable_file_is_shown_and_not_sent_or_saved() {
    let mut state = ready();
    state.reduce(Input::Restored(vec![meta(100, "broken")]));
    state.reduce(Input::SelectConversation(ConvId(100)));
    let out = state.reduce(Input::Loaded { id: ConvId(100), messages: None, workspace: None });
    assert!(out.is_empty(), "no session for an unreadable conversation");
    assert_eq!(state.messages(), &[Message::Notice(Notice::Unreadable)]);
    state.reduce(Input::SetDraft("x".into()));
    assert!(!state.can_send());
    assert!(!state.reduce(Input::WindowClosing).contains(&Command::SaveConversation(ConvId(100))));
}

#[test]
fn g4a_restored_list_does_not_duplicate_a_conversation_of_this_run() {
    // Asked and saved before the list came back: the listed file is that same conversation.
    let mut state = ready();
    let first = state.active_id();
    let op = ask(&mut state, "same id", 10);
    finished(&mut state, op);
    state.reduce(Input::Restored(vec![meta(first.0, "same id")]));
    assert_eq!(state.conversations().len(), 1);
    assert!(state.active().is_loaded());
    assert_eq!(state.active().title(), Some("same id"), "{:?}", state.active().messages());
    assert!(!state.active().is_blank());
}

#[test]
fn restored_does_not_drop_saved_conversation_on_clock_step_back() {
    // The clock went back: this run's first blank conversation got the id of a saved one.
    let mut state = AppState::at(1000);
    state.reduce(Input::SetDraft("typed while the list loads".into()));
    let saved = StoredMeta { id: ConvId(1000), title: "saved earlier".into(), created_ms: 900, updated_ms: 950 };
    state.reduce(Input::Restored(vec![saved.clone(), meta(1500, "newest saved")]));

    assert_eq!(state.conversations().len(), 3, "the saved one is listed, not dropped");
    let listed = state.conversation(ConvId(1000)).expect("saved conversation kept under its id");
    assert_eq!(listed.title(), Some("saved earlier"));
    assert!(!listed.is_loaded(), "it is the file's conversation, read when opened");

    // The blank one moved to a fresh id past every saved one and stays active with its draft.
    let blank = state.active_id();
    assert!(blank.0 > 1500, "{blank:?}");
    assert!(state.active().is_blank());
    assert_eq!(state.draft(), "typed while the list loads");
    let ids: std::collections::HashSet<_> = state.conversations().iter().map(|c| c.id()).collect();
    assert_eq!(ids.len(), 3, "ids stay unique");

    // Closing never saves over the file: the blank one is not saved, the saved one is not loaded.
    let out = state.reduce(Input::WindowClosing);
    assert!(!out.contains(&Command::SaveConversation(ConvId(1000))), "{out:?}");
}

#[test]
fn g4a_saved_only_at_turn_end_and_close_never_per_chunk() {
    let mut state = ready();
    let op = ask(&mut state, "q", 10);
    for _ in 0..50 {
        assert!(chunk(&mut state, "s0", "x").is_empty(), "no save per chunk");
    }
    assert_eq!(finished(&mut state, op), vec![Command::SaveConversation(ConvId(0))]);
    // Nothing changed since: closing does not save it again.
    let out = state.reduce(Input::WindowClosing);
    assert!(!out.contains(&Command::SaveConversation(ConvId(0))));

    // A running turn is saved at close with what streamed so far.
    let mut state = ready();
    ask(&mut state, "q", 10);
    chunk(&mut state, "s0", "partial");
    let out = state.reduce(Input::WindowClosing);
    let cancel = out.iter().position(|c| matches!(c, Command::CancelTurn { .. })).unwrap();
    let save = out.iter().position(|c| *c == Command::SaveConversation(ConvId(0))).unwrap();
    let shutdown = out.iter().position(|c| matches!(c, Command::ShutdownEngine { .. })).unwrap();
    assert!(cancel < save && save < shutdown);
}

#[test]
fn g4a_blank_conversations_are_never_saved() {
    let mut state = ready();
    state.reduce(Input::SetDraft("typed but not sent".into()));
    assert!(!state.reduce(Input::WindowClosing).iter().any(|c| matches!(c, Command::SaveConversation(_))));
}

#[test]
fn g4a_delete_running_conversation_closes_its_session_and_refuses_its_approval() {
    let mut state = ready();
    let first = state.active_id();
    let op = ask(&mut state, "q", 10);
    engine(&mut state, EngineEvent::PermissionRequested(request(7, "s0")));
    let out = state.reduce(Input::DeleteConversation { id: first, now_ms: 50 });
    assert!(matches!(&out[0], Command::RespondPermission { request_id: RequestId::Int(7), .. }));
    assert_eq!(closes(&out), vec!["s0".to_string()]);
    assert!(out.contains(&Command::DeleteStored(first)));
    assert!(state.conversation(first).is_none());
    // A fresh blank conversation replaces the last one and gets a session.
    assert_eq!(state.conversations().len(), 1);
    assert!(new_session_op(&out).is_some());
    // The cancelled prompt's reply and late chunks find nobody.
    assert!(reply(&mut state, op, Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Cancelled })).is_empty());
    assert!(chunk(&mut state, "s0", "late").is_empty());
    assert!(state.messages().is_empty());
}

#[test]
fn g4a_delete_while_session_opens_closes_it_on_arrival() {
    let mut state = ready();
    let op = ask(&mut state, "q", 10);
    finished(&mut state, op);
    let out = state.reduce(Input::NewConversation { now_ms: 20 });
    let opening = new_session_op(&out).unwrap();
    let id = state.active_id();
    state.reduce(Input::DeleteConversation { id, now_ms: 30 });
    let out = created(&mut state, opening, "s-late");
    assert_eq!(closes(&out), vec!["s-late".to_string()]);
}

#[test]
fn g4a_delete_selects_the_next_conversation() {
    let mut state = ready();
    let op = ask(&mut state, "q", 10);
    finished(&mut state, op);
    let second = open_new(&mut state, 20, "s1");
    let op = ask(&mut state, "q2", 25);
    finished(&mut state, op);
    let third = open_new(&mut state, 30, "s2");
    // Order: third, second, first. Deleting the top selects the one below it.
    state.reduce(Input::DeleteConversation { id: third, now_ms: 40 });
    assert_eq!(state.active_id(), second);
}

#[test]
fn g4a_delete_all_closes_every_session_and_starts_blank() {
    let mut state = ready();
    let op = ask(&mut state, "q", 10);
    finished(&mut state, op);
    open_new(&mut state, 20, "s1");
    ask(&mut state, "q2", 25);
    let out = state.reduce(Input::DeleteAllConversations { now_ms: 50 });
    let mut closed = closes(&out);
    closed.sort();
    assert_eq!(closed, vec!["s0".to_string(), "s1".to_string()]);
    assert!(out.contains(&Command::DeleteAllStored));
    assert_eq!(state.conversations().len(), 1);
    assert!(state.active().is_blank());
}

#[test]
fn g4a_sessions_past_the_cap_close_the_least_recently_used_idle_one() {
    let mut state = ready();
    let op = ask(&mut state, "q0", 1);
    finished(&mut state, op);
    for i in 1..SESSION_CAP as u64 {
        open_new(&mut state, 10 * i, &format!("s{i}"));
        let op = ask(&mut state, "q", 10 * i + 1);
        finished(&mut state, op);
    }
    assert_eq!(state.open_sessions(), SESSION_CAP);
    let out = state.reduce(Input::NewConversation { now_ms: 10_000 });
    assert_eq!(closes(&out), vec!["s0".to_string()], "the oldest used session goes");
    assert!(new_session_op(&out).is_some());
    assert_eq!(state.open_sessions(), SESSION_CAP);
    // Its conversation stays, and says so when used again.
    let first = state.conversation(ConvId(0)).unwrap();
    assert_eq!(first.session(), &Session::None);
    assert_eq!(first.messages(), &[Message::User { turn: 1, text: "q0".into() }]);
}

#[test]
fn g4a_running_sessions_are_never_evicted() {
    let mut state = ready();
    ask(&mut state, "q0", 1);
    for i in 1..SESSION_CAP as u64 {
        open_new(&mut state, 10 * i, &format!("s{i}"));
        ask(&mut state, "q", 10 * i + 1);
    }
    let out = state.reduce(Input::NewConversation { now_ms: 10_000 });
    assert!(closes(&out).is_empty());
    assert!(new_session_op(&out).is_none());
    assert_eq!(state.messages(), &[Message::Notice(Notice::SessionLimit)]);

    // When a turn elsewhere ends, its idle session makes room and the shown conversation opens.
    let busy = state.conversations().iter().find_map(|c| c.turn().map(|t| t.op)).unwrap();
    let out = finished(&mut state, busy);
    assert_eq!(closes(&out).len(), 1);
    assert!(new_session_op(&out).is_some());
}

#[test]
fn g4a_engine_session_limit_evicts_once_and_retries() {
    let mut state = ready();
    let op = ask(&mut state, "q", 1);
    finished(&mut state, op);
    let out = state.reduce(Input::NewConversation { now_ms: 10 });
    let opening = new_session_op(&out).unwrap();
    let limit = ReplyError::Remote { code: error_code::SESSION_LIMIT, message: "Session limit reached".into() };
    let out = reply(&mut state, opening, Err(limit.clone()));
    assert_eq!(closes(&out), vec!["s0".to_string()]);
    let retry = new_session_op(&out).expect("retried");
    // Nothing left to evict: the limit is shown, the engine keeps running.
    let out = reply(&mut state, retry, Err(limit));
    assert!(new_session_op(&out).is_none());
    assert_eq!(state.messages(), &[Message::Notice(Notice::SessionLimit)]);
    assert_eq!(state.phase(), &EnginePhase::Ready);
}

#[test]
fn g4a_other_session_failure_is_local_when_other_sessions_work() {
    let mut state = ready();
    let op = ask(&mut state, "q", 1);
    finished(&mut state, op);
    let out = state.reduce(Input::NewConversation { now_ms: 10 });
    let error = ReplyError::Remote { code: -32603, message: "boom".into() };
    reply(&mut state, new_session_op(&out).unwrap(), Err(error.clone()));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    assert_eq!(state.messages(), &[Message::Notice(Notice::SessionFailed(error))]);
}

#[test]
fn g4a_engine_stop_ends_every_turn_and_restart_reopens_only_the_active_one() {
    let mut state = ready();
    let first = state.active_id();
    ask(&mut state, "q1", 10);
    let second = open_new(&mut state, 20, "s1");
    ask(&mut state, "q2", 30);
    let out = engine(&mut state, EngineEvent::Stopped(EngineStop::Exited { code: Some(9) }));
    let mut saved: Vec<_> = out.iter().filter(|c| matches!(c, Command::SaveConversation(_))).cloned().collect();
    saved.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(saved.len(), 2);
    for id in [first, second] {
        let c = state.conversation(id).unwrap();
        assert!(c.turn().is_none() && c.session() == &Session::None);
        assert!(matches!(c.messages().last(), Some(Message::Notice(Notice::EngineFailed(_)))));
    }
    let out = state.reduce(Input::RestartEngine);
    let init = out
        .iter()
        .find_map(|c| match c {
            Command::Initialize { op, .. } => Some(*op),
            _ => None,
        })
        .unwrap();
    let out = initialized(&mut state, init);
    assert_eq!(out.iter().filter(|c| matches!(c, Command::NewSession { .. })).count(), 1, "lazy: active only");
}

#[test]
fn g4a_app_commands_have_no_generation() {
    for c in [
        Command::SaveConversation(ConvId(1)),
        Command::LoadConversation(ConvId(1)),
        Command::DeleteStored(ConvId(1)),
        Command::DeleteAllStored,
    ] {
        assert_eq!(c.generation(), None);
    }
}

#[test]
fn g4a_inputs_after_close_do_nothing() {
    let mut state = ready();
    state.reduce(Input::WindowClosing);
    assert!(state.reduce(Input::NewConversation { now_ms: 5 }).is_empty());
    assert!(state.reduce(Input::DeleteAllConversations { now_ms: 5 }).is_empty());
    assert!(state.reduce(Input::DeleteConversation { id: ConvId(0), now_ms: 5 }).is_empty());
}
