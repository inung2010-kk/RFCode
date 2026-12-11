//! G4-C2 in the reducer against FORGE wire contract v1.1: the v6 consent, Codex questions keyed
//! by `{generation, id}`, the engine's menu by index, closes, the engine's stall notices and the
//! auth error. The app has no clock and never declines: the engine owns the 60 seconds. Only
//! public inputs; no CLI, home directory, Keychain or account.

use rf_code_state::{
    AppState, Capabilities, CloseReason, CodexAsk, CodexAuth, CodexChoice, CodexConsent, CodexEvent, CodexEventKind,
    CodexField, CodexFields, CodexItem, CodexItemKind, CodexKey, CodexQuestion, CodexRequest, CodexValue, Command,
    CommandAsk, CommandKind, ConnectionBlock, ConnectionState, ConnectionStatus, ConsentTuple, ConvId, Delivery,
    EngineEvent, EnginePhase, ExecutionPolicy, Folder, FolderIdentity, Input, KindCapability, McpAsk, McpMode, Message,
    Notice, OpId, ReplyBody, ReplyError, RequestId, StallCode, StopReason, WorkspaceInfo,
};

const CODEX: &str = "codex_app_server";
const SESSION: &str = "s_fixture";
const ROOT: &str = "thr_root";
const SUB: &str = "thr_sub";
/// A synthetic expected schema digest, injected with [`AppState::with_codex_schema`] (the build
/// has none yet, contract v1.1 §6).
const SCHEMA: &str = "5ca1ab1e5ca1ab1e5ca1ab1e5ca1ab1e5ca1ab1e5ca1ab1e5ca1ab1e5ca1ab1e";
/// The C2 generation of the fixture turn (the engine's, not the app's engine generation).
const GEN: u64 = 3;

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

/// A bound engine with Codex active (`canChat`, `codex_passthrough`) that expects [`SCHEMA`];
/// returns the consent get.
fn boot() -> (AppState, OpId) {
    boot_in(AppState::with_codex_schema(SCHEMA))
}

fn boot_in(mut state: AppState) -> (AppState, OpId) {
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
/// Booted, consented, with a running Codex turn whose generation is not bound yet.
fn started() -> AppState {
    let (mut state, get) = boot();
    reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: true }));
    submit(&mut state, 1);
    state
}

fn submit(state: &mut AppState, now_ms: u64) {
    state.reduce(Input::SetDraft("synthetic question".into()));
    assert!(state.can_send());
    let commands = state.reduce(Input::Submit { now_ms });
    assert!(commands.iter().any(|c| matches!(c, Command::Prompt { .. })), "{commands:?}");
}

/// [`started`], with [`GEN`] bound to its conversation by the adapter's registry.
fn running() -> AppState {
    let mut state = started();
    bind(&mut state, GEN, SESSION);
    state
}

fn bind(state: &mut AppState, generation: u64, session: &str) -> Vec<Command> {
    codex_in(state, generation, CodexEventKind::Bound { session_id: session.into() })
}

/// A second conversation with its session `session` and a running Codex turn; it is active.
fn second(state: &mut AppState, session: &str) -> ConvId {
    let commands = state.reduce(Input::NewConversation { now_ms: 10 });
    let new = op(&commands, |c| match c {
        Command::NewSession { op, .. } => Some(*op),
        _ => None,
    });
    reply(state, new, Ok(ReplyBody::SessionCreated { session_id: session.into() }));
    submit(state, 11);
    state.active_id()
}

