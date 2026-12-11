//! G4-C2 in the reducer (amendment r8.3, contract v8.3): the v6 consent, Codex questions, their
//! 60-second deadline, subtasks, the stall watchdog and the auth error. Only public inputs; no CLI,
//! home directory, Keychain or account. Time is the fake app clock of `Input::Tick`.

use rf_code_state::{
    AppState, Capabilities, CodexAsk, CodexAuth, CodexConsent, CodexEvent, CodexEventKind, CodexItem, CodexItemKind,
    CodexRefusal, CodexRequest, CodexResponse, Command, CommandAsk, CommandDecision, CommandKind, ConnectionBlock,
    ConnectionState, ConnectionStatus, ConsentTuple, EngineEvent, EnginePhase, ExecutionPolicy, FileAsk, FileDecision,
    Folder, FolderIdentity, Input, KindCapability, McpAction, McpAsk, McpMeta, McpMode, Message, Notice, OpId,
    ReplyBody, ReplyError, RequestId, WorkspaceInfo,
};

const CODEX: &str = "codex_app_server";
const SESSION: &str = "s_fixture";
const ROOT: &str = "thr_root";
const SCHEMA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn folder() -> Folder {
    Folder {
        path: "/synthetic/g4c2/folder".into(),
        identity: FolderIdentity { dev: "1".into(), ino: "42".into(), birth_sec: "1700000000".into(), birth_nsec: 0 },
    }
}

fn tuple() -> ConsentTuple {
    ConsentTuple {
        consent_version: rf_code_state::CONSENT_VERSION.into(),
        consent_sha256: rf_code_state::CONSENT_SHA256.into(),
        exact_cli_version: rf_code_state::EXACT_CLI_VERSION.into(),
        schema_sha256: SCHEMA.into(),
        contract_sha256: rf_code_state::CONTRACT_SHA256.into(),
    }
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

fn consent_get(commands: &[Command]) -> OpId {
    op(commands, |c| match c {
        Command::CodexConsentGet { op, .. } => Some(*op),
        _ => None,
    })
}

/// A bound engine with Codex active (`canChat`, `codex_passthrough`); returns the consent get.
fn boot() -> (AppState, OpId) {
    let mut state = AppState::new();
    state.reduce(Input::OpenFolder { folder: folder(), now_ms: 0 });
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
    let current = state.folder().unwrap().folder.clone();
    let commands =
        reply(&mut state, open, Ok(ReplyBody::WorkspaceOpened(WorkspaceInfo { folder: current, branch: None })));
    let pick = |f: fn(&Command) -> Option<OpId>| op(&commands, f);
    let session = pick(|c| match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    });
    let list = pick(|c| match c {
        Command::ListConnections { op, .. } => Some(*op),
        _ => None,
    });
    let caps = pick(|c| match c {
        Command::ConnectionCapabilities { op, .. } => Some(*op),
        _ => None,
    });
    reply(&mut state, session, Ok(ReplyBody::SessionCreated { session_id: SESSION.into() }));
    let ready = ConnectionStatus {
        seq: 0,
        kind: Some(CODEX.into()),
        state: ConnectionState::Ready,
        code: None,
        model: None,
        key_hint: None,
    };
    reply(&mut state, list, Ok(ReplyBody::Connections { kinds: vec![], active: ready }));
    let capability = KindCapability {
        kind: CODEX.into(),
        can_login: false,
        can_chat: true,
        policy: ExecutionPolicy::CodexPassthrough,
    };
    let commands = reply(&mut state, caps, Ok(ReplyBody::Capabilities(vec![capability])));
    assert_eq!(state.phase(), &EnginePhase::Ready);
    (state, consent_get(&commands))
}

/// Booted, consented, with a running Codex turn started at app clock `start`.
fn running(start: u64) -> AppState {
    let (mut state, get) = boot();
    reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: true }));
    state.reduce(Input::Tick { mono_ms: start });
    state.reduce(Input::SetDraft("synthetic question".into()));
    assert!(state.can_send());
    let commands = state.reduce(Input::Submit { now_ms: 1 });
    assert!(commands.iter().any(|c| matches!(c, Command::Prompt { .. })), "{commands:?}");
    assert!(state.codex_running());
    state
}

