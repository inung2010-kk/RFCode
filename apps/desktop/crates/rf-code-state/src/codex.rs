//! G4-C2 Codex pass-through (amendment r8.3, FORGE wire contract v1.1): the consent tuple and
//! the engine's Codex events as RF Code reads them.
//!
//! The engine owns every Codex rule: the pinned TUI menus, the answer bodies, the 60-second
//! deadline, the 5- and 20-minute watchdog and every decline. RF Code shows what the engine sent
//! and returns only a [`CodexKey`], a choice index and, for a form, the typed fields. It never
//! builds a Codex answer, never picks a choice and never declines by itself.

use crate::ids::RequestId;

/// The v6 consent text, byte for byte (one paragraph and one LF).
pub const CONSENT_TEXT: &str = include_str!("consent-codex-user-settings-passthrough-v6.txt");
pub const CONSENT_VERSION: &str = "codex-user-settings-passthrough-v6";
/// SHA-256 of [`CONSENT_TEXT`].
pub const CONSENT_SHA256: &str = "493a8cdd590f03a473123d901a7116146218f2f19a821682c950a5ca857dcbb5";
pub const EXACT_CLI_VERSION: &str = "0.177.1";
/// SHA-256 of `connection-contract-v8_3.json` (r8.3).
pub const CONTRACT_SHA256: &str = "12efd419a272596e32c2f68265bce333e791da51f3ad0778b46583aa1bc341f5";

/// Longest text one Codex item note keeps; the rest is cut with a visible marker.
pub const NOTE_MAX_BYTES: usize = 16 * 1024;
/// The marker after a cut note.
pub const TRUNCATED: &str = "\n[RF Code shows only the first part of this output.]";

/// `{consentVersion, consentSha256, exactCliVersion, schemaSha256, connectionContractSha256}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentTuple {
    pub consent_version: String,
    pub consent_sha256: String,
    pub exact_cli_version: String,
    /// Must equal the canonical digest the CEO gate fixes ([`SCHEMA_SHA256`]); a value that only
    /// has the shape of a SHA-256 is not a match.
    pub schema_sha256: String,
    pub contract_sha256: String,
}

/// Contract v1.1 §6: the canonical Codex schema digest. `None` until the CEO gate fixes it, and
/// until then no tuple is current (the engine answers `codex_version_unsupported`).
pub const SCHEMA_SHA256: Option<&str> = None;

impl ConsentTuple {
    /// Contract v1.1 §6: all five fields equal the expected tuple exactly: the v6 text, its SHA,
    /// the pinned CLI, the r8.3 contract and `schema`, the expected schema digest. No expected
    /// digest: nothing is current. A v5 or r8.2 tuple is not current, so an earlier acceptance
    /// never carries over.
    pub fn is_current(&self, schema: Option<&str>) -> bool {
        self.consent_version == CONSENT_VERSION
            && self.consent_sha256 == CONSENT_SHA256
            && self.exact_cli_version == EXACT_CLI_VERSION
            && self.contract_sha256 == CONTRACT_SHA256
            && schema.is_some_and(|expected| self.schema_sha256 == expected)
    }
}

pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The Codex consent for this engine run. Default: not consented (Send off).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum CodexConsent {
    /// Not asked yet, or asked and not answered.
    #[default]
    Unknown,
    /// The engine's tuple is current and not accepted: the consent screen can ask.
    Required(ConsentTuple),
    Accepted(ConsentTuple),
    /// The engine named a tuple this build does not know (an older consent, another contract or
    /// CLI): Codex chat stays off, and there is nothing to accept.
    Incompatible,
    /// The engine has no supported Codex version (`codex_version_unsupported`): Codex chat stays
    /// off and there is nothing to accept. Connection checks still work.
    Unsupported,
    /// The consent request failed.
    Failed,
}

impl CodexConsent {
    pub fn accepted(&self) -> bool {
        // Only the reducer stores `Accepted`, and only for the expected tuple.
        matches!(self, CodexConsent::Accepted(_))
    }
}

