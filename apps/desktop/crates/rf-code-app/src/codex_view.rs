//! G4-C2: what the Codex question card, the stall notice and the Codex transcript notes say.
//!
//! GPUI-free so the words, the thread labels and the enable rules are unit tested. The state
//! decides; this only words it. Choices are Codex's pinned TUI choices in Codex's order.

use rf_code_state::{
    AppState, CodexAsk, CodexNote, CodexPending, CodexRefusal, CommandKind, McpMode, STALL_ABORT_MS, STALL_NOTICE_MS,
};

/// Five silent minutes (r8.3).
pub const STALL_TEXT: &str =
    "Codex has shown no activity for 5 minutes. RF Code will stop this turn after 20 minutes without activity.";
/// Twenty silent minutes stopped the turn (r8.3).
pub const SUBTASK_WAITING: &str = "A Codex subtask may be waiting for an answer RF Code did not receive.";
/// Shown only once 60 seconds passed (never earlier).
pub const TIMEOUT_TEXT: &str = "No answer in 60 seconds: declined";
/// On the card while it waits.
pub const ANSWER_HINT: &str = "Answer within 60 seconds. Esc = decline";

const _: () = assert!(STALL_NOTICE_MS == 300_000 && STALL_ABORT_MS == 1_200_000);

/// One choice on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceText {
    pub label: String,
    /// Off until its condition holds ("I finished" before "Open link").
    pub enabled: bool,
    /// Opens the full URL in the browser (only on this explicit click).
    pub opens_url: bool,
}

/// Everything the card draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardText {
    /// "Main task" or "Subtask <threadId>".
    pub thread: String,
    /// "1 of 3" when more questions wait.
    pub position: Option<String>,
    pub title: String,
    /// Label and value, shown in full (a command, a host, a URL is never shortened).
    pub details: Vec<(&'static str, String)>,
    pub choices: Vec<ChoiceText>,
    /// The URL to open on "Open link".
    pub url: Option<String>,
}

/// The thread a question or note comes from.
pub fn thread_label(thread: Option<&str>, root: Option<&str>) -> String {
    match thread {
        Some(t) if Some(t) == root => "Main task".into(),
        Some(t) => format!("Subtask {t}"),
        None => "Unknown task".into(),
    }
}

/// The card for the active conversation's oldest open question.
pub fn card(state: &AppState) -> Option<CardText> {
    let pending = state.codex_pending()?;
    let root = state.codex_root_thread(&pending.request.session_id);
    Some(card_of(pending, root, state.codex_queue_len()))
}

pub fn card_of(pending: &CodexPending, root: Option<&str>, queued: usize) -> CardText {
    let request = &pending.request;
    let ask = &request.ask;
    let mut details: Vec<(&'static str, String)> = Vec::new();
    let mut push = |label: &'static str, value: Option<&String>| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            details.push((label, value.clone()));
        }
    };
    let mut url = None;
    let title = match ask {
        CodexAsk::Command(c) => {
            let title = match (c.kind, &c.network) {
                (_, Some((host, _))) => format!("Codex wants network access to {host}"),
                (CommandKind::Command, None) => "Codex wants to run a command".into(),
                (CommandKind::HumanCommand, None) => "Codex wants to run your command".into(),
                (CommandKind::WriteStdin, None) => "Codex wants to send input to a running command".into(),
            };
            if let Some((host, protocol)) = &c.network {
                push("Host", Some(host));
                push("Protocol", Some(protocol));
            }
            push("Command", c.command.as_ref());
            push("Folder", c.cwd.as_ref());
            push("Reason", c.reason.as_ref());
            push("Extra permissions", c.additional_permissions.as_ref());
            title
        }
        CodexAsk::File(f) => {
            push("Reason", f.reason.as_ref());
            push("Write access to", f.grant_root.as_ref());
            "Codex wants to change files".into()
        }
        CodexAsk::Permissions(p) => {
            push("Asks for", Some(&p.summary));
            push("Folder", p.cwd.as_ref());
            push("Reason", p.reason.as_ref());
            "Codex asks for more permissions".into()
        }
        CodexAsk::Mcp(m) => {
            push("Message", Some(&m.message));
            match &m.mode {
                McpMode::Approval { .. } => format!("MCP server {} asks for approval", m.server),
                McpMode::Url { url: link, host } => {
                    push("Host", Some(host));
                    push("Link", Some(link));
                    url = Some(link.clone());
                    format!("MCP server {} wants you to open a link", m.server)
                }
            }
        }
        CodexAsk::Unsupported(u) => format!("RF Code does not support this Codex request: {}", u.what),
    };
    let choices = ask
        .choices()
        .unwrap_or_default()
        .into_iter()
        .map(|c| ChoiceText { enabled: !c.after_open || pending.opened, opens_url: c.opens_url, label: c.label })
        .collect();
    CardText {
        thread: thread_label(request.thread_id.as_deref(), root),
        position: (queued > 1).then(|| format!("1 of {queued}")),
        title,
        details,
        choices,
        url,
    }
}

/// A Codex item or event in the transcript.
pub fn note_text(note: &CodexNote) -> String {
    let mut text = String::new();
    if let Some(thread) = &note.subtask {
        text.push_str(&format!("Subtask {thread}: "));
    }
    if note.error {
        text.push_str("Error: ");
    }
    text.push_str(&note.title);
    if !note.body.is_empty() {
        text.push('\n');
        text.push_str(&note.body);
    }
    text
}