fn codex(state: &mut AppState, kind: CodexEventKind) -> Vec<Command> {
    let event = CodexEvent { session_id: SESSION.into(), root_thread_id: ROOT.into(), kind };
    self::event(state, EngineEvent::Codex(event))
}

fn tick(state: &mut AppState, ms: u64) -> Vec<Command> {
    state.reduce(Input::Tick { mono_ms: ms })
}

fn command_ask(kind: CommandKind) -> CodexAsk {
    CodexAsk::Command(CommandAsk {
        kind,
        command: Some("cargo test".into()),
        cwd: Some("/synthetic/g4c2/folder".into()),
        reason: None,
        network: None,
        additional_permissions: None,
        offered: None,
        execpolicy: None,
        network_amendments: vec![],
    })
}

fn request(id: RequestId, thread: &str, ask: CodexAsk) -> CodexEventKind {
    CodexEventKind::Request(Box::new(CodexRequest {
        request_id: id,
        session_id: SESSION.into(),
        method: "item/commandExecution/requestApproval".into(),
        thread_id: Some(thread.into()),
        turn_id: Some("turn_1".into()),
        item_id: Some("item_1".into()),
        ask,
    }))
}

fn ask_command(state: &mut AppState, id: RequestId) -> Vec<Command> {
    codex(state, request(id, ROOT, command_ask(CommandKind::Command)))
}

fn responses(commands: &[Command]) -> Vec<(RequestId, CodexResponse)> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::RespondCodex { request_id, response, .. } => Some((request_id.clone(), response.clone())),
            _ => None,
        })
        .collect()
}

fn declined(id: RequestId) -> Vec<(RequestId, CodexResponse)> {
    vec![(id, CodexResponse::Command(CommandDecision::Decline))]
}

fn cancels(commands: &[Command]) -> bool {
    commands.iter().any(|c| matches!(c, Command::CancelTurn { .. }))
}

fn refusals(state: &AppState) -> Vec<CodexRefusal> {
    state
        .messages()
        .iter()
        .filter_map(|m| match m {
            Message::Notice(Notice::CodexRefused { why, .. }) => Some(why.clone()),
            _ => None,
        })
        .collect()
}

// ── consent v6 ───────────────────────────────────────────────────────────────────────────

#[test]
fn codex_send_waits_for_the_current_v6_consent() {
    let (mut state, get) = boot();
    // Default: not consented, asking.
    assert_eq!(state.codex_consent(), &CodexConsent::Unknown);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::CodexConsent));
    reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: false }));
    assert_eq!(state.codex_consent(), &CodexConsent::Required(tuple()));
    assert_eq!(state.connection_block(), Some(ConnectionBlock::CodexConsent));
    state.reduce(Input::SetDraft("q".into()));
    assert!(!state.can_send());
    // Continue sends the shown tuple, accepted; nothing changes until the engine says so.
    let commands = state.reduce(Input::CodexConsent(true));
    let set = op(&commands, |c| match c {
        Command::CodexConsentSet { op, tuple: t, accepted: true, .. } if *t == tuple() => Some(*op),
        _ => None,
    });
    assert!(!state.can_send());
    // A second click while the first is out sends nothing.
    assert!(state.reduce(Input::CodexConsent(true)).is_empty());
    reply(&mut state, set, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: true }));
    assert!(state.codex_consent().accepted());
    assert_eq!(state.connection_block(), None);
    assert!(state.can_send());
    // Continue again sends nothing.
    assert!(state.reduce(Input::CodexConsent(true)).is_empty());
    // Withdraw: Send off at once.
    let commands = state.reduce(Input::CodexConsent(false));
    assert!(commands.iter().any(|c| matches!(c, Command::CodexConsentSet { accepted: false, .. })));
    assert_eq!(state.connection_block(), Some(ConnectionBlock::CodexConsent));
    assert!(!state.can_send());
}