// ── questions ───────────────────────────────────────────────────────────────────────────────

/// The engine's key for one Codex question: its C2 generation and Codex's own JSON-RPC id, typed
/// (`7` and `"7"` differ; nothing is coerced).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CodexKey {
    pub generation: u64,
    pub id: RequestId,
}

/// Why the engine closed a question (`closed.reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    User,
    Dismissed,
    Timeout,
    Unsupported,
    Limit,
    UnknownThread,
    TurnCompleted,
    ThreadClosed,
    Resolved,
    Stopping,
    Stopped,
    /// Only a delivery update of an already closed question (`written` / `undelivered`).
    Transport,
}

impl CloseReason {
    pub fn from_wire(text: &str) -> Option<Self> {
        Some(match text {
            "user" => Self::User,
            "dismissed" => Self::Dismissed,
            "timeout" => Self::Timeout,
            "unsupported" => Self::Unsupported,
            "limit" => Self::Limit,
            "unknownThread" => Self::UnknownThread,
            "turnCompleted" => Self::TurnCompleted,
            "threadClosed" => Self::ThreadClosed,
            "resolved" => Self::Resolved,
            "stopping" => Self::Stopping,
            "stopped" => Self::Stopped,
            "transport" => Self::Transport,
            _ => return None,
        })
    }
}

/// How far the engine's answer got (`closed.delivery`). `notAttempted` is never sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The engine queued its answer: not a proof Codex received it.
    Queued,
    /// Written and flushed to Codex's stdin.
    Written,
    /// The pipe or queue failed.
    Undelivered,
    /// Codex resolved it itself (or the turn or thread ended): no answer needed.
    Resolved,
}

impl Delivery {
    pub fn from_wire(text: &str) -> Option<Self> {
        Some(match text {
            "queued" => Self::Queued,
            "written" => Self::Written,
            "undelivered" => Self::Undelivered,
            "resolved" => Self::Resolved,
            _ => return None,
        })
    }
}

/// The engine's watchdog (`notice.code`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StallCode {
    /// Five silent minutes: the Stop notice shows.
    Stall,
    /// Twenty silent minutes: the engine stops the turn itself.
    StallAbort,
    /// Real activity again: the notice goes.
    StallCleared,
}

/// The `error` event codes (a closed set).
pub const CODEX_ERROR_CODES: [&str; 11] = [
    "codex_protocol_incompatible",
    "codex_request_unsupported",
    "codex_invalid_choice",
    "codex_resource_limit",
    "codex_clock_error",
    "codex_transport_error",
    "codex_cleanup_incomplete",
    "codex_stale",
    "codex_version_unsupported",
    "codex_consent_required",
    "connection_busy",
];

/// One choice of the engine's menu, in its order and with its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexChoice {
    pub label: String,
    /// The answer the engine would send, as JSON text: shown for review only, never sent back.
    pub response: String,
    /// The MCP `action` of that answer (`accept`, `decline`, `cancel`), when it has one.
    pub action: Option<String>,
}

/// One Codex question the engine passed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexRequest {
    /// Original request envelope, including unabridged params and choices, for native review only.
    pub native_params: NativeText,
    pub key: CodexKey,
    /// The RF conversation the engine's generation belongs to.
    pub session_id: String,
    pub root_thread_id: Option<String>,
    /// The Codex method, as sent.
    pub method: String,
    /// The thread that asks (possibly a subtask; never replaced by the root).
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub item_id: Option<String>,
    /// `false`: the engine does not know the asking thread and closes it at once.
    pub known_thread: bool,
    /// The engine's menu; empty for a form-only or unsupported question.
    pub choices: Vec<CodexChoice>,
    /// The answer needs fields (`requestUserInput`, an MCP form).
    pub form: bool,
    /// The file change this question is about (same thread, turn and item), when the engine has it.
    pub bound_item: Option<CodexItem>,
    /// The engine's monotonic deadline. Not comparable with any app clock: shown nowhere.
    pub deadline_ms: u64,
    pub ask: CodexAsk,
}

