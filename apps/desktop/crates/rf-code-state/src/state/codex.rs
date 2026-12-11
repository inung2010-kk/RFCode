//! G4-C2 in the reducer: Codex questions per turn, their 60-second deadline, the turn stall
//! watchdog, subtask routing and the v6 consent (amendment r8.3, contract v8.3).
//!
//! Rules:
//! - A question belongs to the conversation whose session it names and to the thread that asked.
//!   It is shown only when that thread is the turn's own thread or a subtask seen in its stream.
//!   Anything else (unknown subtask, no Codex turn, a cancelling turn, the queue full, a request
//!   RF Code does not support) is shown as a notice and refused at once, never allowed and never
//!   moved to another thread.
//! - Each question is answered at most once per engine run. A replay of an open or answered id is
//!   ignored: no second card, no new deadline. `serverRequest/resolved` closes a card without an
//!   answer.
//! - 60 seconds after a question arrived (time in the queue included) it is declined with "No
//!   answer in 60 seconds: declined".
//! - The watchdog measures one silent interval: from the turn's start or the last event of the
//!   turn's thread or a known subtask. Open questions suspend it and hold it at zero; the last one
//!   closing starts it again from zero. Outgoing calls and the app's own ticks are not activity.
//!   At 5 minutes the Stop notice shows; at 20 minutes RF Code stops the turn.
//! - Time is the app's monotonic clock, given by [`Input::Tick`](crate::Input::Tick).

use std::collections::{HashMap, HashSet};

use super::{AppState, Command, Message, Notice};
use crate::codex::{
    ANSWER_TIMEOUT_MS, CodexAsk, CodexConsent, CodexEvent, CodexEventKind, CodexItem, CodexItemKind, CodexNote,
    CodexRequest, CodexResponse, McpMode, PENDING_MAX, STALL_ABORT_MS, STALL_NOTICE_MS,
};
use crate::connection::{ExecutionPolicy, KindCapability, Provider};
use crate::ids::{ConvId, RequestId};

/// A question on its way to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexPending {
    pub request: CodexRequest,
    /// The app clock when it arrived; the 60 seconds count from here.
    pub received_ms: u64,
    /// "Open link" was clicked (URL mode): only then may "I finished" accept.
    pub opened: bool,
}

/// The Codex half of a running turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexTurn {
    /// Open questions, oldest first; the card shows the first.
    pub queue: Vec<CodexPending>,
    /// Start of the current silent interval (app clock).
    pub quiet_from_ms: u64,
    /// Five minutes without activity: the Stop notice shows.
    pub stalled: bool,
    /// Assistant items whose text came as deltas (their completed text is not added again).
    streamed: HashSet<String>,
}

impl CodexTurn {
    pub(super) fn new(now_ms: u64) -> Self {
        Self { queue: Vec::new(), quiet_from_ms: now_ms, stalled: false, streamed: HashSet::new() }
    }
}

/// Why RF Code refused a question by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexRefusal {
    /// No answer in 60 seconds.
    Timeout,
    /// The asking thread is not this turn's or a known subtask's.
    UnknownSubtask { thread_id: Option<String> },
    /// RF Code does not support this request.
    Unsupported,
    /// More than [`PENDING_MAX`] open questions.
    Limit,
    /// No Codex turn runs in that conversation (ended, stopping, or never started).
    NoTurn,
    /// Codex offered a choice that contradicts the request: the connection is incompatible.
    Contradiction,
}

/// The engine's threads for one session.
#[derive(Clone, Debug, Default)]
pub(crate) struct Threads {
    root: String,
    children: HashSet<String>,
}

impl Threads {
    fn knows(&self, thread: &str) -> bool {
        thread == self.root || self.children.contains(thread)
    }
}

pub(crate) type ThreadBook = HashMap<String, Threads>;

/// r8.3: Codex sends only with `canChat`, policy `codex_passthrough` and the current v6 consent.
pub(super) fn codex_chat_allowed(capability: &KindCapability, consent: &CodexConsent) -> Result<(), bool> {
    if !capability.can_chat || capability.policy != ExecutionPolicy::CodexPassthrough {
        return Err(false);
    }
    match consent {
        _ if consent.accepted() => Ok(()),
        // Asking, or the screen can ask: Settings shows the consent.
        CodexConsent::Unknown | CodexConsent::Required(_) => Err(true),
        // An older or unknown tuple, or the request failed: nothing to accept.
        CodexConsent::Accepted(_) | CodexConsent::Incompatible | CodexConsent::Failed => Err(false),
    }
}