#[test]
fn v5_and_r8_2_acceptances_do_not_carry_over() {
    type Edit = (&'static str, fn(&mut ConsentTuple));
    let older: [Edit; 5] = [
        ("v5", |t| t.consent_version = "codex-user-settings-passthrough-v5".into()),
        ("v5 sha", |t| t.consent_sha256 = "1".repeat(64)),
        ("r8.2 contract", |t| t.contract_sha256 = "2".repeat(64)),
        ("cli", |t| t.exact_cli_version = "0.177.0".into()),
        ("schema", |t| t.schema_sha256 = "unverified".into()),
    ];
    for (name, change) in older {
        let (mut state, get) = boot();
        let mut t = tuple();
        change(&mut t);
        reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: t, accepted: true }));
        assert_eq!(state.codex_consent(), &CodexConsent::Incompatible, "{name}");
        assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable), "{name}");
        assert!(state.reduce(Input::CodexConsent(true)).is_empty(), "{name}");
        state.reduce(Input::SetDraft("q".into()));
        assert!(!state.can_send(), "{name}");
    }
}

#[test]
fn a_failed_consent_read_keeps_send_off() {
    let (mut state, get) = boot();
    reply(&mut state, get, Err(ReplyError::Connection { code: -32603, data: None }));
    assert_eq!(state.codex_consent(), &CodexConsent::Failed);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable));
}

// ── questions ────────────────────────────────────────────────────────────────────────────

#[test]
fn a_question_is_answered_once_with_the_chosen_decision() {
    let mut state = running(0);
    assert!(ask_command(&mut state, RequestId::Int(7)).is_empty());
    let pending = state.codex_pending().expect("card");
    assert_eq!(pending.request.request_id, RequestId::Int(7));
    let choices = pending.request.ask.choices().unwrap();
    let labels: Vec<_> = choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Yes, proceed", "No, and tell Codex what to do differently"]);
    let commands = state.reduce(Input::ResolveCodex { request_id: RequestId::Int(7), choice: 0 });
    assert_eq!(responses(&commands), vec![(RequestId::Int(7), CodexResponse::Command(CommandDecision::Accept))]);
    assert!(state.codex_pending().is_none());
    // A second click or a replay of the id sends nothing and shows no card.
    assert!(state.reduce(Input::ResolveCodex { request_id: RequestId::Int(7), choice: 0 }).is_empty());
    assert!(ask_command(&mut state, RequestId::Int(7)).is_empty());
    assert!(state.codex_pending().is_none());
}

#[test]
fn ids_are_typed_and_a_replay_keeps_one_card_and_the_first_deadline() {
    let mut state = running(0);
    ask_command(&mut state, RequestId::Int(7));
    ask_command(&mut state, RequestId::Str("7".into()));
    assert_eq!(state.codex_queue_len(), 2);
    tick(&mut state, 30_000);
    // Replay of an open id at 30 s: still two, and Int(7) keeps its deadline from 0.
    ask_command(&mut state, RequestId::Int(7));
    assert_eq!(state.codex_queue_len(), 2);
    let commands = state.reduce(Input::ResolveCodex { request_id: RequestId::Str("7".into()), choice: 0 });
    assert_eq!(responses(&commands)[0].0, RequestId::Str("7".into()));
    assert_eq!(state.codex_pending().unwrap().request.request_id, RequestId::Int(7));
    assert_eq!(responses(&tick(&mut state, 60_000)), declined(RequestId::Int(7)));
}

#[test]
fn the_deadline_is_60_seconds_never_earlier() {
    let mut state = running(1_000);
    ask_command(&mut state, RequestId::Int(1));
    assert!(responses(&tick(&mut state, 60_999)).is_empty());
    assert!(state.codex_pending().is_some());
    assert_eq!(responses(&tick(&mut state, 61_000)), declined(RequestId::Int(1)));
    assert!(state.codex_pending().is_none());
    assert_eq!(refusals(&state), vec![CodexRefusal::Timeout]);
    // Late click: nothing.
    assert!(state.reduce(Input::ResolveCodex { request_id: RequestId::Int(1), choice: 0 }).is_empty());
}

#[test]
fn closing_the_card_declines() {
    let mut state = running(0);
    ask_command(&mut state, RequestId::Int(3));
    let commands = state.reduce(Input::DismissCodex { request_id: RequestId::Int(3) });
    assert_eq!(responses(&commands), declined(RequestId::Int(3)));
}