/// What the screen shows for a question, read from its params (display only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexAsk {
    Command(CommandAsk),
    File(FileAsk),
    Permissions(PermissionsAsk),
    Mcp(McpAsk),
    /// `item/tool/requestUserInput`: Submit is index 0 with [`CodexFields::Answers`].
    UserInput(Vec<CodexQuestion>),
    /// A request RF Code does not answer, or params it could not read: the engine closes it.
    Unsupported(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Command,
    /// A person's own command.
    HumanCommand,
    WriteStdin,
}

/// `item/commandExecution/requestApproval`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandAsk {
    pub kind: CommandKind,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub reason: Option<String>,
    /// `networkApprovalContext`: the host exactly as sent, and its protocol.
    pub network: Option<(String, String)>,
    /// `additionalPermissions`, summarized for the screen.
    pub additional_permissions: Option<String>,
}

/// `item/fileChange/requestApproval`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileAsk {
    pub reason: Option<String>,
    pub grant_root: Option<String>,
}

/// `item/permissions/requestApproval`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionsAsk {
    pub reason: Option<String>,
    pub cwd: Option<String>,
    /// What is asked, for the screen.
    pub summary: String,
}

/// `mcpServer/elicitation/request`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpAsk {
    pub server: String,
    pub message: String,
    pub mode: McpMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpMode {
    /// A form with no fields: an approval.
    Approval,
    /// Open a page; the accept stays off until the user opened it.
    Url { url: String, host: String },
    /// A form: the accept sends [`CodexFields::Content`].
    Form { fields: Vec<CodexField> },
}

/// One field of an MCP form (`requestedSchema.properties`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexField {
    pub name: String,
    pub title: Option<String>,
    /// The schema `type` (`string`, `number`, `integer`, `boolean`).
    pub kind: String,
    pub required: bool,
    /// Native-only constraints from the actual pinned requestedSchema, never a web DTO.
    pub constraints: FieldConstraints,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldConstraints {
    pub description: Option<String>,
    pub format: Option<String>,
    pub pattern: Option<String>,
    pub minimum: Option<FiniteNumber>,
    pub maximum: Option<FiniteNumber>,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub min_items: Option<u64>,
    pub max_items: Option<u64>,
    /// Values and optional original titles, for single- or multi-select enum.
    pub options: Vec<(String, Option<String>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FiniteNumber(u64);
impl FiniteNumber {
    pub fn new(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(value.to_bits()))
    }
    pub fn value(self) -> f64 {
        f64::from_bits(self.0)
    }
}
impl std::fmt::Debug for FiniteNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<number>")
    }
}

/// One `requestUserInput` question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<String>,
    pub option_descriptions: Vec<Option<String>>,
    pub other: bool,
    /// The answer is a secret: never logged, never shown back.
    pub secret: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct NativeText(String);
impl NativeText {
    pub fn new(text: String) -> Self {
        Self(text)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for NativeText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<protected>")
    }
}

/// A value the user typed into an MCP form.
#[derive(Clone, PartialEq, Eq)]
pub enum CodexValue {
    Text(String),
    Int(i64),
    Bool(bool),
    Number(FiniteNumber),
    Unsigned(u64),
    Strings(Vec<String>),
}

/// The fields of a form answer. `Debug` shows names only: user input never reaches a log.
#[derive(Clone, PartialEq, Eq)]
pub enum CodexFields {
    /// `requestUserInput`: `{questionId: {answers: [..]}}`.
    Answers(Vec<(String, Vec<String>)>),
    /// An MCP form accept: the content object itself.
    Content(Vec<(String, CodexValue)>),
}

impl std::fmt::Debug for CodexValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl std::fmt::Debug for CodexFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, names): (&str, Vec<&str>) = match self {
            CodexFields::Answers(list) => ("Answers", list.iter().map(|(n, _)| n.as_str()).collect()),
            CodexFields::Content(list) => ("Content", list.iter().map(|(n, _)| n.as_str()).collect()),
        };
        write!(f, "{kind}{names:?}")
    }
}