fn agent_texts(state: &AppState, id: ConvId) -> Vec<String> {
    state
        .conversation(id)
        .unwrap()
        .messages()
        .iter()
        .filter_map(|m| match m {
            Message::Agent { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn delta(text: &str) -> CodexEventKind {
    CodexEventKind::AgentDelta { thread_id: ROOT.into(), item_id: format!("i_{text}"), delta: text.into() }
}

fn codex_in(state: &mut AppState, generation: u64, kind: CodexEventKind) -> Vec<Command> {
    event(state, EngineEvent::Codex(CodexEvent { generation, kind }))
}

fn codex(state: &mut AppState, kind: CodexEventKind) -> Vec<Command> {
    codex_in(state, GEN, kind)
}

fn key(id: RequestId) -> CodexKey {
    CodexKey { generation: GEN, id }
}

fn int(id: i64) -> CodexKey {
    key(RequestId::Int(id))
}

fn choice(label: &str, action: &str) -> CodexChoice {
    CodexChoice { label: label.into(), response: format!("{{\"action\":\"{action}\"}}"), action: Some(action.into()) }
}

fn command_ask() -> CodexAsk {
    CodexAsk::Command(CommandAsk {
        kind: CommandKind::Command,
        command: Some("cargo test".into()),
        cwd: Some("/synthetic/g4c2/folder".into()),
        reason: None,
        network: None,
        additional_permissions: None,
    })
}

fn request_of(key: CodexKey, ask: CodexAsk, choices: Vec<CodexChoice>, form: bool) -> CodexRequest {
    CodexRequest {
        native_params: Default::default(),
        key,
        session_id: SESSION.into(),
        root_thread_id: Some(ROOT.into()),
        method: "item/commandExecution/requestApproval".into(),
        thread_id: Some(ROOT.into()),
        turn_id: Some("turn_1".into()),
        item_id: Some("item_1".into()),
        known_thread: true,
        choices,
        form,
        bound_item: None,
        deadline_ms: 60_000,
        ask,
    }
}

fn request(key: CodexKey) -> CodexEventKind {
    let choices = vec![choice("Allow once", "accept"), choice("Decline", "decline")];
    CodexEventKind::Request(Box::new(request_of(key, command_ask(), choices, false)))
}

fn ask(state: &mut AppState, key: CodexKey) -> Vec<Command> {
    codex(state, request(key))
}

fn closed(key: CodexKey, reason: CloseReason, delivery: Delivery) -> CodexEventKind {
    CodexEventKind::Closed { key, reason, message: Some("engine text".into()), delivery }
}

fn responds(commands: &[Command]) -> Vec<(OpId, CodexKey, usize, Option<CodexFields>)> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::CodexRespond { op, key, index, fields, .. } => Some((*op, key.clone(), *index, fields.clone())),
            _ => None,
        })
        .collect()
}

fn resolve(state: &mut AppState, key: &CodexKey, index: usize, fields: Option<CodexFields>) -> Vec<Command> {
    state.reduce(Input::ResolveCodex { key: key.clone(), index, fields })
}

fn notices(state: &AppState) -> Vec<Notice> {
    state
        .messages()
        .iter()
        .filter_map(|m| match m {
            Message::Notice(n) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

fn incompatible(state: &AppState) -> bool {
    *state.capabilities() == Capabilities::Incompatible
}

fn stops(commands: &[Command]) -> bool {
    commands.iter().any(|c| matches!(c, Command::CancelTurn { .. } | Command::CodexDismiss { .. }))
}

fn pending_keys(state: &AppState) -> usize {
    state.codex_queue_len()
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
    let older: [Edit; 6] = [
        ("v5", |t| t.consent_version = "codex-user-settings-passthrough-v5".into()),
        ("v5 sha", |t| t.consent_sha256 = "1".repeat(64)),
        ("r8.2 contract", |t| t.contract_sha256 = "2".repeat(64)),
        ("cli", |t| t.exact_cli_version = "0.177.0".into()),
        ("schema", |t| t.schema_sha256 = "unverified".into()),
        // v1.1 §6: a well-formed digest that is not the expected one is not a match.
        ("other 64-hex schema", |t| t.schema_sha256 = "1".repeat(64)),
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
#[test]
fn an_engine_without_a_pinned_schema_hides_the_consent() {
    let (mut state, get) = boot();
    let error = ReplyError::Connection { code: -32603, data: Some("codex_version_unsupported".into()) };
    reply(&mut state, get, Err(error));
    assert_eq!(state.codex_consent(), &CodexConsent::Unsupported);
    assert_eq!(state.connection_block(), Some(ConnectionBlock::Unavailable));
    assert!(state.reduce(Input::CodexConsent(true)).is_empty());
}

// ── questions ────────────────────────────────────────────────────────────────────────────

#[test]
fn a_question_is_answered_once_by_its_menu_index() {
    let mut state = running();
    assert!(ask(&mut state, int(7)).is_empty());
    let pending = state.codex_pending().expect("card");
    assert_eq!(pending.request.key, int(7));
    assert!(!pending.answering);
    // An index past the engine's menu sends nothing.
    assert!(resolve(&mut state, &int(7), 2, None).is_empty());
    // Fields on a plain approval send nothing.
    let stray = CodexFields::Content(vec![("x".into(), CodexValue::Bool(true))]);
    assert!(resolve(&mut state, &int(7), 0, Some(stray)).is_empty());
    let commands = resolve(&mut state, &int(7), 1, None);
    let sent = responds(&commands);
    assert_eq!(sent.len(), 1, "{commands:?}");
    assert_eq!((&sent[0].1, sent[0].2, &sent[0].3), (&int(7), 1, &None));
    assert!(state.codex_pending().unwrap().answering);
    // A second click, another index or Escape while the first is out sends nothing.
    assert!(resolve(&mut state, &int(7), 1, None).is_empty());
    assert!(resolve(&mut state, &int(7), 0, None).is_empty());
    assert!(state.reduce(Input::DismissCodex { key: int(7) }).is_empty());
    // Queued: the card stays until the engine closes it.
    reply(&mut state, sent[0].0, Ok(ReplyBody::CodexDelivery { key: int(7) }));
    assert!(!incompatible(&state));
    assert_eq!(pending_keys(&state), 1);
    codex(&mut state, closed(int(7), CloseReason::User, Delivery::Written));
    assert!(state.codex_pending().is_none());
    // A user close shows no notice.
    assert!(!notices(&state).iter().any(|n| matches!(n, Notice::CodexClosed { .. })));
    // The closed card cannot be answered.
    assert!(resolve(&mut state, &int(7), 0, None).is_empty());
}

#[test]
fn integer_and_string_ids_are_different_questions() {
    let mut state = running();
    ask(&mut state, int(7));
    ask(&mut state, key(RequestId::Str("7".into())));
    assert!(!incompatible(&state));
    assert_eq!(pending_keys(&state), 2);
    // Extremes stay exact.
    ask(&mut state, int(i64::MAX));
    ask(&mut state, int(i64::MIN));
    assert_eq!(pending_keys(&state), 4);
    // Closing "7" leaves 7.
    codex(&mut state, closed(key(RequestId::Str("7".into())), CloseReason::User, Delivery::Written));
    assert_eq!(pending_keys(&state), 3);
    assert_eq!(state.codex_pending().unwrap().request.key, int(7));
    // A u64 generation above i64 is its own key space.
    let big = CodexKey { generation: u64::MAX, id: RequestId::Int(7) };
    assert_ne!(big, int(7));
}

#[test]
fn a_repeated_key_is_a_protocol_violation() {
    let mut state = running();
    ask(&mut state, int(7));
    assert!(!incompatible(&state));
    ask(&mut state, int(7));
    assert!(incompatible(&state));
}

#[test]
fn a_key_of_another_generation_is_a_protocol_violation() {
    let mut state = running();
    codex_in(&mut state, GEN + 1, request(int(7)));
    assert!(incompatible(&state));
}

#[test]
fn a_request_for_another_session_in_the_same_generation_is_a_protocol_violation() {
    let mut state = running();
    ask(&mut state, int(1));
    let mut other = request_of(int(2), command_ask(), vec![choice("Allow", "accept")], false);
    other.session_id = "s_other".into();
    codex(&mut state, CodexEventKind::Request(Box::new(other)));
    assert!(incompatible(&state));
}

#[test]
fn dismiss_asks_the_engine_to_decline() {
    let mut state = running();
    ask(&mut state, int(5));
    let commands = state.reduce(Input::DismissCodex { key: int(5) });
    let op = op(&commands, |c| match c {
        Command::CodexDismiss { op, key, .. } if *key == int(5) => Some(*op),
        _ => None,
    });
    assert!(state.codex_pending().unwrap().answering);
    assert!(state.reduce(Input::DismissCodex { key: int(5) }).is_empty());
    reply(&mut state, op, Ok(ReplyBody::CodexDelivery { key: int(5) }));
    codex(&mut state, closed(int(5), CloseReason::Dismissed, Delivery::Written));
    assert!(state.codex_pending().is_none());
}

#[test]
fn the_first_close_stays_and_a_transport_close_only_moves_delivery() {
    let mut state = running();
    ask(&mut state, int(1));
    codex(&mut state, closed(int(1), CloseReason::Timeout, Delivery::Queued));
    assert!(state.codex_pending().is_none());
    let first: Vec<_> = notices(&state);
    assert!(first.iter().any(|n| matches!(n, Notice::CodexClosed { reason: CloseReason::Timeout, .. })), "{first:?}");
    // A later non-transport close changes nothing.
    codex(&mut state, closed(int(1), CloseReason::Stopped, Delivery::Undelivered));
    assert_eq!(notices(&state), first);
    // A transport close moves the delivery and tells the user once.
    codex(&mut state, closed(int(1), CloseReason::Transport, Delivery::Undelivered));
    let after = notices(&state);
    assert_eq!(after.len(), first.len() + 1);
    assert!(matches!(after.last(), Some(Notice::CodexUndelivered { .. })));
    // The reason was not replaced: no Transport close notice.
    assert!(!after.iter().any(|n| matches!(n, Notice::CodexClosed { reason: CloseReason::Transport, .. })));
    codex(&mut state, closed(int(1), CloseReason::Transport, Delivery::Undelivered));
    assert_eq!(notices(&state).len(), after.len());
}

#[test]
fn a_close_of_an_unknown_key_is_ignored() {
    let mut state = running();
    ask(&mut state, int(1));
    codex(&mut state, closed(int(2), CloseReason::Timeout, Delivery::Queued));
    assert_eq!(pending_keys(&state), 1);
    assert!(notices(&state).is_empty());
}

#[test]
fn a_url_accept_waits_for_the_link_to_open() {
    let mut state = running();
    let ask = CodexAsk::Mcp(McpAsk {
        server: "docs".into(),
        message: "Sign in to docs".into(),
        mode: McpMode::Url { url: "https://example.invalid/a".into(), host: "example.invalid".into() },
    });
    let choices = vec![choice("Continue", "accept"), choice("Decline", "decline")];
    codex(&mut state, CodexEventKind::Request(Box::new(request_of(int(1), ask, choices, false))));
    assert!(!state.codex_pending().unwrap().allows(0, None));
    assert!(state.codex_pending().unwrap().allows(1, None));
    assert!(resolve(&mut state, &int(1), 0, None).is_empty());
    state.reduce(Input::CodexUrlOpened { key: int(1) });
    assert!(state.codex_pending().unwrap().opened);
    assert_eq!(responds(&resolve(&mut state, &int(1), 0, None)).len(), 1);
}

#[test]
fn opening_a_link_of_a_non_url_card_does_nothing() {
    let mut state = running();
    ask(&mut state, int(1));
    state.reduce(Input::CodexUrlOpened { key: int(1) });
    assert!(!state.codex_pending().unwrap().opened);
}

#[test]
fn a_form_accept_needs_its_content() {
    let mut state = running();
    let field = CodexField {
        name: "name".into(),
        title: None,
        kind: "string".into(),
        required: true,
        constraints: Default::default(),
    };
    let ask = CodexAsk::Mcp(McpAsk {
        server: "docs".into(),
        message: "Fill in".into(),
        mode: McpMode::Form { fields: vec![field] },
    });
    let choices = vec![choice("Submit", "accept"), choice("Decline", "decline")];
    codex(&mut state, CodexEventKind::Request(Box::new(request_of(int(1), ask, choices, true))));
    assert!(resolve(&mut state, &int(1), 0, None).is_empty());
    let answers = CodexFields::Answers(vec![("name".into(), vec!["x".into()])]);
    assert!(resolve(&mut state, &int(1), 0, Some(answers)).is_empty());
    let content = CodexFields::Content(vec![("name".into(), CodexValue::Text("synthetic".into()))]);
    let sent = responds(&resolve(&mut state, &int(1), 0, Some(content.clone())));
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].3, Some(content));
}

#[test]
fn a_form_decline_carries_no_content() {
    let mut state = running();
    let ask =
        CodexAsk::Mcp(McpAsk { server: "docs".into(), message: "Fill".into(), mode: McpMode::Form { fields: vec![] } });
    let choices = vec![choice("Submit", "accept"), choice("Decline", "decline")];
    codex(&mut state, CodexEventKind::Request(Box::new(request_of(int(1), ask, choices, true))));
    let content = CodexFields::Content(vec![]);
    assert!(resolve(&mut state, &int(1), 1, Some(content)).is_empty());
    assert_eq!(responds(&resolve(&mut state, &int(1), 1, None)).len(), 1);
}

#[test]
fn user_input_submits_index_zero_with_answers_only() {
    let mut state = running();
    let question = CodexQuestion {
        id: "q1".into(),
        header: "Pick".into(),
        question: "Which one?".into(),
        options: vec!["A".into(), "B".into()],
        option_descriptions: vec![],
        other: false,
        secret: false,
    };
    let mut request = request_of(int(1), CodexAsk::UserInput(vec![question]), vec![], true);
    request.method = "item/tool/requestUserInput".into();
    codex(&mut state, CodexEventKind::Request(Box::new(request)));
    let answers = CodexFields::Answers(vec![("q1".into(), vec!["A".into()])]);
    assert!(resolve(&mut state, &int(1), 0, None).is_empty());
    assert!(resolve(&mut state, &int(1), 1, Some(answers.clone())).is_empty());
    let content = CodexFields::Content(vec![("q1".into(), CodexValue::Text("A".into()))]);
    assert!(resolve(&mut state, &int(1), 0, Some(content)).is_empty());
    let sent = responds(&resolve(&mut state, &int(1), 0, Some(answers.clone())));
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].2, &sent[0].3), (0, &Some(answers)));
}

#[test]
fn an_unknown_subtask_question_is_a_notice_not_a_card() {
    let mut state = running();
    let mut request = request_of(int(1), command_ask(), vec![choice("Allow", "accept")], false);
    request.known_thread = false;
    request.thread_id = Some(SUB.into());
    let commands = codex(&mut state, CodexEventKind::Request(Box::new(request)));
    assert!(commands.is_empty(), "{commands:?}");
    assert!(state.codex_pending().is_none());
    assert!(
        notices(&state).iter().any(|n| matches!(n, Notice::CodexUnknownSubtask { thread_id: Some(t), .. } if t == SUB))
    );
}

// ── engine notices ───────────────────────────────────────────────────────────────────────

fn notice(code: StallCode) -> CodexEventKind {
    CodexEventKind::Notice { code, message: "engine text".into() }
}

#[test]
fn only_stall_cleared_clears_the_stall() {
    let mut state = running();
    ask(&mut state, int(1));
    assert!(!state.codex_stalled());
    assert!(codex(&mut state, notice(StallCode::Stall)).is_empty());
    assert!(state.codex_stalled());
    // Activity and items are not the app's watchdog.
    codex(&mut state, CodexEventKind::Activity { thread_id: Some(ROOT.into()) });
    codex(&mut state, CodexEventKind::AgentDelta { thread_id: ROOT.into(), item_id: "i".into(), delta: "x".into() });
    assert!(state.codex_stalled());
    codex(&mut state, notice(StallCode::StallCleared));
    assert!(!state.codex_stalled());
}

#[test]
fn stall_abort_sends_nothing_and_tells_the_user() {
    let mut state = running();
    ask(&mut state, int(1));
    codex(&mut state, notice(StallCode::Stall));
    let commands = codex(&mut state, notice(StallCode::StallAbort));
    assert!(!stops(&commands), "{commands:?}");
    assert!(commands.is_empty(), "{commands:?}");
    assert!(!state.codex_stalled());
    assert!(notices(&state).contains(&Notice::CodexSubtaskWaiting));
    // The card stays until the engine closes it.
    assert_eq!(pending_keys(&state), 1);
}

#[test]
fn no_input_makes_the_app_decline_on_its_own() {
    // No clock: whatever happens without the user, the app sends no answer.
    let mut state = running();
    let mut all = ask(&mut state, int(1));
    all.extend(codex(&mut state, notice(StallCode::Stall)));
    all.extend(codex(&mut state, CodexEventKind::Activity { thread_id: None }));
    all.extend(codex(&mut state, notice(StallCode::StallAbort)));
    all.extend(codex(&mut state, CodexEventKind::Error { code: "codex_turn_failed".into() }));
    assert!(responds(&all).is_empty(), "{all:?}");
    assert!(!stops(&all), "{all:?}");
}

#[test]
fn discarded_drops_the_generation() {
    let mut state = running();
    ask(&mut state, int(1));
    codex(&mut state, notice(StallCode::Stall));
    codex(&mut state, CodexEventKind::Discarded);
    assert!(state.codex_pending().is_none());
    assert!(!state.codex_stalled());
    // Later events of it count for nothing.
    codex(&mut state, closed(int(1), CloseReason::Timeout, Delivery::Queued));
    codex(&mut state, request(int(2)));
    assert!(state.codex_pending().is_none());
    assert!(notices(&state).is_empty());
    assert!(resolve(&mut state, &int(1), 0, None).is_empty());
}

#[test]
fn a_protocol_error_event_is_incompatible_and_others_are_notices() {
    let mut state = running();
    ask(&mut state, int(1));
    codex(&mut state, CodexEventKind::Error { code: "codex_turn_failed".into() });
    assert!(!incompatible(&state));
    assert!(notices(&state).iter().any(|n| matches!(n, Notice::CodexError { code } if code == "codex_turn_failed")));
    codex(&mut state, CodexEventKind::Error { code: "codex_protocol_incompatible".into() });
    assert!(incompatible(&state));
}

// ── replies ──────────────────────────────────────────────────────────────────────────────

#[test]
fn a_delivery_for_another_key_is_incompatible() {
    let mut state = running();
    ask(&mut state, int(7));
    let sent = responds(&resolve(&mut state, &int(7), 0, None));
    reply(&mut state, sent[0].0, Ok(ReplyBody::CodexDelivery { key: key(RequestId::Str("7".into())) }));
    assert!(incompatible(&state));
}

#[test]
fn a_refused_answer_lets_the_user_choose_again() {
    let mut state = running();
    ask(&mut state, int(7));
    let sent = responds(&resolve(&mut state, &int(7), 0, None));
    let error = ReplyError::Connection { code: -32602, data: Some("codex_invalid_choice".into()) };
    reply(&mut state, sent[0].0, Err(error));
    assert!(!incompatible(&state));
    assert!(!state.codex_pending().unwrap().answering);
    assert!(
        notices(&state)
            .iter()
            .any(|n| matches!(n, Notice::CodexAnswerFailed { code: Some(c) } if c == "codex_invalid_choice"))
    );
    assert_eq!(responds(&resolve(&mut state, &int(7), 1, None)).len(), 1);
}

// ── text ─────────────────────────────────────────────────────────────────────────────────

fn item(id: &str, kind: CodexItemKind) -> CodexItem {
    CodexItem { id: id.into(), kind, title: "Ran a command".into(), body: "cargo test".into(), error: false }
}

#[test]
fn only_the_root_thread_writes_the_answer() {
    let mut state = running();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    assert_eq!(state.codex_root_thread(GEN), Some(ROOT));
    codex(&mut state, CodexEventKind::AgentDelta { thread_id: SUB.into(), item_id: "s".into(), delta: "sub".into() });
    codex(
        &mut state,
        CodexEventKind::AgentDelta { thread_id: ROOT.into(), item_id: "r".into(), delta: "Hello".into() },
    );
    let agent: Vec<_> = state
        .messages()
        .iter()
        .filter_map(|m| match m {
            Message::Agent { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(agent, vec!["Hello".to_string()]);
    // The streamed item's completed text is not added again; a subtask's is a note.
    let done = CodexItemKind::AgentMessage("Hello".into());
    codex(&mut state, CodexEventKind::Item { thread_id: ROOT.into(), item: item("r", done) });
    let sub = CodexItemKind::AgentMessage("sub text".into());
    codex(&mut state, CodexEventKind::Item { thread_id: SUB.into(), item: item("s", sub) });
    codex(&mut state, CodexEventKind::Item { thread_id: SUB.into(), item: item("c", CodexItemKind::Shown) });
    let agents = state.messages().iter().filter(|m| matches!(m, Message::Agent { .. })).count();
    assert_eq!(agents, 1);
    let notes: Vec<_> = notices(&state)
        .into_iter()
        .filter_map(|n| match n {
            Notice::Codex(note) => Some(note),
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.iter().all(|n| n.subtask.as_deref() == Some(SUB)));
}

// ── auth ─────────────────────────────────────────────────────────────────────────────────

fn checked() -> AppState {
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
}

fn assert_signed_out(s: &mut AppState, commands: &[Command]) {
    assert!(!commands.iter().any(|c| matches!(c, Command::Login { .. })), "{commands:?}");
    assert_eq!(s.codex_auth(), CodexAuth::Unchecked);
    assert_eq!(s.connection_block(), Some(ConnectionBlock::Unavailable));
    s.reduce(Input::SetDraft("again".into()));
    assert!(!s.can_send());
}

#[test]
fn codex_auth_expired_status_drops_the_check_and_turns_send_off_without_a_sign_in() {
    for mut s in [running(), checked()] {
        let expired = ConnectionStatus {
            seq: 1,
            kind: Some(CODEX.into()),
            state: ConnectionState::Error,
            code: Some("codex_auth_expired".into()),
            model: None,
            key_hint: None,
        };
        let commands = event(&mut s, EngineEvent::Connection(expired));
        assert_signed_out(&mut s, &commands);
    }
}

#[test]
fn codex_auth_expired_event_does_the_same() {
    let mut s = running();
    let commands = codex(&mut s, CodexEventKind::AuthExpired { message: "engine text".into() });
    assert_signed_out(&mut s, &commands);
}

// ── fixes after GUARD g4c2-wire-v1 review ────────────────────────────────────────────────

#[test]
fn m2_without_an_expected_schema_no_tuple_is_current() {
    // The build pins no schema digest yet: even the full fixture tuple is incompatible.
    let (mut state, get) = boot_in(AppState::new());
    reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: true }));
    assert_eq!(state.codex_consent(), &CodexConsent::Incompatible);
    assert!(!state.codex_consent().accepted());
    assert!(state.reduce(Input::CodexConsent(true)).is_empty());
    state.reduce(Input::SetDraft("q".into()));
    assert!(!state.can_send());
    let (mut state, get) = boot_in(AppState::new());
    reply(&mut state, get, Ok(ReplyBody::CodexConsent { tuple: tuple(), accepted: false }));
    assert_eq!(state.codex_consent(), &CodexConsent::Incompatible);
    assert!(state.reduce(Input::CodexConsent(true)).is_empty());
}

#[test]
fn m1_late_output_of_a_stopped_turn_never_reaches_another_conversation() {
    let mut state = started();
    let a = state.active_id();
    state.reduce(Input::StopTurn);
    let b = second(&mut state, "s_b");
    assert_ne!(a, b);
    let before = state.conversation(b).unwrap().messages().to_vec();
    // The stopped turn's generation was never bound: its late output goes nowhere.
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("late A"));
    let done = CodexItemKind::AgentMessage("late A".into());
    codex(&mut state, CodexEventKind::Item { thread_id: ROOT.into(), item: item("i_late A", done) });
    codex(&mut state, notice(StallCode::Stall));
    assert_eq!(state.conversation(b).unwrap().messages(), &before[..]);
    assert!(!state.codex_stalled());
    // Its request names A: it binds to A, B stays as it was, and nothing is incompatible.
    ask(&mut state, int(1));
    assert!(!incompatible(&state));
    assert_eq!(state.active_id(), b);
    assert!(state.codex_pending().is_none());
    assert_eq!(state.conversation(b).unwrap().messages(), &before[..]);
    assert!(agent_texts(&state, b).is_empty());
}

#[test]
fn m1_two_turns_each_get_only_their_own_output() {
    let mut state = started();
    let a = state.active_id();
    let b = second(&mut state, "s_b");
    // Unbound: nothing is shown, in either.
    codex_in(&mut state, GEN, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN + 1, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN, delta("for A"));
    codex_in(&mut state, GEN + 1, delta("for B"));
    assert!(agent_texts(&state, a).is_empty());
    assert!(agent_texts(&state, b).is_empty());
    // The registry binds them: the held output follows, each to its own.
    bind(&mut state, GEN + 1, "s_b");
    bind(&mut state, GEN, SESSION);
    codex_in(&mut state, GEN, delta(" again"));
    assert_eq!(agent_texts(&state, a), vec!["for A again".to_string()]);
    assert_eq!(agent_texts(&state, b), vec!["for B".to_string()]);
    assert!(!incompatible(&state));
    // A binding never moves.
    bind(&mut state, GEN, "s_b");
    assert!(incompatible(&state));
}

#[test]
fn m1_a_request_for_another_session_than_the_registry_is_a_protocol_violation() {
    let mut state = running();
    let mut other = request_of(int(1), command_ask(), vec![choice("Allow", "accept")], false);
    other.session_id = "s_other".into();
    codex(&mut state, CodexEventKind::Request(Box::new(other)));
    assert!(incompatible(&state));
}

#[test]
fn m1_unbound_output_past_the_limit_is_only_a_notice() {
    let mut state = started();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    for i in 0..100 {
        codex(&mut state, delta(&format!("{i},")));
    }
    let unrouted = |s: &AppState| notices(s).iter().filter(|n| **n == Notice::CodexUnrouted).count();
    assert_eq!(unrouted(&state), 1);
    // Bound: what was held comes, nothing after the first loss.
    bind(&mut state, GEN, SESSION);
    let a = state.active_id();
    let text = agent_texts(&state, a).concat();
    assert_eq!(text, (0..64).map(|i| format!("{i},")).collect::<String>());
    // A discarded unbound generation with held output: a notice, no text.
    codex_in(&mut state, GEN + 1, delta("lost"));
    codex_in(&mut state, GEN + 1, CodexEventKind::Discarded);
    assert_eq!(unrouted(&state), 2);
    bind(&mut state, GEN + 1, SESSION);
    assert_eq!(agent_texts(&state, a).concat(), text);
    // Too many bytes: only a notice.
    let big = "x".repeat(300 * 1024);
    codex_in(&mut state, GEN + 2, delta(&big));
    assert_eq!(unrouted(&state), 3);
}

#[test]
fn m3_an_unreadable_request_shows_close_only() {
    let mut state = running();
    let unreadable = CodexAsk::Unsupported("unreadable item/commandExecution/requestApproval".into());
    let choices = vec![choice("Allow once", "accept"), choice("Decline", "decline")];
    codex(&mut state, CodexEventKind::Request(Box::new(request_of(int(1), unreadable, choices, false))));
    assert!(!incompatible(&state));
    let pending = state.codex_pending().expect("card");
    assert!((0..3).all(|i| !pending.allows(i, None)));
    assert!(resolve(&mut state, &int(1), 0, None).is_empty());
    assert!(resolve(&mut state, &int(1), 1, None).is_empty());
    let commands = state.reduce(Input::DismissCodex { key: int(1) });
    assert!(commands.iter().any(|c| matches!(c, Command::CodexDismiss { .. })), "{commands:?}");
}

#[test]
fn l1_a_discard_keeps_the_other_generations_stop_notice() {
    let mut state = started();
    bind(&mut state, GEN, SESSION);
    second(&mut state, "s_b");
    bind(&mut state, GEN + 1, "s_b");
    codex_in(&mut state, GEN + 1, notice(StallCode::Stall));
    assert!(state.codex_stalled());
    codex_in(&mut state, GEN, CodexEventKind::Discarded);
    assert!(state.codex_stalled());
    codex_in(&mut state, GEN + 1, CodexEventKind::Discarded);
    assert!(!state.codex_stalled());
}

#[test]
fn l2_auth_expired_counts_only_for_the_running_bound_generation() {
    // Unbound, or bound to a conversation without its turn: nothing changes.
    let mut s = checked();
    codex(&mut s, CodexEventKind::AuthExpired { message: "engine text".into() });
    assert_eq!(s.codex_auth(), CodexAuth::SignedIn);
    bind(&mut s, GEN, SESSION);
    assert_eq!(s.codex_auth(), CodexAuth::SignedIn);
    codex(&mut s, CodexEventKind::AuthExpired { message: "engine text".into() });
    assert_eq!(s.codex_auth(), CodexAuth::SignedIn);
    // A stopped turn's generation no longer counts.
    let mut s = running();
    s.reduce(Input::StopTurn);
    let commands = codex(&mut s, CodexEventKind::AuthExpired { message: "engine text".into() });
    assert!(commands.is_empty());
    assert_ne!(s.connection().and_then(|c| c.code.as_deref()), Some("codex_auth_expired"));
    // A discarded one neither.
    let mut s = running();
    codex(&mut s, CodexEventKind::Discarded);
    codex(&mut s, CodexEventKind::AuthExpired { message: "engine text".into() });
    assert_ne!(s.connection().and_then(|c| c.code.as_deref()), Some("codex_auth_expired"));
}

#[test]
fn l3_delivery_only_moves_forward_and_transport_never_closes_first() {
    let mut state = running();
    ask(&mut state, int(1));
    // A first close with reason transport is only progress: the card stays.
    codex(&mut state, closed(int(1), CloseReason::Transport, Delivery::Undelivered));
    assert_eq!(pending_keys(&state), 1);
    assert!(notices(&state).is_empty());
    codex(&mut state, closed(int(1), CloseReason::User, Delivery::Queued));
    assert_eq!(pending_keys(&state), 0);
    codex(&mut state, closed(int(1), CloseReason::Transport, Delivery::Written));
    // Written never goes back to queued, nor on to undelivered.
    codex(&mut state, closed(int(1), CloseReason::Transport, Delivery::Queued));
    codex(&mut state, closed(int(1), CloseReason::Transport, Delivery::Undelivered));
    assert!(notices(&state).is_empty(), "{:?}", notices(&state));
}

#[test]
fn l6_a_stale_or_busy_answer_keeps_the_card_off_until_it_closes() {
    for code in ["codex_stale", "connection_busy"] {
        let mut state = running();
        ask(&mut state, int(7));
        let sent = responds(&resolve(&mut state, &int(7), 0, None));
        let number = if code == "codex_stale" { -32004 } else { -32001 };
        reply(&mut state, sent[0].0, Err(ReplyError::Connection { code: number, data: Some(code.into()) }));
        assert!(state.codex_pending().unwrap().answering, "{code}");
        assert!(
            notices(&state).iter().any(|n| matches!(n, Notice::CodexAnswerFailed { code: Some(c) } if c == code)),
            "{code}"
        );
        assert!(resolve(&mut state, &int(7), 1, None).is_empty(), "{code}");
        assert!(state.reduce(Input::DismissCodex { key: int(7) }).is_empty(), "{code}");
        codex(&mut state, closed(int(7), CloseReason::Timeout, Delivery::Queued));
        assert!(state.codex_pending().is_none(), "{code}");
    }
}

#[test]
fn m1_a_first_request_binds_by_its_session_and_the_held_output_follows() {
    let mut state = started();
    let a = state.active_id();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("early"));
    assert!(agent_texts(&state, a).is_empty());
    ask(&mut state, int(1));
    assert!(!incompatible(&state));
    assert_eq!(agent_texts(&state, a), vec!["early".to_string()]);
    assert_eq!(state.codex_pending().unwrap().request.key, int(1));
}