impl AppState {
    // ── what the view reads ─────────────────────────────────────────────────────────────────

    /// The question the active conversation shows now (the oldest open one).
    pub fn codex_pending(&self) -> Option<&CodexPending> {
        self.turn()?.codex.as_ref()?.queue.first()
    }

    /// Open questions of the active conversation's turn.
    pub fn codex_queue_len(&self) -> usize {
        self.turn().and_then(|t| t.codex.as_ref()).map_or(0, |c| c.queue.len())
    }

    /// The active conversation's Codex turn passed five silent minutes.
    pub fn codex_stalled(&self) -> bool {
        self.turn().is_some_and(|t| !t.cancelling && t.codex.as_ref().is_some_and(|c| c.stalled))
    }

    /// Some Codex turn runs: the app keeps its clock ticking.
    pub fn codex_running(&self) -> bool {
        self.conversations.iter().any(|c| c.turn.as_ref().is_some_and(|t| t.codex.is_some() && !t.cancelling))
    }

    /// The turn's own thread for a session (the engine names it with every event).
    pub fn codex_root_thread(&self, session_id: &str) -> Option<&str> {
        self.threads.get(session_id).map(|t| t.root.as_str())
    }

    /// This engine's Codex consent.
    pub fn codex_consent(&self) -> &CodexConsent {
        &self.conn.consent
    }

    /// The app clock as last ticked.
    pub fn clock_ms(&self) -> u64 {
        self.clock_ms
    }

    // ── inputs ──────────────────────────────────────────────────────────────────────────────

    /// A new turn is a Codex turn when the active connection is Codex.
    pub(super) fn new_codex_turn(&self) -> Option<CodexTurn> {
        let capability = self.active_capability()?;
        (Provider::from_wire(&capability.kind) == Some(Provider::Codex)).then(|| CodexTurn::new(self.clock_ms))
    }

    /// The app's monotonic clock moved: deadlines, then the watchdog.
    pub(super) fn tick(&mut self, now_ms: u64, out: &mut Vec<Command>) {
        // The clock never goes back.
        self.clock_ms = self.clock_ms.max(now_ms);
        let now = self.clock_ms;
        let ids: Vec<ConvId> = self.conversations.iter().map(|c| c.id).collect();
        for id in ids {
            let Some(codex) = self.codex_turn_mut(id) else { continue };
            let (expired, open): (Vec<_>, Vec<_>) = std::mem::take(&mut codex.queue)
                .into_iter()
                .partition(|p| now.saturating_sub(p.received_ms) >= ANSWER_TIMEOUT_MS);
            codex.queue = open;
            if !codex.queue.is_empty() {
                // Waiting for the user is not silence.
                codex.quiet_from_ms = now;
                codex.stalled = false;
            } else if !expired.is_empty() {
                codex.quiet_from_ms = now;
            }
            let silent = now.saturating_sub(codex.quiet_from_ms);
            let waiting = !codex.queue.is_empty();
            if !waiting {
                codex.stalled = silent >= STALL_NOTICE_MS;
            }
            for pending in expired {
                self.refuse_codex(id, pending.request, CodexRefusal::Timeout, out);
            }
            if !waiting && silent >= STALL_ABORT_MS {
                self.stop_turn(id, out);
                if let Some(codex) = self.codex_turn_mut_any(id) {
                    codex.stalled = false;
                }
                self.notice(id, Notice::CodexSubtaskWaiting);
            }
        }
    }

    /// The user chose `choice` (an index into [`CodexAsk::choices`]) or closed the card (`None`).
    pub(super) fn resolve_codex(&mut self, request_id: &RequestId, choice: Option<usize>, out: &mut Vec<Command>) {
        if !self.live {
            return;
        }
        let Some((id, ix)) = self.codex_owner(request_id) else { return };
        let clock = self.clock_ms;
        let Some(codex) = self.codex_turn_mut(id) else { return };
        let pending = &codex.queue[ix];
        let response = match choice {
            None => pending.request.ask.refusal(),
            Some(i) => {
                let Ok(choices) = pending.request.ask.choices() else { return };
                let Some(chosen) = choices.get(i) else { return };
                if chosen.opens_url || (chosen.after_open && !pending.opened) {
                    return;
                }
                chosen.response.clone()
            }
        };
        let pending = codex.queue.remove(ix);
        if codex.queue.is_empty() {
            codex.quiet_from_ms = clock;
        }
        self.answer_codex(pending.request.request_id, response, out);
    }