impl CodexAsk {
    /// A short name for notices ("command", "file change", …).
    pub fn kind_name(&self) -> String {
        match self {
            CodexAsk::Command(ask) => match ask.kind {
                CommandKind::Command if ask.network.is_some() => "network access".into(),
                CommandKind::Command => "command".into(),
                CommandKind::HumanCommand => "your command".into(),
                CommandKind::WriteStdin => "terminal input".into(),
            },
            CodexAsk::File(_) => "file change".into(),
            CodexAsk::Permissions(_) => "permissions".into(),
            CodexAsk::Mcp(ask) => match ask.mode {
                McpMode::Approval => format!("MCP request from {}", ask.server),
                McpMode::Url { .. } => format!("MCP link from {}", ask.server),
                McpMode::Form { .. } => format!("MCP form from {}", ask.server),
            },
            CodexAsk::UserInput(_) => "a question for you".into(),
            CodexAsk::Unsupported(what) => what.clone(),
        }
    }
}

// ── what the transcript shows ───────────────────────────────────────────────────────────────

/// One Codex item or event in the transcript. Not saved with the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexNote {
    /// `None` for the turn's own thread, else the subtask's thread id.
    pub subtask: Option<String>,
    /// Replaced in place when the same item is reported again (started, then completed).
    pub item_id: Option<String>,
    pub title: String,
    pub body: String,
    /// An error, or something RF Code could not read or does not show.
    pub error: bool,
}