// ── fixes after GUARD 59091fd (N-1..N-4) ─────────────────────────────────────────────────

fn unrouted(state: &AppState) -> usize {
    notices(state).iter().filter(|n| **n == Notice::CodexUnrouted).count()
}

fn finish(state: &mut AppState, op: OpId, stop_reason: StopReason) {
    reply(state, op, Ok(ReplyBody::PromptFinished { stop_reason }));
}

#[test]
fn n3_the_seventeenth_unbound_generation_is_only_a_notice() {
    let mut state = started();
    let a = state.active_id();
    // 17 unbound generations, one event each: the 17th finds no room.
    for g in 0..17u64 {
        codex_in(&mut state, 100 + g, CodexEventKind::RootThread { thread_id: ROOT.into() });
        codex_in(&mut state, 100 + g, delta(&format!("g{g},")));
    }
    assert_eq!(unrouted(&state), 1);
    // A's turn claims the first generation bound to it, and its held output comes.
    bind(&mut state, 100, SESSION);
    assert_eq!(agent_texts(&state, a).concat(), "g0,");
    // The 17th was never held: binding it to a fresh turn replays nothing.
    let op = state.conversation(a).unwrap().turn().unwrap().op;
    finish(&mut state, op, StopReason::EndTurn);
    let before = agent_texts(&state, a).concat();
    submit(&mut state, 2);
    bind(&mut state, 116, SESSION);
    assert_eq!(agent_texts(&state, a).concat(), before);
}