#[test]
fn codex_resolving_a_question_closes_its_card_without_an_answer() {
    let mut state = running(0);
    ask_command(&mut state, RequestId::Int(4));
    let commands =
        codex(&mut state, CodexEventKind::Resolved { thread_id: Some(ROOT.into()), request_id: RequestId::Int(4) });
    assert!(responses(&commands).is_empty());
    assert!(state.codex_pending().is_none());
    assert!(state.reduce(Input::ResolveCodex { request_id: RequestId::Int(4), choice: 0 }).is_empty());
    assert!(responses(&tick(&mut state, 60_000)).is_empty());
}

#[test]
fn a_human_command_offering_a_session_choice_is_incompatible() {
    let mut state = running(0);
    let CodexAsk::Command(mut ask) = command_ask(CommandKind::HumanCommand) else { unreachable!() };
    ask.offered = Some(vec![CommandDecision::Accept, CommandDecision::AcceptForSession, CommandDecision::Cancel]);
    let commands = codex(&mut state, request(RequestId::Int(5), ROOT, CodexAsk::Command(ask)));
    assert_eq!(responses(&commands), vec![(RequestId::Int(5), CodexResponse::Unsupported)]);
    assert!(state.codex_pending().is_none());
    assert_eq!(refusals(&state), vec![CodexRefusal::Contradiction]);
    assert!(matches!(state.capabilities(), Capabilities::Incompatible));
    // A one-time human command is shown with one-time choices only.
    let mut state = running(0);
    codex(&mut state, request(RequestId::Int(6), ROOT, command_ask(CommandKind::HumanCommand)));
    let choices = state.codex_pending().unwrap().request.ask.choices().unwrap();
    let decisions: Vec<_> = choices.into_iter().map(|c| c.response).collect();
    assert_eq!(
        decisions,
        [CodexResponse::Command(CommandDecision::Accept), CodexResponse::Command(CommandDecision::Cancel)]
    );
}

#[test]
fn a_url_is_accepted_only_after_it_was_opened() {
    let mut state = running(0);
    let ask = CodexAsk::Mcp(McpAsk {
        server: "docs".into(),
        message: "Sign in to the docs server".into(),
        mode: McpMode::Url {
            url: "https://login.example.test/very/long/path?x=1".into(),
            host: "login.example.test".into(),
        },
    });
    codex(&mut state, request(RequestId::Int(8), ROOT, ask));
    let id = RequestId::Int(8);
    // "Open link" itself sends nothing; "I finished" before opening sends nothing.
    assert!(state.reduce(Input::ResolveCodex { request_id: id.clone(), choice: 0 }).is_empty());
    assert!(state.reduce(Input::ResolveCodex { request_id: id.clone(), choice: 1 }).is_empty());
    state.reduce(Input::CodexUrlOpened { request_id: id.clone() });
    let commands = state.reduce(Input::ResolveCodex { request_id: id.clone(), choice: 1 });
    assert_eq!(responses(&commands), vec![(id, CodexResponse::Mcp { action: McpAction::Accept, meta: McpMeta::None })]);
}

#[test]
fn more_than_32_open_questions_are_refused() {
    let mut state = running(0);
    for n in 0..32 {
        assert!(ask_command(&mut state, RequestId::Int(n)).is_empty());
    }
    assert_eq!(responses(&ask_command(&mut state, RequestId::Int(32))), declined(RequestId::Int(32)));
    assert_eq!(state.codex_queue_len(), 32);
    assert_eq!(refusals(&state), vec![CodexRefusal::Limit]);
}

#[test]
fn a_question_without_a_codex_turn_is_declined() {
    let (mut state, get) = boot();
    reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: true }));
    let file = CodexAsk::File(FileAsk { reason: None, grant_root: None });
    let commands = codex(&mut state, request(RequestId::Int(9), ROOT, file));
    assert_eq!(responses(&commands), vec![(RequestId::Int(9), CodexResponse::File(FileDecision::Decline))]);
    assert_eq!(refusals(&state), vec![CodexRefusal::NoTurn]);
}

