//! G4-C2 Codex pass-through (amendment r8.3): the consent tuple, the typed questions Codex asks
//! and the choices RF Code offers for them.
//!
//! RF Code adds no rule of its own: the choices are the pinned Codex TUI's (0.177.1, 68bee04c),
//! in its order and with its words, built only from what Codex offered. Nothing is ever chosen
//! for the user. Closing a question, Escape, 60 seconds without an answer, a limit or an
//! unsupported request all answer with the request's refusal ([`CodexAsk::refusal`]), never an
//! allow. An explicit "tell Codex what to do differently" stays `cancel`, distinct from that
//! refusal.
//!
//! The client turns the wire JSON into these types and keeps every value Codex proposed (an
//! execpolicy or network amendment, a permission grant) as its original JSON text, so an answer
//! can only send back exactly what was offered.

use crate::ids::RequestId;

/// The v6 consent text, byte for byte (one paragraph and one LF).
pub const CONSENT_TEXT: &str = include_str!("consent-codex-user-settings-passthrough-v6.txt");
pub const CONSENT_VERSION: &str = "codex-user-settings-passthrough-v6";
/// SHA-256 of [`CONSENT_TEXT`].
pub const CONSENT_SHA256: &str = "493a8cdd590f03a473123d901a7116146218f2f19a821682c950a5ca857dcbb5";
pub const EXACT_CLI_VERSION: &str = "0.177.1";
/// SHA-256 of `connection-contract-v8_3.json` (r8.3).
pub const CONTRACT_SHA256: &str = "12efd419a272596e32c2f68265bce333e791da51f3ad0778b46583aa1bc341f5";

/// A question Codex sent is declined when it was not answered this long after it arrived (time in
/// the queue included).
pub const ANSWER_TIMEOUT_MS: u64 = 60_000;
/// No event from the turn's thread or a known subtask for this long, with no question open: the
/// Stop notice.
pub const STALL_NOTICE_MS: u64 = 300_000;
/// The same silence this long: RF Code stops the turn.
pub const STALL_ABORT_MS: u64 = 1_200_000;
/// Open Codex questions per turn; more are declined at once.
pub const PENDING_MAX: usize = 32;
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
    /// Not pinned by the design yet ("implementation artifact verification required"): only its
    /// shape is checked and the screen calls it unverified.
    pub schema_sha256: String,
    pub contract_sha256: String,
}

impl ConsentTuple {
    /// The tuple this build accepts: the v6 text, its SHA, the pinned CLI, the r8.3 contract, and
    /// a schema digest that is 64 lowercase hex digits. A v5 or r8.2 tuple is not current, so an
    /// earlier acceptance never carries over.
    pub fn is_current(&self) -> bool {
        self.consent_version == CONSENT_VERSION
            && self.consent_sha256 == CONSENT_SHA256
            && self.exact_cli_version == EXACT_CLI_VERSION
            && self.contract_sha256 == CONTRACT_SHA256
            && is_sha256_hex(&self.schema_sha256)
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
    /// The consent request failed.
    Failed,
}

impl CodexConsent {
    pub fn accepted(&self) -> bool {
        matches!(self, CodexConsent::Accepted(tuple) if tuple.is_current())
    }
}

// ── questions ───────────────────────────────────────────────────────────────────────────────

/// One server request Codex sent through the engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexRequest {
    /// The engine's JSON-RPC id, typed (`7` and `"7"` differ).
    pub request_id: RequestId,
    pub session_id: String,
    /// The Codex method, as sent.
    pub method: String,
    /// The thread that asks; `None` only when the params had none (then it is never matched).
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub item_id: Option<String>,
    pub ask: CodexAsk,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexAsk {
    Command(CommandAsk),
    File(FileAsk),
    Permissions(PermissionsAsk),
    Mcp(McpAsk),
    /// A request RF Code does not answer (`item/tool/requestUserInput`, `item/tool/call`, token
    /// refresh, attestation, legacy approvals, an MCP form with fields, params it could not
    /// read). It is shown and refused at once.
    Unsupported(Unsupported),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// What the screen calls it ("MCP form", "request_user_input", the method).
    pub what: String,
    /// The refusal: an MCP request is declined, anything else gets a JSON-RPC error.
    pub refusal: CodexResponse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Command,
    /// A person's own command: one-time decisions only (r8.2 G-4).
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
    /// `additionalPermissions` was present (a summary for the screen).
    pub additional_permissions: Option<String>,
    /// `availableDecisions`, in Codex's order; `None` when absent (the pinned fallback applies).
    pub offered: Option<Vec<CommandDecision>>,
    /// `proposedExecpolicyAmendment`.
    pub execpolicy: Option<ExecAmendment>,
    /// `proposedNetworkPolicyAmendments`, in order.
    pub network_amendments: Vec<NetworkAmendment>,
}

/// An execpolicy amendment Codex proposed: its JSON text, sent back unchanged, and the command
/// prefix the screen names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecAmendment {
    pub raw: String,
    pub prefix: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkAmendment {
    pub raw: String,
    pub host: String,
    pub allow: bool,
}

/// One command decision (`CommandExecutionApprovalDecision`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandDecision {
    Accept,
    AcceptForSession,
    Execpolicy(ExecAmendment),
    Network(NetworkAmendment),
    Decline,
    Cancel,
}

