//! G4-C2: what the Codex question card, the stall notice and the Codex transcript notes say.
//!
//! GPUI-free so the words, the thread labels and the enable rules are unit tested. The engine
//! decides (FORGE wire contract v1.1): its choices are shown in its order with its words, and a
//! choice is enabled only when [`CodexPending::allows`] it. No clock, no countdown.

use rf_code_state::{AppState, CloseReason, CodexAsk, CodexNote, CodexPending, CommandKind, McpMode};

/// Five silent minutes (contract v1.1 §5; the engine's `stall`).
pub const STALL_TEXT: &str =
    "Codex has shown no activity for 5 minutes. RF Code will stop this turn after 20 minutes without activity.";
/// Twenty silent minutes: the engine stopped the turn (`stallAbort`).
pub const SUBTASK_WAITING: &str = "A Codex subtask may be waiting for an answer RF Code did not receive.";
/// Output of a Codex turn RF Code could not match to a conversation (contract v1.1 §2).
pub const UNROUTED: &str = "Codex output that RF Code could not match to a conversation was not shown.";
/// Contract v1.1 §5: the card's fixed text, never a countdown.
pub const ANSWER_HINT: &str = "Answer within 60 seconds";
/// A form RF Code cannot fill in yet: its accept stays off.
pub const FORM_LATER: &str = "RF Code cannot fill in this form yet";

/// One choice on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceText {
    pub label: String,
    /// The engine's menu index; `None` for "Open link" (not an answer).
    pub index: Option<usize>,
    /// Off until its condition holds.
    pub enabled: bool,
    /// Why it is off, for the screen reader.
    pub why: Option<&'static str>,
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
    let root = state.codex_root_thread(pending.request.key.generation);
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
            // Only the engine's bound item (same thread, turn and item); never another card's diff.
            let changes = request.bound_item.as_ref().map(|item| item.body.clone());
            push("Changes", Some(&changes.unwrap_or_else(|| "No diff from Codex for this change".into())));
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
                McpMode::Approval => format!("MCP server {} asks for approval", m.server),
                McpMode::Url { url: link, host } => {
                    push("Host", Some(host));
                    push("Link", Some(link));
                    url = Some(link.clone());
                    format!("MCP server {} wants you to open a link", m.server)
                }
                McpMode::Form { fields } => {
                    let names: Vec<&str> = fields.iter().map(|f| f.title.as_deref().unwrap_or(&f.name)).collect();
                    push("Fields", Some(&names.join(", ")));
                    format!("MCP server {} asks you to fill in a form", m.server)
                }
            }
        }
        CodexAsk::UserInput(questions) => {
            for q in questions {
                push("Question", Some(&format!("{}: {}", q.header, q.question)));
            }
            "Codex asks you a question".into()
        }
        CodexAsk::Unsupported(what) => format!("RF Code does not support this Codex request: {what}"),
    };
    let mut choices = Vec::new();
    if url.is_some() {
        choices.push(ChoiceText {
            label: "Open link".into(),
            index: None,
            enabled: !pending.answering,
            why: None,
            opens_url: true,
        });
    }
    // An unreadable or unsupported question offers no answer of its own: only Close.
    if !matches!(ask, CodexAsk::Unsupported(_)) {
        for (index, choice) in request.choices.iter().enumerate() {
            let allowed = pending.allows(index, None);
            let why = if pending.answering {
                Some("Your answer was sent")
            } else if allowed {
                None
            } else if url.is_some() {
                Some("Open the link first")
            } else {
                Some(FORM_LATER)
            };
            choices.push(ChoiceText {
                label: choice.label.clone(),
                index: Some(index),
                enabled: why.is_none(),
                why,
                opens_url: false,
            });
        }
    }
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

/// The engine closed a question the user did not answer. Its own message when it sent one.
pub fn closed_text(kind: &str, reason: CloseReason, message: Option<&str>) -> String {
    let said = match (message, reason) {
        (Some(text), _) if !text.is_empty() => text.to_owned(),
        (_, CloseReason::Timeout) => "No answer in 60 seconds: declined".into(),
        (_, CloseReason::Unsupported) => "RF Code does not support this Codex request: declined".into(),
        (_, CloseReason::Limit) => "Too many Codex questions are open: declined".into(),
        (_, CloseReason::Transport) => "The answer could not be sent to Codex".into(),
        _ => "Codex closed this question".into(),
    };
    format!("{said} ({kind}).")
}

/// The engine could not write its answer to Codex.
pub fn undelivered_text(kind: &str) -> String {
    format!("RF Code could not deliver the answer to Codex ({kind}).")
}

/// A question from a subtask the engine does not know; it declined it.
pub fn unknown_subtask_text(method: &str, thread: Option<&str>) -> String {
    format!("Declined a request from an unknown subtask (thread {}, {method}).", thread.unwrap_or("not named"))
}

/// The engine refused the user's answer.
pub fn answer_failed_text(code: Option<&str>) -> String {
    match code {
        Some("codex_stale") => "This Codex question is no longer open.".into(),
        Some("codex_invalid_choice") => "Codex did not accept that choice.".into(),
        Some(code) => format!("The answer was not sent ({code})."),
        None => "The answer was not sent.".into(),
    }
}