/// One Codex item as the client read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexItem {
    pub id: String,
    pub kind: CodexItemKind,
    pub title: String,
    pub body: String,
    pub error: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexItemKind {
    /// The assistant's answer: its text.
    AgentMessage(String),
    /// The user's own message: already shown.
    UserMessage,
    /// Shown as a note.
    Shown,
    /// Actual provider interpretation only, never inferred from command text.
    CommandReads(Vec<CommandRead>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRead {
    pub command: String,
    pub name: String,
    pub path: Option<String>,
}

/// What one `_rf/codex/event` carried, for one C2 generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexEvent {
    /// The C2 generation (for a request or a close, the one in its key).
    pub generation: u64,
    pub kind: CodexEventKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexEventKind {
    Request(Box<CodexRequest>),
    /// The engine closed a question. A later close of the same key only updates `delivery`.
    Closed {
        key: CodexKey,
        reason: CloseReason,
        message: Option<String>,
        delivery: Delivery,
    },
    /// `activity` origin `response` of `thread/start`: the turn's root thread.
    RootThread {
        thread_id: String,
    },
    /// `item/agentMessage/delta`.
    AgentDelta {
        thread_id: String,
        item_id: String,
        delta: String,
    },
    /// `item/started` / `item/completed` / `error`.
    Item {
        thread_id: String,
        item: CodexItem,
    },
    /// Any other public notification: nothing to show.
    Activity {
        thread_id: Option<String>,
    },
    /// A public notification whose params RF Code could not read: shown as an error.
    Unreadable {
        method: String,
        thread_id: Option<String>,
    },
    /// The engine's watchdog.
    Notice {
        code: StallCode,
        message: String,
    },
    /// One of [`CODEX_ERROR_CODES`].
    Error {
        code: String,
    },
    /// `codex_auth_expired` for this generation.
    AuthExpired {
        message: String,
    },
    /// The engine dropped this generation: its cards and answers go.
    Discarded,
    /// Contract v1.1 §2: the adapter's registry binds this generation to the RF conversation of
    /// `session_id` (before the engine is created). Not a wire notification: the wire parser
    /// never makes it. Output of a generation is shown only once it is bound.
    Bound {
        session_id: String,
    },
}

/// Cut `text` to at most [`NOTE_MAX_BYTES`] on a character boundary, with the marker.
pub fn clip(text: &str) -> String {
    if text.len() <= NOTE_MAX_BYTES {
        return text.to_owned();
    }
    let mut end = NOTE_MAX_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATED}", &text[..end])
}

/// The host of a URL for the screen, exactly as written (userinfo and port removed, no
/// shortening). `None` when it has no `scheme://host`.
pub fn url_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // userinfo ends at the last '@' of the authority, so "good.com@evil.com" is evil.com.
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        format!("[{}]", v6.split(']').next().unwrap_or(""))
    } else {
        hostport
            .rsplit_once(':')
            .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
            .map_or(hostport, |(h, _)| h)
            .to_owned()
    };
    (!host.is_empty() && host != "[]").then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current() -> ConsentTuple {
        ConsentTuple {
            consent_version: CONSENT_VERSION.into(),
            consent_sha256: CONSENT_SHA256.into(),
            exact_cli_version: EXACT_CLI_VERSION.into(),
            schema_sha256: "ab".repeat(32),
            contract_sha256: CONTRACT_SHA256.into(),
        }
    }

    #[test]
    fn g4c2_consent_text_is_one_paragraph_and_one_lf() {
        assert!(CONSENT_TEXT.ends_with('\n'));
        assert_eq!(CONSENT_TEXT.matches('\n').count(), 1);
        assert!(CONSENT_TEXT.starts_with("RF Code runs your installed Codex with your Codex settings."));
        assert!(CONSENT_TEXT.contains("If you do not answer in 60 seconds"));
    }

    #[test]
    fn g4c2_only_the_exact_tuple_is_current() {
        let expected = "ab".repeat(32);
        let pin = Some(expected.as_str());
        assert!(current().is_current(pin));
        // No canonical digest yet: nothing is current, not even a well-formed one.
        assert_eq!(SCHEMA_SHA256, None);
        assert!(!current().is_current(SCHEMA_SHA256));
        let v5 = ConsentTuple { consent_version: "codex-user-settings-passthrough-v5".into(), ..current() };
        assert!(!v5.is_current(pin));
        let r8_2 = ConsentTuple { contract_sha256: "0".repeat(64), ..current() };
        assert!(!r8_2.is_current(pin));
        let cli = ConsentTuple { exact_cli_version: "0.177.2".into(), ..current() };
        assert!(!cli.is_current(pin));
        let sha = ConsentTuple { consent_sha256: "f".repeat(64), ..current() };
        assert!(!sha.is_current(pin));
        // Another well-formed digest is not a match.
        for schema in
            ["implementation artifact verification required", &"AB".repeat(32), &"a".repeat(63), &"0".repeat(64)]
        {
            let bad = ConsentTuple { schema_sha256: schema.to_string(), ..current() };
            assert!(!bad.is_current(pin), "{schema}");
        }
        assert!(!CodexConsent::Required(current()).accepted());
        assert!(CodexConsent::Accepted(current()).accepted());
    }

    #[test]
    fn g4c2_url_host_is_the_real_host_in_full() {
        let long = format!("{}.example.com", "a".repeat(200));
        assert_eq!(url_host(&format!("https://{long}/x")).as_deref(), Some(long.as_str()));
        assert_eq!(url_host("https://accounts.google.com@evil.example/login").as_deref(), Some("evil.example"));
        assert_eq!(url_host("https://user:pw@host.test:8443/a?b#c").as_deref(), Some("host.test"));
        assert_eq!(url_host("http://[::1]:80/").as_deref(), Some("[::1]"));
        assert_eq!(url_host("not a url"), None);
        assert_eq!(url_host("https:///path"), None);
    }

    #[test]
    fn g4c2_clip_marks_what_it_cut() {
        assert_eq!(clip("short"), "short");
        let long = "é".repeat(NOTE_MAX_BYTES);
        let cut = clip(&long);
        assert!(cut.ends_with(TRUNCATED));
        assert!(cut.len() <= NOTE_MAX_BYTES + TRUNCATED.len());
    }
}