#[test]
fn n3_sixteen_unbound_generations_are_all_held_and_replayed_in_order() {
    // 16 conversations, each running a Codex turn that waits for its binding.
    let mut state = started();
    let mut ids = vec![(state.active_id(), SESSION.to_string())];
    for n in 1..16 {
        let session = format!("s_{n}");
        ids.push((second(&mut state, &session), session));
    }
    for g in 0..16u64 {
        codex_in(&mut state, 200 + g, CodexEventKind::RootThread { thread_id: ROOT.into() });
        codex_in(&mut state, 200 + g, delta(&format!("g{g}a;")));
        codex_in(&mut state, 200 + g, delta(&format!("g{g}b;")));
    }
    assert_eq!(unrouted(&state), 0);
    for (g, (id, session)) in ids.iter().enumerate() {
        bind(&mut state, 200 + g as u64, session);
        assert_eq!(agent_texts(&state, *id), vec![format!("g{g}a;g{g}b;")], "generation {g}");
    }
    assert_eq!(unrouted(&state), 0);
}

#[test]
fn n2_a_binding_to_no_conversation_drops_the_held_output_with_one_notice() {
    let mut state = started();
    let a = state.active_id();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("one"));
    codex(&mut state, delta("two"));
    bind(&mut state, GEN, "s_nowhere");
    assert_eq!(unrouted(&state), 1);
    assert!(agent_texts(&state, a).is_empty());
    assert!(!incompatible(&state));
    // Nothing of it is held any more: a later binding elsewhere shows nothing either.
    assert!(bind(&mut state, GEN, "s_nowhere").is_empty());
    assert_eq!(unrouted(&state), 1);
}