/// An `error` event of the engine.
pub fn error_text(code: &str) -> String {
    format!("Codex connection error ({code}).")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_code_state::{CodexChoice, CodexKey, CodexRequest, CommandAsk, McpAsk, RequestId};

    fn choice(label: &str, action: Option<&str>) -> CodexChoice {
        CodexChoice { label: label.into(), response: "{}".into(), action: action.map(str::to_owned) }
    }

    fn pending(thread: &str, ask: CodexAsk, choices: Vec<CodexChoice>, form: bool) -> CodexPending {
        CodexPending {
            request: CodexRequest {
                native_params: Default::default(),
                key: CodexKey { generation: 1, id: RequestId::Int(1) },
                session_id: "s".into(),
                root_thread_id: Some("r".into()),
                method: "m".into(),
                thread_id: Some(thread.into()),
                turn_id: Some("t".into()),
                item_id: Some("i".into()),
                known_thread: true,
                choices,
                form,
                bound_item: None,
                deadline_ms: 60_000,
                ask,
            },
            opened: false,
            answering: false,
        }
    }

    fn command(kind: CommandKind) -> CodexAsk {
        CodexAsk::Command(CommandAsk {
            kind,
            command: Some("git push --force origin main".into()),
            cwd: Some("/work".into()),
            reason: None,
            network: None,
            additional_permissions: None,
        })
    }

    fn menu() -> Vec<CodexChoice> {
        vec![choice("Yes, proceed", None), choice("No, and tell Codex what to do differently", None)]
    }

    fn labels(card: &CardText) -> Vec<&str> {
        card.choices.iter().map(|c| c.label.as_str()).collect()
    }

    #[test]
    fn c2_card_names_the_thread_and_the_queue() {
        let p = pending("thr_root", command(CommandKind::Command), menu(), false);
        let card = card_of(&p, Some("thr_root"), 3);
        assert_eq!(card.thread, "Main task");
        assert_eq!(card.position.as_deref(), Some("1 of 3"));
        assert_eq!(card_of(&p, Some("thr_root"), 1).position, None);
        let child = pending("thr_child", command(CommandKind::Command), menu(), false);
        assert_eq!(card_of(&child, Some("thr_root"), 1).thread, "Subtask thr_child");
        assert!(card.details.contains(&("Command", "git push --force origin main".into())), "shown in full");
    }

    #[test]
    fn c2_card_shows_the_engine_menu_as_sent() {
        // The engine's words and order, nothing added or recalculated (contract v1.1 §9 c).
        let p = pending("r", command(CommandKind::HumanCommand), menu(), false);
        let card = card_of(&p, Some("r"), 1);
        assert_eq!(labels(&card), ["Yes, proceed", "No, and tell Codex what to do differently"]);
        assert_eq!(card.choices[1].index, Some(1));
        assert!(card.choices.iter().all(|c| c.enabled));
        let mut sent = p.clone();
        sent.answering = true;
        assert!(card_of(&sent, Some("r"), 1).choices.iter().all(|c| !c.enabled), "one answer per card");
        let none = pending("r", CodexAsk::Unsupported("item/tool/call".into()), menu(), false);
        assert!(card_of(&none, Some("r"), 1).choices.is_empty());
    }

    #[test]
    fn c2_network_card_shows_the_full_host() {
        let CodexAsk::Command(mut ask) = command(CommandKind::Command) else { unreachable!() };
        ask.network = Some(("api.very-long-subdomain.example.co.uk".into(), "https".into()));
        let card = card_of(&pending("r", CodexAsk::Command(ask), menu(), false), Some("r"), 1);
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
        let choices =
            vec![choice("Continue", Some("accept")), choice("Deny", Some("decline")), choice("Cancel", Some("cancel"))];
        let mut p = pending("r", ask, choices, false);
        let card = card_of(&p, Some("r"), 1);
        assert_eq!(card.url.as_deref(), Some(link));
        assert!(card.details.contains(&("Host", "login.example.com".into())));
        assert!(card.details.contains(&("Link", link.into())));
        assert!(card.choices[0].opens_url && card.choices[0].index.is_none());
        let accept = |card: &CardText| card.choices.iter().find(|c| c.label == "Continue").unwrap().enabled;
        assert!(!accept(&card), "not before the link was opened");
        assert!(card.choices.iter().find(|c| c.label == "Deny").unwrap().enabled);
        p.opened = true;
        assert!(accept(&card_of(&p, Some("r"), 1)));
    }

    #[test]
    fn c2_form_accept_stays_off_without_a_form() {
        let ask = CodexAsk::Mcp(McpAsk {
            server: "srv".into(),
            message: "Name?".into(),
            mode: McpMode::Form { fields: Vec::new() },
        });
        let choices =
            vec![choice("Submit", Some("accept")), choice("Deny", Some("decline")), choice("Cancel", Some("cancel"))];
        let card = card_of(&pending("r", ask, choices, true), Some("r"), 1);
        assert!(!card.choices[0].enabled && card.choices[0].why == Some(FORM_LATER));
        assert!(card.choices[1].enabled && card.choices[2].enabled);
    }

    #[test]
    fn c2_texts_are_fixed() {
        assert_eq!(
            STALL_TEXT,
            "Codex has shown no activity for 5 minutes. RF Code will stop this turn after 20 minutes without activity."
        );
        assert_eq!(SUBTASK_WAITING, "A Codex subtask may be waiting for an answer RF Code did not receive.");
        assert_eq!(ANSWER_HINT, "Answer within 60 seconds");
        assert_eq!(
            closed_text("command", CloseReason::Timeout, Some("No answer in 60 seconds: declined")),
            "No answer in 60 seconds: declined (command)."
        );
        assert!(closed_text("command", CloseReason::Timeout, None).starts_with("No answer in 60 seconds"));
        let unknown = unknown_subtask_text("item/commandExecution/requestApproval", Some("thr_x"));
        assert!(unknown.contains("unknown subtask") && unknown.contains("thr_x"));
        let note = CodexNote {
            subtask: Some("c1".into()),
            item_id: None,
            title: "Codex reported an error".into(),
            body: "boom".into(),
            error: true,
        };
        assert_eq!(note_text(&note), "Subtask c1: Error: Codex reported an error\nboom");
    }
}