    /// "Open link" was clicked for this URL question (the app opened it).
    pub(super) fn codex_url_opened(&mut self, request_id: &RequestId) {
        let Some((id, ix)) = self.codex_owner(request_id) else { return };
        if let Some(pending) = self.codex_turn_mut(id).map(|c| &mut c.queue[ix])
            && matches!(&pending.request.ask, CodexAsk::Mcp(ask) if matches!(ask.mode, McpMode::Url { .. }))
        {
            pending.opened = true;
        }
    }

    /// Continue (`true`) or Withdraw (`false`) on the consent screen. "Keep disabled" sends
    /// nothing. A withdrawal turns Codex Send off at once and stops its turns.
    pub(super) fn codex_consent_input(&mut self, accept: bool, out: &mut Vec<Command>) {
        if !self.can_change_connection() || self.conn.incompatible || self.conn.consent_busy() {
            return;
        }
        let tuple = match (&self.conn.consent, accept) {
            (CodexConsent::Required(tuple), true) if tuple.is_current() => tuple.clone(),
            (CodexConsent::Accepted(tuple), false) => tuple.clone(),
            _ => return,
        };
        let op = self.alloc_op();
        out.push(Command::CodexConsentSet { generation: self.generation, op, tuple: tuple.clone(), accepted: accept });
        self.conn.ops.insert(op, super::connect::ConnOp::ConsentSet);
        if !accept {
            self.conn.consent = CodexConsent::Required(tuple);
            self.stop_codex_turns(out);
        }
    }

    /// Every Codex turn ends: its questions are declined, the engine is told to cancel.
    pub(super) fn stop_codex_turns(&mut self, out: &mut Vec<Command>) {
        let ids: Vec<ConvId> = self
            .conversations
            .iter()
            .filter(|c| c.turn.as_ref().is_some_and(|t| t.codex.is_some()))
            .map(|c| c.id)
            .collect();
        for id in ids {
            self.stop_turn(id, out);
        }
    }

    // ── engine ──────────────────────────────────────────────────────────────────────────────

    pub(super) fn codex_event(&mut self, event: CodexEvent, out: &mut Vec<Command>) {
        let CodexEvent { session_id, root_thread_id, kind } = event;
        let threads = self.threads.entry(session_id.clone()).or_default();
        if threads.root != root_thread_id {
            // Another thread for this session: nothing known of the old one carries over.
            threads.root = root_thread_id;
            threads.children.clear();
        }
        match kind {
            CodexEventKind::Request(request) => self.codex_request(*request, out),
            CodexEventKind::ThreadStarted { thread_id, parent } => {
                if let Some(parent) = parent.filter(|p| self.knows(&session_id, p)) {
                    self.add_children(&session_id, std::slice::from_ref(&thread_id));
                    self.activity(&session_id, Some(&parent));
                }
            }
            CodexEventKind::AgentDelta { thread_id, item_id, delta } => {
                self.activity(&session_id, Some(&thread_id));
                if self.codex_root_thread(&session_id) == Some(thread_id.as_str()) {
                    self.agent_text(&session_id, Some(item_id), &delta);
                }
            }
            CodexEventKind::Item { thread_id, item } => {
                if self.knows(&session_id, &thread_id) {
                    self.add_children(&session_id, &item.children);
                }
                self.activity(&session_id, Some(&thread_id));
                self.show_item(&session_id, &thread_id, item);
            }
            CodexEventKind::Resolved { thread_id, request_id } => {
                self.activity(&session_id, thread_id.as_deref());
                if let Some((id, ix)) = self.codex_owner(&request_id) {
                    let clock = self.clock_ms;
                    if let Some(codex) = self.codex_turn_mut(id) {
                        codex.queue.remove(ix);
                        if codex.queue.is_empty() {
                            codex.quiet_from_ms = clock;
                        }
                    }
                    // Codex closed it: no answer goes out, and a late click sends nothing.
                    self.answered.insert(request_id);
                }
            }
            CodexEventKind::Activity { thread_id } => self.activity(&session_id, thread_id.as_deref()),
            CodexEventKind::Unreadable { method, thread_id } => {
                self.activity(&session_id, thread_id.as_deref());
                let subtask = self.subtask_of(&session_id, thread_id.as_deref());
                let note = CodexNote {
                    subtask,
                    item_id: None,
                    title: "Codex sent something RF Code cannot show".into(),
                    body: method,
                    error: true,
                };
                self.codex_note(&session_id, note);
            }
        }
    }