#[test]
fn n1_a_turn_ending_with_unbound_output_frees_it_with_one_notice() {
    let mut state = started();
    let a = state.active_id();
    let op = state.conversation(a).unwrap().turn().unwrap().op;
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("never bound"));
    codex_in(&mut state, GEN + 1, delta("other"));
    assert_eq!(unrouted(&state), 0);
    finish(&mut state, op, StopReason::EndTurn);
    assert_eq!(unrouted(&state), 1);
    // Held is empty: 16 new generations fit again, and the dropped ones stay dropped.
    submit(&mut state, 2);
    for g in 0..16u64 {
        codex_in(&mut state, 300 + g, delta("x"));
    }
    assert_eq!(unrouted(&state), 1);
    codex(&mut state, delta("late"));
    assert_eq!(unrouted(&state), 1);
    bind(&mut state, GEN, SESSION);
    assert!(agent_texts(&state, a).is_empty());
}

#[test]
fn n1_a_stop_with_unbound_output_frees_it_with_one_notice() {
    let mut state = started();
    codex(&mut state, delta("never bound"));
    state.reduce(Input::StopTurn);
    assert_eq!(unrouted(&state), 1);
    state.reduce(Input::StopTurn);
    assert_eq!(unrouted(&state), 1);
}

#[test]
fn n1_output_waiting_for_another_running_turn_is_kept() {
    let mut state = started();
    let b = second(&mut state, "s_b");
    codex_in(&mut state, GEN + 1, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN + 1, delta("for B"));
    // A stops; B still waits for its binding, so nothing is dropped.
    let a = state.conversations().iter().map(|c| c.id()).find(|id| *id != b).unwrap();
    state.reduce(Input::SelectConversation(a));
    state.reduce(Input::StopTurn);
    assert_eq!(unrouted(&state), 0);
    bind(&mut state, GEN + 1, "s_b");
    assert_eq!(agent_texts(&state, b), vec!["for B".to_string()]);
}