// ── subtasks ─────────────────────────────────────────────────────────────────────────────

#[test]
fn an_unknown_subtask_is_declined_at_once_and_never_shown() {
    let mut state = running(0);
    let commands = codex(&mut state, request(RequestId::Int(10), "thr_stranger", command_ask(CommandKind::Command)));
    assert_eq!(responses(&commands), declined(RequestId::Int(10)));
    assert!(state.codex_pending().is_none());
    assert_eq!(refusals(&state), vec![CodexRefusal::UnknownSubtask { thread_id: Some("thr_stranger".into()) }]);
}

#[test]
fn a_known_subtask_asks_under_its_own_thread() {
    let mut state = running(0);
    codex(&mut state, CodexEventKind::ThreadStarted { thread_id: "thr_child".into(), parent: Some(ROOT.into()) });
    // A grandchild named by a collab item of the child.
    let collab = CodexItem {
        id: "item_c".into(),
        kind: CodexItemKind::Shown,
        title: "Subagent".into(),
        body: String::new(),
        error: false,
        children: vec!["thr_grand".into()],
    };
    codex(&mut state, CodexEventKind::Item { thread_id: "thr_child".into(), item: collab });
    // A thread whose parent is unknown stays unknown.
    codex(&mut state, CodexEventKind::ThreadStarted { thread_id: "thr_orphan".into(), parent: Some("thr_x".into()) });
    for (n, thread) in ["thr_child", "thr_grand"].into_iter().enumerate() {
        codex(&mut state, request(RequestId::Int(n as i64), thread, command_ask(CommandKind::Command)));
    }
    assert_eq!(state.codex_queue_len(), 2);
    assert_eq!(state.codex_pending().unwrap().request.thread_id.as_deref(), Some("thr_child"));
    let commands = codex(&mut state, request(RequestId::Int(9), "thr_orphan", command_ask(CommandKind::Command)));
    assert_eq!(responses(&commands), declined(RequestId::Int(9)));
    // The subtask's item shows as a note of that subtask, not in the main answer.
    assert!(
        state
            .messages()
            .iter()
            .any(|m| matches!(m, Message::Notice(Notice::Codex(n)) if n.subtask.as_deref() == Some("thr_child")))
    );
}