    fn codex_request(&mut self, request: CodexRequest, out: &mut Vec<Command>) {
        // A replay of an open or answered id: one card, one answer, the first deadline.
        if self.answered.contains(&request.request_id) || self.codex_owner(&request.request_id).is_some() {
            return;
        }
        let ready = self.live && matches!(self.phase, super::EnginePhase::Ready);
        let owner =
            self.conversations.iter().find(|c| c.session_id() == Some(request.session_id.as_str())).map(|c| c.id);
        let running = owner
            .and_then(|id| self.conversation(id))
            .and_then(|c| c.turn.as_ref())
            .is_some_and(|t| !t.cancelling && t.codex.is_some());
        let Some(id) = owner.filter(|_| ready && running) else {
            match owner {
                Some(id) => self.refuse_codex(id, request, CodexRefusal::NoTurn, out),
                None => {
                    let refusal = request.ask.refusal();
                    self.answer_codex(request.request_id, refusal, out);
                }
            }
            return;
        };
        let known = request.thread_id.as_deref().is_some_and(|t| self.knows(&request.session_id, t));
        if !known {
            let thread_id = request.thread_id.clone();
            self.refuse_codex(id, request, CodexRefusal::UnknownSubtask { thread_id }, out);
            return;
        }
        // An asking thread is active.
        self.activity(&request.session_id.clone(), request.thread_id.clone().as_deref());
        if matches!(request.ask, CodexAsk::Unsupported(_)) {
            self.refuse_codex(id, request, CodexRefusal::Unsupported, out);
            return;
        }
        if request.ask.choices().is_err() {
            let mut request = request;
            request.ask = CodexAsk::Unsupported(crate::codex::Unsupported {
                what: request.ask.kind_name(),
                refusal: CodexResponse::Unsupported,
            });
            self.refuse_codex(id, request, CodexRefusal::Contradiction, out);
            self.connection_incompatible(out);
            return;
        }
        let clock = self.clock_ms;
        let Some(codex) = self.codex_turn_mut(id) else { return };
        if codex.queue.len() >= PENDING_MAX {
            self.refuse_codex(id, request, CodexRefusal::Limit, out);
            return;
        }
        codex.queue.push(CodexPending { request, received_ms: clock, opened: false });
        codex.quiet_from_ms = clock;
        codex.stalled = false;
    }

    /// Refuse a question RF Code did not show to the end, and say so in its conversation.
    fn refuse_codex(&mut self, id: ConvId, request: CodexRequest, why: CodexRefusal, out: &mut Vec<Command>) {
        let kind = request.ask.kind_name();
        let refusal = request.ask.refusal();
        self.answer_codex(request.request_id, refusal, out);
        self.notice(id, Notice::CodexRefused { kind, why });
    }

    /// Every open question of this conversation's turn is declined (turn end, stop, close).
    pub(super) fn refuse_codex_queue(&mut self, id: ConvId, out: &mut Vec<Command>) {
        let Some(codex) = self.codex_turn_mut_any(id) else { return };
        let queue = std::mem::take(&mut codex.queue);
        for pending in queue {
            let refusal = pending.request.ask.refusal();
            self.answer_codex(pending.request.request_id, refusal, out);
        }
    }

    pub(super) fn answer_codex(&mut self, request_id: RequestId, response: CodexResponse, out: &mut Vec<Command>) {
        if !self.live || !self.answered.insert(request_id.clone()) {
            return;
        }
        out.push(Command::RespondCodex { generation: self.generation, request_id, response });
    }

    // ── helpers ─────────────────────────────────────────────────────────────────────────────

    fn knows(&self, session_id: &str, thread: &str) -> bool {
        self.threads.get(session_id).is_some_and(|t| t.knows(thread))
    }

    fn add_children(&mut self, session_id: &str, children: &[String]) {
        if let Some(threads) = self.threads.get_mut(session_id) {
            for child in children {
                if *child != threads.root {
                    threads.children.insert(child.clone());
                }
            }
        }
    }

    fn subtask_of(&self, session_id: &str, thread: Option<&str>) -> Option<String> {
        match thread {
            Some(t) if self.codex_root_thread(session_id) == Some(t) => None,
            Some(t) => Some(t.to_owned()),
            None => None,
        }
    }