#[test]
fn n4_a_stopped_generations_late_output_never_joins_the_next_turn() {
    let mut state = running();
    let a = state.active_id();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("first"));
    let op = state.conversation(a).unwrap().turn().unwrap().op;
    state.reduce(Input::StopTurn);
    finish(&mut state, op, StopReason::Cancelled);
    // A new turn in A. The stopped generation GEN is still alive and talks late.
    submit(&mut state, 2);
    let before = state.conversation(a).unwrap().messages().to_vec();
    codex(&mut state, delta("late"));
    let done = CodexItemKind::AgentMessage("late".into());
    codex(&mut state, CodexEventKind::Item { thread_id: ROOT.into(), item: item("i_late", done) });
    codex(&mut state, CodexEventKind::Item { thread_id: SUB.into(), item: item("c", CodexItemKind::Shown) });
    codex(&mut state, notice(StallCode::Stall));
    codex(&mut state, CodexEventKind::Error { code: "codex_turn_failed".into() });
    ask(&mut state, int(9));
    assert_eq!(state.conversation(a).unwrap().messages(), &before[..]);
    assert!(!state.codex_stalled());
    assert!(state.codex_pending().is_none());
    // The new turn's own generation binds and shows.
    bind(&mut state, GEN + 1, SESSION);
    codex_in(&mut state, GEN + 1, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN + 1, delta("second"));
    assert_eq!(agent_texts(&state, a), vec!["first".to_string(), "second".to_string()]);
}