/// RF Code answered a question by itself (never with an allow).
pub fn refused_text(kind: &str, why: &CodexRefusal) -> String {
    match why {
        CodexRefusal::Timeout => format!("{TIMEOUT_TEXT} ({kind})."),
        CodexRefusal::UnknownSubtask { thread_id } => format!(
            "Declined a request from an unknown subtask (thread {}, {kind}).",
            thread_id.as_deref().unwrap_or("not named")
        ),
        CodexRefusal::Unsupported => format!("RF Code does not support this Codex request and refused it: {kind}."),
        CodexRefusal::Limit => format!("Declined: too many Codex questions are open ({kind})."),
        CodexRefusal::NoTurn => format!("Declined: no Codex turn is running in this conversation ({kind})."),
        CodexRefusal::Contradiction => format!(
            "Codex offered choices that do not fit this request ({kind}). It was declined and the Codex connection \
             is marked incompatible."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_code_state::{CodexRequest, CodexResponse, CommandAsk, CommandDecision, McpAsk, RequestId, Unsupported};

    fn pending(thread: &str, ask: CodexAsk) -> CodexPending {
        CodexPending {
            request: CodexRequest {
                request_id: RequestId::Int(1),
                session_id: "s".into(),
                method: "m".into(),
                thread_id: Some(thread.into()),
                turn_id: Some("t".into()),
                item_id: Some("i".into()),
                ask,
            },
            received_ms: 0,
            opened: false,
        }
    }

    fn command(kind: CommandKind) -> CommandAsk {
        CommandAsk {
            kind,
            command: Some("git push --force origin main".into()),
            cwd: Some("/work".into()),
            reason: None,
            network: None,
            additional_permissions: None,
            offered: None,
            execpolicy: None,
            network_amendments: Vec::new(),
        }
    }

    #[test]
    fn c2_card_names_the_thread_and_the_queue() {
        let p = pending("thr_root", CodexAsk::Command(command(CommandKind::Command)));
        let card = card_of(&p, Some("thr_root"), 3);
        assert_eq!(card.thread, "Main task");
        assert_eq!(card.position.as_deref(), Some("1 of 3"));
        assert_eq!(card_of(&p, Some("thr_root"), 1).position, None);
        let child = pending("thr_child", CodexAsk::Command(command(CommandKind::Command)));
        assert_eq!(card_of(&child, Some("thr_root"), 1).thread, "Subtask thr_child");
        assert!(card.details.contains(&("Command", "git push --force origin main".into())), "shown in full");
    }

    #[test]
    fn c2_human_command_offers_one_time_choices_only() {
        let card = card_of(&pending("r", CodexAsk::Command(command(CommandKind::HumanCommand))), Some("r"), 1);
        let labels: Vec<_> = card.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Yes, proceed", "No, and tell Codex what to do differently"]);
        // A contradictory offer shows no choice (the state already refused it).
        let mut ask = command(CommandKind::HumanCommand);
        ask.offered = Some(vec![CommandDecision::Accept, CommandDecision::AcceptForSession]);
        assert!(card_of(&pending("r", CodexAsk::Command(ask)), Some("r"), 1).choices.is_empty());
    }

    #[test]
    fn c2_network_card_shows_the_full_host() {
        let mut ask = command(CommandKind::Command);
        ask.network = Some(("api.very-long-subdomain.example.co.uk".into(), "https".into()));
        let card = card_of(&pending("r", CodexAsk::Command(ask)), Some("r"), 1);
        assert_eq!(card.title, "Codex wants network access to api.very-long-subdomain.example.co.uk");
        assert!(card.details.contains(&("Host", "api.very-long-subdomain.example.co.uk".into())));
    }

    #[test]
    fn c2_url_card_shows_host_and_full_url_and_waits_for_open() {
        let link = "https://login.example.com/authorize?client_id=abc&redirect_uri=https%3A%2F%2Fx";
        let ask = CodexAsk::Mcp(McpAsk {
            server: "docs".into(),
            message: "Sign in".into(),
            mode: McpMode::Url { url: link.into(), host: "login.example.com".into() },
        });
        let mut p = pending("r", ask);
        let card = card_of(&p, Some("r"), 1);
        assert_eq!(card.url.as_deref(), Some(link));
        assert!(card.details.contains(&("Host", "login.example.com".into())));
        assert!(card.details.contains(&("Link", link.into())));
        let finished = |card: &CardText| card.choices.iter().find(|c| c.label == "I finished").unwrap().enabled;
        assert!(card.choices[0].opens_url);
        assert!(!finished(&card), "not before the link was opened");
        p.opened = true;
        assert!(finished(&card_of(&p, Some("r"), 1)));
    }

    #[test]
    fn c2_texts_are_fixed() {
        assert_eq!(
            STALL_TEXT,
            "Codex has shown no activity for 5 minutes. RF Code will stop this turn after 20 minutes without activity."
        );
        assert_eq!(SUBTASK_WAITING, "A Codex subtask may be waiting for an answer RF Code did not receive.");
        assert!(refused_text("command", &CodexRefusal::Timeout).starts_with("No answer in 60 seconds: declined"));
        assert!(!ANSWER_HINT.contains("declined"), "the card never says declined before 60 seconds");
        let unknown = refused_text("command", &CodexRefusal::UnknownSubtask { thread_id: Some("thr_x".into()) });
        assert!(unknown.contains("unknown subtask") && unknown.contains("thr_x") && unknown.contains("command"));
        let note = CodexNote {
            subtask: Some("c1".into()),
            item_id: None,
            title: "Codex reported an error".into(),
            body: "boom".into(),
            error: true,
        };
        assert_eq!(note_text(&note), "Subtask c1: Error: Codex reported an error\nboom");
        let unsupported = CodexAsk::Unsupported(Unsupported { what: "x".into(), refusal: CodexResponse::Unsupported });
        assert!(card_of(&pending("r", unsupported), Some("r"), 1).choices.is_empty());
    }
}