/// `item/fileChange/requestApproval`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileAsk {
    pub reason: Option<String>,
    pub grant_root: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDecision {
    Accept,
    AcceptForSession,
    Decline,
    Cancel,
}

/// `item/permissions/requestApproval`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionsAsk {
    pub reason: Option<String>,
    pub cwd: Option<String>,
    /// What is asked, for the screen.
    pub summary: String,
    /// The grant the pinned TUI sends for this request (`network` as `{enabled}`, `fileSystem` as
    /// asked), as JSON text.
    pub grant: String,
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
    Approval {
        /// `_meta.codex_approval_kind == "mcp_tool_call"`.
        tool_call: bool,
        /// `_meta.persist` offers `session` / `always`.
        persist_session: bool,
        persist_always: bool,
    },
    /// Open a page, then say it is done.
    Url { url: String, host: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpAction {
    Accept,
    Decline,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpMeta {
    None,
    PersistSession,
    PersistAlways,
    /// `{codex_approval_cancellation_reason: "user"}`.
    UserCancel,
}

/// The answer the client writes for one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexResponse {
    /// `{decision}`.
    Command(CommandDecision),
    File(FileDecision),
    /// `{permissions, scope, strictAutoReview?}`; `grant: None` is the empty grant `{}`.
    Permissions {
        grant: Option<String>,
        session: bool,
        strict: bool,
    },
    /// `{action, content: null, _meta}`.
    Mcp {
        action: McpAction,
        meta: McpMeta,
    },
    /// A JSON-RPC error: RF Code does not support this request.
    Unsupported,
}

/// One choice on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexChoice {
    pub label: String,
    pub response: CodexResponse,
    /// "Open link": opens the page, sends nothing.
    pub opens_url: bool,
    /// Needs the page to have been opened first ("I finished").
    pub after_open: bool,
}

impl CodexChoice {
    fn answer(label: impl Into<String>, response: CodexResponse) -> Self {
        Self { label: label.into(), response, opens_url: false, after_open: false }
    }
}

/// Codex offered something RF Code must not show (r8.2 G-4: a session or rule choice for a
/// person's own command). The connection is incompatible; nothing is reinterpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contradiction;

/// A prefix with a line break is not shown as a choice (pinned TUI).
fn shows_prefix(prefix: &str) -> bool {
    !prefix.contains(['\r', '\n'])
}

impl CommandAsk {
    fn label(&self, decision: &CommandDecision) -> Option<String> {
        let network = self.network.is_some();
        Some(match decision {
            CommandDecision::Accept if network => "Yes, just this once".into(),
            CommandDecision::Accept => "Yes, proceed".into(),
            CommandDecision::AcceptForSession if network => "Yes, and allow this host for this conversation".into(),
            CommandDecision::AcceptForSession if self.additional_permissions.is_some() => {
                "Yes, and allow these permissions for this session".into()
            }
            CommandDecision::AcceptForSession => "Yes, and don't ask again for this command in this session".into(),
            CommandDecision::Execpolicy(amendment) if shows_prefix(&amendment.prefix) => {
                format!("Yes, and don't ask again for commands that start with {}", amendment.prefix)
            }
            CommandDecision::Execpolicy(_) => return None,
            CommandDecision::Network(amendment) if amendment.allow => "Yes, and allow this host in the future".into(),
            CommandDecision::Network(_) => "No, and block this host in the future".into(),
            CommandDecision::Decline => "No, continue without running it".into(),
            CommandDecision::Cancel => "No, and tell Codex what to do differently".into(),
        })
    }