#[test]
fn n4_a_turn_keeps_the_generation_it_claimed_first() {
    let mut state = running();
    let a = state.active_id();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("mine"));
    // Another generation binds to the same conversation while this turn runs: it is not this
    // turn's, so nothing of it shows and its question gets no card.
    bind(&mut state, GEN + 1, SESSION);
    codex_in(&mut state, GEN + 1, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN + 1, delta(" other"));
    codex_in(&mut state, GEN + 1, request(CodexKey { generation: GEN + 1, id: RequestId::Int(1) }));
    assert_eq!(agent_texts(&state, a), vec!["mine".to_string()]);
    assert!(state.codex_pending().is_none());
    codex(&mut state, delta(" again"));
    assert_eq!(agent_texts(&state, a), vec!["mine again".to_string()]);
}

#[test]
fn m1_a_stopped_unbound_generation_binding_late_never_claims_the_next_turn() {
    // GUARD M-1 PoC: GEN never bound while its turn ran, talked, was stopped; then it binds late
    // during the next turn and asks a question. The next turn keeps only its own generation.
    let mut state = started();
    let a = state.active_id();
    let op = state.conversation(a).unwrap().turn().unwrap().op;
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("early-from-stopped"));
    state.reduce(Input::StopTurn);
    finish(&mut state, op, StopReason::Cancelled);
    submit(&mut state, 2);
    bind(&mut state, GEN, SESSION);
    codex(&mut state, delta("late-from-stopped"));
    ask(&mut state, int(7));
    assert!(agent_texts(&state, a).is_empty());
    assert!(state.codex_pending().is_none(), "the stopped generation's question is no card here");
    // The new turn's own generation still claims it and shows.
    bind(&mut state, GEN + 1, SESSION);
    codex_in(&mut state, GEN + 1, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN + 1, delta("second"));
    codex_in(&mut state, GEN + 1, request(CodexKey { generation: GEN + 1, id: RequestId::Int(1) }));
    assert_eq!(agent_texts(&state, a), vec!["second".to_string()]);
    assert_eq!(state.codex_pending().map(|p| p.request.key.generation), Some(GEN + 1));
}