    /// An event of the turn's thread or a known subtask: the silent interval starts again.
    fn activity(&mut self, session_id: &str, thread: Option<&str>) {
        if !thread.is_some_and(|t| self.knows(session_id, t)) {
            return;
        }
        let clock = self.clock_ms;
        let Some(c) = self.conversations.iter_mut().find(|c| c.session_id() == Some(session_id)) else { return };
        if let Some(codex) = c.turn.as_mut().filter(|t| !t.cancelling).and_then(|t| t.codex.as_mut()) {
            codex.quiet_from_ms = clock;
            codex.stalled = false;
        }
    }

    /// The running, not cancelling Codex turn of a conversation.
    fn codex_turn_mut(&mut self, id: ConvId) -> Option<&mut CodexTurn> {
        self.conv_mut(id)?.turn.as_mut().filter(|t| !t.cancelling)?.codex.as_mut()
    }

    fn codex_turn_mut_any(&mut self, id: ConvId) -> Option<&mut CodexTurn> {
        self.conv_mut(id)?.turn.as_mut()?.codex.as_mut()
    }

    /// The conversation and queue index of an open question.
    fn codex_owner(&self, request_id: &RequestId) -> Option<(ConvId, usize)> {
        self.conversations.iter().find_map(|c| {
            let codex = c.turn.as_ref()?.codex.as_ref()?;
            codex.queue.iter().position(|p| &p.request.request_id == request_id).map(|ix| (c.id, ix))
        })
    }

    /// The Codex turn of the conversation with this session, if it may still show things.
    fn codex_conv(&mut self, session_id: &str) -> Option<&mut super::Conversation> {
        self.conversations.iter_mut().find(|c| {
            c.session_id() == Some(session_id) && c.turn.as_ref().is_some_and(|t| t.codex.is_some() && !t.cancelling)
        })
    }

    /// The assistant's text of the turn's own thread.
    fn agent_text(&mut self, session_id: &str, streamed: Option<String>, text: &str) {
        let Some(c) = self.codex_conv(session_id) else { return };
        let Some(turn) = c.turn.as_mut() else { return };
        let number = turn.number;
        if let (Some(item), Some(codex)) = (streamed, turn.codex.as_mut()) {
            codex.streamed.insert(item);
        }
        match c.messages.last_mut() {
            Some(Message::Agent { turn, text: so_far }) if *turn == number => so_far.push_str(text),
            _ => c.messages.push(Message::Agent { turn: number, text: text.to_owned() }),
        }
        c.dirty = true;
    }

    fn show_item(&mut self, session_id: &str, thread_id: &str, item: CodexItem) {
        let root = self.codex_root_thread(session_id) == Some(thread_id);
        let subtask = (!root).then(|| thread_id.to_owned());
        match item.kind {
            CodexItemKind::UserMessage => {}
            CodexItemKind::AgentMessage(text) if root => {
                let streamed = self
                    .codex_conv(session_id)
                    .and_then(|c| c.turn.as_ref())
                    .and_then(|t| t.codex.as_ref())
                    .is_some_and(|c| c.streamed.contains(&item.id));
                if !streamed && !text.is_empty() {
                    self.agent_text(session_id, None, &text);
                }
            }
            CodexItemKind::AgentMessage(text) => {
                if !text.is_empty() {
                    let note =
                        CodexNote { subtask, item_id: Some(item.id), title: item.title, body: text, error: item.error };
                    self.codex_note(session_id, note);
                }
            }
            CodexItemKind::Shown => {
                let note = CodexNote {
                    subtask,
                    item_id: Some(item.id),
                    title: item.title,
                    body: item.body,
                    error: item.error,
                };
                self.codex_note(session_id, note);
            }
        }
    }

    /// Add a note, or replace the note of the same item and thread in place.
    fn codex_note(&mut self, session_id: &str, note: CodexNote) {
        let Some(c) = self.codex_conv(session_id) else { return };
        if note.item_id.is_some()
            && let Some(slot) = c.messages.iter_mut().rev().take(256).find_map(|m| match m {
                Message::Notice(Notice::Codex(old)) if old.item_id == note.item_id && old.subtask == note.subtask => {
                    Some(old)
                }
                _ => None,
            })
        {
            *slot = note;
            return;
        }
        c.messages.push(Message::Notice(Notice::Codex(note)));
    }
}