#[test]
fn only_the_main_thread_writes_the_answer_and_unknown_events_show_as_errors() {
    let mut state = running(0);
    let delta = |thread: &str, text: &str| CodexEventKind::AgentDelta {
        thread_id: thread.into(),
        item_id: "m1".into(),
        delta: text.into(),
    };
    codex(&mut state, delta(ROOT, "Hello "));
    codex(&mut state, delta("thr_stranger", "mixed"));
    codex(&mut state, delta(ROOT, "world"));
    // The completed item of a streamed message is not added again.
    let done = CodexItem {
        id: "m1".into(),
        kind: CodexItemKind::AgentMessage("Hello world".into()),
        title: String::new(),
        body: String::new(),
        error: false,
        children: vec![],
    };
    codex(&mut state, CodexEventKind::Item { thread_id: ROOT.into(), item: done });
    codex(&mut state, CodexEventKind::Unreadable { method: "item/fancy".into(), thread_id: Some(ROOT.into()) });
    let texts: Vec<_> = state
        .messages()
        .iter()
        .filter_map(|m| match m {
            Message::Agent { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["Hello world"]);
    assert!(
        state
            .messages()
            .iter()
            .any(|m| matches!(m, Message::Notice(Notice::Codex(n)) if n.error && n.body == "item/fancy"))
    );
}

// ── stall watchdog ───────────────────────────────────────────────────────────────────────

#[test]
fn the_stall_notice_shows_at_5_minutes_and_the_turn_stops_at_20() {
    let mut state = running(0);
    tick(&mut state, 299_999);
    assert!(!state.codex_stalled());
    tick(&mut state, 300_000);
    assert!(state.codex_stalled());
    assert!(!cancels(&tick(&mut state, 1_199_999)));
    assert!(state.codex_stalled());
    let commands = tick(&mut state, 1_200_000);
    assert!(cancels(&commands));
    assert!(!state.codex_stalled());
    assert!(state.messages().iter().any(|m| matches!(m, Message::Notice(Notice::CodexSubtaskWaiting))));
    // Ticks after the stop do not stop it again.
    assert!(!cancels(&tick(&mut state, 2_400_000)));
}

#[test]
fn known_threads_reset_the_watchdog_and_ticks_and_strangers_do_not() {
    let mut state = running(0);
    codex(&mut state, CodexEventKind::ThreadStarted { thread_id: "thr_child".into(), parent: Some(ROOT.into()) });
    tick(&mut state, 250_000);
    codex(&mut state, CodexEventKind::Activity { thread_id: Some("thr_child".into()) });
    // An unknown thread and a thread-less event are not activity.
    tick(&mut state, 400_000);
    codex(&mut state, CodexEventKind::Activity { thread_id: Some("thr_stranger".into()) });
    codex(&mut state, CodexEventKind::Activity { thread_id: None });
    tick(&mut state, 549_999);
    assert!(!state.codex_stalled());
    tick(&mut state, 550_000);
    assert!(state.codex_stalled());
    // Any root event clears the notice and restarts the interval.
    codex(&mut state, CodexEventKind::Activity { thread_id: Some(ROOT.into()) });
    assert!(!state.codex_stalled());
    assert!(!cancels(&tick(&mut state, 1_749_999)));
    assert!(cancels(&tick(&mut state, 1_750_000)));
}

#[test]
fn open_questions_hold_the_watchdog_at_zero() {
    let mut state = running(0);
    tick(&mut state, 200_000);
    ask_command(&mut state, RequestId::Int(1));
    tick(&mut state, 259_999);
    assert!(!state.codex_stalled());
    state.reduce(Input::ResolveCodex { request_id: RequestId::Int(1), choice: 0 });
    // The interval starts again when the last question closes (259.999 s).
    tick(&mut state, 559_998);
    assert!(!state.codex_stalled());
    tick(&mut state, 559_999);
    assert!(state.codex_stalled());
    // An expired question restarts it from its expiry too.
    let mut state = running(0);
    tick(&mut state, 1_000_000);
    ask_command(&mut state, RequestId::Int(2));
    assert_eq!(responses(&tick(&mut state, 1_060_000)), declined(RequestId::Int(2)));
    assert!(!cancels(&tick(&mut state, 2_259_999)));
    assert!(cancels(&tick(&mut state, 2_260_000)));
}

#[test]
fn the_clock_never_runs_back() {
    let mut state = running(500_000);
    tick(&mut state, 0);
    assert_eq!(state.clock_ms(), 500_000);
    tick(&mut state, 799_999);
    assert!(!state.codex_stalled());
    tick(&mut state, 800_000);
    assert!(state.codex_stalled());
}

// ── auth ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn codex_auth_expired_drops_the_check_and_turns_send_off_without_a_sign_in() {
    let mut state = running(0);
    // A Check said signed in.
    let mut state2 = {
        let (mut s, get) = boot();
        reply(&mut s, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: true }));
        let commands = s.reduce(Input::CheckCodex);
        let check = op(&commands, |c| match c {
            Command::CodexStatus { op, .. } => Some(*op),
            _ => None,
        });
        reply(&mut s, check, Ok(ReplyBody::CodexStatus { signed_in: true }));
        assert_eq!(s.codex_auth(), CodexAuth::SignedIn);
        s
    };
    for s in [&mut state, &mut state2] {
        let expired = ConnectionStatus {
            seq: 1,
            kind: Some(CODEX.into()),
            state: ConnectionState::Error,
            code: Some("codex_auth_expired".into()),
            model: None,
            key_hint: None,
        };
        let commands = event(s, EngineEvent::Connection(expired));
        assert!(!commands.iter().any(|c| matches!(c, Command::Login { .. })), "{commands:?}");
        assert_eq!(s.codex_auth(), CodexAuth::Unchecked);
        assert_eq!(s.connection_block(), Some(ConnectionBlock::Unavailable));
        s.reduce(Input::SetDraft("again".into()));
        assert!(!s.can_send());
    }
}