#[test]
fn m1_a_generation_first_seen_during_the_turn_still_claims_it() {
    // Seen unbound only after the turn began: not retired, it claims on binding.
    let mut state = started();
    let a = state.active_id();
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex(&mut state, delta("mine"));
    bind(&mut state, GEN, SESSION);
    ask(&mut state, int(1));
    assert_eq!(agent_texts(&state, a), vec!["mine".to_string()]);
    assert_eq!(state.codex_pending().map(|p| p.request.key.generation), Some(GEN));
}

#[test]
fn m1_a_stop_in_one_conversation_never_retires_another_running_turns_generation() {
    // B's generation is seen unbound while A and B run; A stops and a new A turn starts. B's
    // generation is retired only for the new A turn, so it still claims B.
    let mut state = started();
    let b = second(&mut state, "s_b");
    codex_in(&mut state, GEN + 1, CodexEventKind::RootThread { thread_id: ROOT.into() });
    codex_in(&mut state, GEN + 1, delta("for B"));
    let a = state.conversations().iter().map(|c| c.id()).find(|id| *id != b).unwrap();
    state.reduce(Input::SelectConversation(a));
    let op = state.conversation(a).unwrap().turn().unwrap().op;
    state.reduce(Input::StopTurn);
    finish(&mut state, op, StopReason::Cancelled);
    submit(&mut state, 20);
    bind(&mut state, GEN + 1, "s_b");
    assert_eq!(agent_texts(&state, b), vec!["for B".to_string()]);
    let choices = vec![choice("Allow once", "accept"), choice("Decline", "decline")];
    let mut for_b = request_of(CodexKey { generation: GEN + 1, id: RequestId::Int(1) }, command_ask(), choices, false);
    for_b.session_id = "s_b".into();
    codex_in(&mut state, GEN + 1, CodexEventKind::Request(Box::new(for_b)));
    assert!(!incompatible(&state));
    state.reduce(Input::SelectConversation(b));
    assert_eq!(state.codex_pending().map(|p| p.request.key.generation), Some(GEN + 1));
}

/// GUARD M-1: GEN talks before A's new turn only through `before`; its root thread comes after
/// the turn began. A is stopped and starts again, then GEN binds to A and talks.
fn m1_late_bind_after(before: impl FnOnce(&mut AppState), keep_b_waiting: bool) -> (AppState, ConvId) {
    let mut state = started();
    let b = keep_b_waiting.then(|| second(&mut state, "s_b"));
    before(&mut state);
    let a = state.conversations().iter().map(|c| c.id()).find(|id| Some(*id) != b).unwrap();
    state.reduce(Input::SelectConversation(a));
    let op = state.conversation(a).unwrap().turn().unwrap().op;
    state.reduce(Input::StopTurn);
    finish(&mut state, op, StopReason::Cancelled);
    submit(&mut state, 20);
    codex(&mut state, CodexEventKind::RootThread { thread_id: ROOT.into() });
    bind(&mut state, GEN, SESSION);
    codex(&mut state, delta("after"));
    ask(&mut state, int(5));
    (state, a)
}

#[test]
fn m1_a_generation_only_held_before_the_turn_never_claims_it() {
    // B still waits, so GEN's output stays held (not spilled) through A's stop.
    let (state, a) = m1_late_bind_after(|s| drop(codex(s, delta("held before"))), true);
    assert!(agent_texts(&state, a).is_empty(), "{:?}", agent_texts(&state, a));
}

#[test]
fn m1_a_generation_only_spilled_before_the_turn_never_claims_it() {
    // Nothing else waits, so A's stop drops GEN's held output: it is only spilled.
    let (state, a) = m1_late_bind_after(|s| drop(codex(s, delta("spilled before"))), false);
    assert!(agent_texts(&state, a).is_empty(), "{:?}", agent_texts(&state, a));
}

#[test]
fn m1_a_generation_only_with_a_root_before_the_turn_never_claims_it() {
    let (state, a) =
        m1_late_bind_after(|s| drop(codex(s, CodexEventKind::RootThread { thread_id: ROOT.into() })), false);
    assert!(agent_texts(&state, a).is_empty(), "{:?}", agent_texts(&state, a));
    assert!(state.codex_pending().is_none());
}

#[test]
fn m1_the_same_late_bind_claims_when_nothing_was_seen_before() {
    // Control for the three above: with nothing seen before the turn, GEN claims and shows.
    let (state, a) = m1_late_bind_after(|_| {}, false);
    assert_eq!(agent_texts(&state, a), vec!["after".to_string()]);
    assert_eq!(state.codex_pending().map(|p| p.request.key.generation), Some(GEN));
}