    /// The pinned decisions: what Codex offered, or its fallback when it offered nothing.
    fn decisions(&self) -> Result<Vec<CommandDecision>, Contradiction> {
        let human = self.kind == CommandKind::HumanCommand;
        if let Some(offered) = &self.offered {
            let widening = offered.iter().any(|d| {
                matches!(
                    d,
                    CommandDecision::AcceptForSession | CommandDecision::Execpolicy(_) | CommandDecision::Network(_)
                )
            });
            if human && widening {
                return Err(Contradiction);
            }
            return Ok(offered.clone());
        }
        if human {
            return Ok(vec![CommandDecision::Accept, CommandDecision::Cancel]);
        }
        let mut list = vec![CommandDecision::Accept];
        if self.network.is_some() {
            list.push(CommandDecision::AcceptForSession);
            if let Some(allow) = self.network_amendments.iter().find(|a| a.allow) {
                list.push(CommandDecision::Network(allow.clone()));
            }
        } else if self.additional_permissions.is_none()
            && let Some(amendment) = &self.execpolicy
        {
            list.push(CommandDecision::Execpolicy(amendment.clone()));
        }
        list.push(CommandDecision::Cancel);
        Ok(list)
    }
}

impl CodexAsk {
    /// The card's choices in order. `Err` when Codex offered a choice that contradicts the
    /// request (a person's command with a session or rule choice).
    pub fn choices(&self) -> Result<Vec<CodexChoice>, Contradiction> {
        Ok(match self {
            CodexAsk::Command(ask) => ask
                .decisions()?
                .into_iter()
                .filter_map(|d| ask.label(&d).map(|label| CodexChoice::answer(label, CodexResponse::Command(d))))
                .collect(),
            CodexAsk::File(_) => vec![
                CodexChoice::answer("Yes, proceed", CodexResponse::File(FileDecision::Accept)),
                CodexChoice::answer(
                    "Yes, and don't ask again for these files",
                    CodexResponse::File(FileDecision::AcceptForSession),
                ),
                CodexChoice::answer(
                    "No, and tell Codex what to do differently",
                    CodexResponse::File(FileDecision::Cancel),
                ),
            ],
            CodexAsk::Permissions(ask) => {
                let grant =
                    |session, strict| CodexResponse::Permissions { grant: Some(ask.grant.clone()), session, strict };
                vec![
                    CodexChoice::answer("Yes, grant these permissions for this turn", grant(false, false)),
                    CodexChoice::answer("Yes, grant for this turn with strict auto review", grant(false, true)),
                    CodexChoice::answer("Yes, grant these permissions for this session", grant(true, false)),
                    CodexChoice::answer(
                        "No, continue without permissions",
                        CodexResponse::Permissions { grant: None, session: false, strict: false },
                    ),
                ]
            }
            CodexAsk::Mcp(ask) => match &ask.mode {
                McpMode::Approval { tool_call, persist_session, persist_always } => {
                    let mcp = |action, meta| CodexResponse::Mcp { action, meta };
                    let mut list = vec![CodexChoice::answer("Allow", mcp(McpAction::Accept, McpMeta::None))];
                    if *persist_session {
                        list.push(CodexChoice::answer(
                            "Allow for this session",
                            mcp(McpAction::Accept, McpMeta::PersistSession),
                        ));
                    }
                    if *persist_always {
                        list.push(CodexChoice::answer("Always allow", mcp(McpAction::Accept, McpMeta::PersistAlways)));
                    }
                    if *tool_call {
                        list.push(CodexChoice::answer("Cancel", mcp(McpAction::Cancel, McpMeta::UserCancel)));
                    } else {
                        list.push(CodexChoice::answer("Deny", mcp(McpAction::Decline, McpMeta::None)));
                        list.push(CodexChoice::answer("Cancel", mcp(McpAction::Cancel, McpMeta::None)));
                    }
                    list
                }
                McpMode::Url { .. } => vec![
                    CodexChoice {
                        label: "Open link".into(),
                        response: CodexResponse::Mcp { action: McpAction::Decline, meta: McpMeta::None },
                        opens_url: true,
                        after_open: false,
                    },
                    CodexChoice {
                        label: "I finished".into(),
                        response: CodexResponse::Mcp { action: McpAction::Accept, meta: McpMeta::None },
                        opens_url: false,
                        after_open: true,
                    },
                    CodexChoice::answer(
                        "Decline",
                        CodexResponse::Mcp { action: McpAction::Decline, meta: McpMeta::None },
                    ),
                ],
            },
            CodexAsk::Unsupported(_) => Vec::new(),
        })
    }

    /// RF Code's own answer when the user did not choose (closed, Escape, 60 seconds, a limit, the
    /// turn ended): decline, the empty grant, or an error for what is not supported. Never an
    /// allow.
    pub fn refusal(&self) -> CodexResponse {
        match self {
            CodexAsk::Command(_) => CodexResponse::Command(CommandDecision::Decline),
            CodexAsk::File(_) => CodexResponse::File(FileDecision::Decline),
            CodexAsk::Permissions(_) => CodexResponse::Permissions { grant: None, session: false, strict: false },
            CodexAsk::Mcp(_) => CodexResponse::Mcp { action: McpAction::Decline, meta: McpMeta::None },
            CodexAsk::Unsupported(u) => u.refusal.clone(),
        }
    }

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
                McpMode::Approval { .. } => format!("MCP request from {}", ask.server),
                McpMode::Url { .. } => format!("MCP link from {}", ask.server),
            },
            CodexAsk::Unsupported(u) => u.what.clone(),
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
    /// Subtask threads this item names (collab receivers, a sub-agent's thread).
    pub children: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexItemKind {
    /// The assistant's answer: its text.
    AgentMessage(String),
    /// The user's own message: already shown.
    UserMessage,
    /// Shown as a note.
    Shown,
}

/// What one Codex envelope from the engine carried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexEventKind {
    Request(Box<CodexRequest>),
    /// `item/agentMessage/delta`.
    AgentDelta {
        thread_id: String,
        item_id: String,
        delta: String,
    },
    /// `item/started` / `item/completed`.
    Item {
        thread_id: String,
        item: CodexItem,
    },
    /// `thread/started`.
    ThreadStarted {
        thread_id: String,
        parent: Option<String>,
    },
    /// `serverRequest/resolved`: Codex closed the question itself.
    Resolved {
        thread_id: Option<String>,
        request_id: RequestId,
    },
    /// Any other known notification (activity of its thread, nothing to show).
    Activity {
        thread_id: Option<String>,
    },
    /// A notification RF Code does not know, or a known one it could not read: shown as an error.
    Unreadable {
        method: String,
        thread_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexEvent {
    pub session_id: String,
    /// The engine's thread for this session: the turn's own thread.
    pub root_thread_id: String,
    pub kind: CodexEventKind,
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
    fn g4c2_only_the_r8_3_tuple_is_current() {
        assert!(current().is_current());
        let v5 = ConsentTuple { consent_version: "codex-user-settings-passthrough-v5".into(), ..current() };
        assert!(!v5.is_current());
        let r8_2 = ConsentTuple { contract_sha256: "0".repeat(64), ..current() };
        assert!(!r8_2.is_current());
        let cli = ConsentTuple { exact_cli_version: "0.177.2".into(), ..current() };
        assert!(!cli.is_current());
        let sha = ConsentTuple { consent_sha256: "f".repeat(64), ..current() };
        assert!(!sha.is_current());
        for schema in ["implementation artifact verification required", &"AB".repeat(32), &"a".repeat(63)] {
            let bad = ConsentTuple { schema_sha256: schema.to_string(), ..current() };
            assert!(!bad.is_current(), "{schema}");
        }
        assert!(!CodexConsent::Required(current()).accepted());
        assert!(CodexConsent::Accepted(current()).accepted());
        assert!(!CodexConsent::Accepted(ConsentTuple { consent_version: "v5".into(), ..current() }).accepted());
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
