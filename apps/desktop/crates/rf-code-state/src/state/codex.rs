//! G4-C2 in the reducer (FORGE wire contract v1.1): Codex questions per turn, their closing,
//! the engine's watchdog notices, and the v6 consent.
//!
//! Rules:
//! - The engine owns every decision: the menu, the answer, the 60 seconds, the 5 and 20 minutes,
//!   every decline. The reducer has no clock and never answers by itself. It sends only the
//!   user's index (and form fields) or a dismiss, once per card, for the card's [`CodexKey`].
//! - One C2 generation belongs to exactly one RF conversation (contract v1.1 §2). It is bound by
//!   the adapter's registry ([`CodexEventKind::Bound`]) or by the `sessionId` of its first
//!   request, never guessed, and never changes: another session is a protocol violation. Output
//!   of an unbound generation goes to no conversation: a little of it is held until the binding
//!   comes; the rest, and what a discard drops, is only a notice.
//! - A card closes only on the engine's `closed`. The first reason and message stay; a later
//!   `transport` close only updates the delivery. A closed card never comes back.
//! - The Stop notice shows on `stall` and goes only on `stallCleared`. On `stallAbort` the engine
//!   stops the turn itself; the reducer only says so.
//! - A discarded generation's cards go, and nothing of it counts again. Only its own
//!   conversation's Stop notice goes.
//! - `authExpired` counts only for a bound generation whose conversation still runs its turn.

use std::collections::{HashMap, HashSet};

use super::{AppState, Command, Message, Notice};
use crate::codex::{
    CloseReason, CodexAsk, CodexConsent, CodexEvent, CodexEventKind, CodexFields, CodexItem, CodexItemKind, CodexKey,
    CodexNote, CodexRequest, Delivery, McpMode, StallCode,
};
use crate::connection::{ExecutionPolicy, KindCapability, Provider};
use crate::ids::{ConvId, OpId};
use crate::input::{ReplyBody, ReplyError};

/// A question on its way to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexPending {
    pub request: CodexRequest,
    /// "Open link" was clicked (URL mode): only then may the accept be chosen.
    pub opened: bool,
    /// The user's choice or dismiss was sent; the card waits for the engine's `closed`.
    pub answering: bool,
}

impl CodexPending {
    /// What the user may send for `index` with `fields`. The view uses it to enable choices.
    pub fn allows(&self, index: usize, fields: Option<&CodexFields>) -> bool {
        let request = &self.request;
        if let CodexAsk::Unsupported(_) = request.ask {
            // Nothing to choose: Close only, and the engine declines.
            return false;
        }
        if let CodexAsk::UserInput(_) = request.ask {
            // Contract v1.1: Submit is index 0 with the answers; anything else is refused.
            return index == 0 && matches!(fields, Some(CodexFields::Answers(_)));
        }
        let Some(choice) = request.choices.get(index) else { return false };
        let accept = choice.action.as_deref() == Some("accept");
        if request.form && accept {
            return matches!(fields, Some(CodexFields::Content(_)));
        }
        if fields.is_some() {
            return false;
        }
        let url = matches!(&request.ask, CodexAsk::Mcp(ask) if matches!(ask.mode, McpMode::Url { .. }));
        !(url && accept && !self.opened)
    }
}

/// The Codex half of a running turn.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CodexTurn {
    /// Open questions, oldest first; the card shows the first.
    pub queue: Vec<CodexPending>,
    /// The engine's five-minute notice is on.
    pub stalled: bool,
    /// Assistant items whose text came as deltas (their completed text is not added again).
    streamed: HashSet<String>,
    /// The C2 generation bound to this conversation while this turn ran (GUARD N-4). Only its
    /// output counts for the turn; a stopped earlier generation's late output is dropped.
    generation: Option<u64>,
    /// GUARD M-1 (ATLAS: retired, not a floor): generations already seen unbound when this turn
    /// began. They belong to an earlier turn (stopped or ended), so they never claim this one,
    /// however late they bind. Generation numbers need not grow. Kept per turn, so a stop here
    /// never retires the generation another conversation's running turn still waits for.
    retired: HashSet<u64>,
}

/// Events held per unbound generation, and unbound generations held at once.
const HELD_EVENTS: usize = 64;
const HELD_GENERATIONS: usize = 16;
/// Bytes of text held for all unbound generations together.
const HELD_BYTES: usize = 256 * 1024;

/// About how much text a held event keeps.
fn held_bytes(kind: &CodexEventKind) -> usize {
    64 + match kind {
        CodexEventKind::AgentDelta { thread_id, item_id, delta } => thread_id.len() + item_id.len() + delta.len(),
        CodexEventKind::Item { thread_id, item } => {
            let text = match &item.kind {
                CodexItemKind::AgentMessage(text) => text.len(),
                CodexItemKind::CommandReads(reads) => reads
                    .iter()
                    .map(|r| {
                        std::mem::size_of::<crate::CommandRead>()
                            + r.command.len()
                            + r.name.len()
                            + r.path.as_ref().map_or(0, String::len)
                    })
                    .sum(),
                _ => 0,
            };
            thread_id.len() + item.id.len() + item.title.len() + item.body.len() + text
        }
        CodexEventKind::Unreadable { method, thread_id } => method.len() + thread_id.as_ref().map_or(0, String::len),
        CodexEventKind::Notice { message, .. } | CodexEventKind::AuthExpired { message } => message.len(),
        CodexEventKind::Error { code } => code.len(),
        _ => 0,
    }
}

/// What the reducer knows of the engine's C2 generations in this engine run.
#[derive(Debug, Default)]
pub(crate) struct CodexBook {
    /// C2 generation → its RF conversation's session (contract v1.1 §2 registry).
    sessions: HashMap<u64, String>,
    /// Output of generations not bound yet, oldest first; replayed when bound.
    held: HashMap<u64, Vec<CodexEventKind>>,
    /// Bytes in `held` ([`held_bytes`]).
    held_bytes: usize,
    /// Unbound generations that already lost output (one notice each).
    spilled: HashSet<u64>,
    /// C2 generation → the turn's root thread.
    roots: HashMap<u64, String>,
    /// Discarded generations: nothing of them counts again.
    dead: HashSet<u64>,
    /// Every question received, with its name for notices.
    asked: HashMap<CodexKey, String>,
    /// Closed questions and how far their answer got.
    closed: HashMap<CodexKey, Delivery>,
    /// Respond and dismiss requests in flight.
    pub(super) ops: HashMap<OpId, CodexKey>,
}

impl CodexBook {
    /// The held output of `generation`, no longer counted.
    fn take_held(&mut self, generation: u64) -> Vec<CodexEventKind> {
        let held = self.held.remove(&generation).unwrap_or_default();
        self.held_bytes -= held.iter().map(held_bytes).sum::<usize>();
        held
    }

    /// Generations seen so far (held, spilled, or with a root thread). Only unbound ones matter:
    /// a generation claims only when it first binds, so a bound or discarded one never claims again.
    fn unbound_seen(&self) -> HashSet<u64> {
        self.held.keys().chain(self.spilled.iter()).chain(self.roots.keys()).copied().collect()
    }
}

/// r8.3: Codex sends only with `canChat`, policy `codex_passthrough` and the current v6 consent.
pub(super) fn codex_chat_allowed(capability: &KindCapability, consent: &CodexConsent) -> Result<(), bool> {
    if !capability.can_chat || capability.policy != ExecutionPolicy::CodexPassthrough {
        return Err(false);
    }
    match consent {
        _ if consent.accepted() => Ok(()),
        // Asking, or the screen can ask: Settings shows the consent.
        CodexConsent::Unknown | CodexConsent::Required(_) => Err(true),
        // An older or unknown tuple, no supported version, or the request failed: nothing to
        // accept.
        CodexConsent::Accepted(_) | CodexConsent::Incompatible | CodexConsent::Unsupported | CodexConsent::Failed => {
            Err(false)
        }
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

    /// The engine said the active conversation's Codex turn passed five silent minutes.
    pub fn codex_stalled(&self) -> bool {
        self.turn().is_some_and(|t| !t.cancelling && t.codex.as_ref().is_some_and(|c| c.stalled))
    }

    /// This engine's Codex consent.
    pub fn codex_consent(&self) -> &CodexConsent {
        &self.conn.consent
    }

    /// The root thread of a C2 generation, once the engine reported its `thread/start`.
    pub fn codex_root_thread(&self, generation: u64) -> Option<&str> {
        self.codex.roots.get(&generation).map(String::as_str)
    }

    // ── inputs ──────────────────────────────────────────────────────────────────────────────

    /// A new turn is a Codex turn when the active connection is Codex.
    pub(super) fn new_codex_turn(&self) -> Option<CodexTurn> {
        let capability = self.active_capability()?;
        (Provider::from_wire(&capability.kind) == Some(Provider::Codex))
            .then(|| CodexTurn { retired: self.codex.unbound_seen(), ..CodexTurn::default() })
    }

    /// The user chose `index` of the card's menu (with `fields` for a form). Sent once; the card
    /// stays until the engine closes it.
    pub(super) fn resolve_codex(
        &mut self,
        key: &CodexKey,
        index: usize,
        fields: Option<CodexFields>,
        out: &mut Vec<Command>,
    ) {
        if !self.live || self.codex.dead.contains(&key.generation) {
            return;
        }
        let Some(pending) = self.codex_card_mut(key) else { return };
        if pending.answering || !pending.allows(index, fields.as_ref()) {
            return;
        }
        pending.answering = true;
        let op = self.alloc_op();
        out.push(Command::CodexRespond { generation: self.generation, op, key: key.clone(), index, fields });
        self.codex.ops.insert(op, key.clone());
    }

    /// The card was closed (close button, Escape): the engine declines.
    pub(super) fn dismiss_codex(&mut self, key: &CodexKey, out: &mut Vec<Command>) {
        if !self.live || self.codex.dead.contains(&key.generation) {
            return;
        }
        let Some(pending) = self.codex_card_mut(key) else { return };
        if pending.answering {
            return;
        }
        pending.answering = true;
        let op = self.alloc_op();
        out.push(Command::CodexDismiss { generation: self.generation, op, key: key.clone() });
        self.codex.ops.insert(op, key.clone());
    }

    /// "Open link" was clicked for this URL question (the app opened it).
    pub(super) fn codex_url_opened(&mut self, key: &CodexKey) {
        if let Some(pending) = self.codex_card_mut(key)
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
            (CodexConsent::Required(tuple), true) if tuple.is_current(self.codex_schema.as_deref()) => tuple.clone(),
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

    /// Every Codex turn is asked to stop (the engine declines its questions).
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
        let CodexEvent { generation, kind } = event;
        if self.codex.dead.contains(&generation) {
            // A discarded generation: its deltas, closes and answers are dropped.
            return;
        }
        let routed = matches!(
            kind,
            CodexEventKind::AgentDelta { .. }
                | CodexEventKind::Item { .. }
                | CodexEventKind::Unreadable { .. }
                | CodexEventKind::Notice { .. }
                | CodexEventKind::AuthExpired { .. }
        ) || matches!(&kind, CodexEventKind::Error { code } if code != "codex_protocol_incompatible");
        if routed && !self.codex.sessions.contains_key(&generation) {
            // v1.1 §2: no registry entry, no conversation. Never guessed.
            self.codex_hold(generation, kind);
            return;
        }
        match kind {
            CodexEventKind::Bound { session_id } => self.codex_bind(generation, session_id, out),
            CodexEventKind::Request(request) => self.codex_request(generation, *request, out),
            CodexEventKind::Closed { key, reason, message, delivery } => {
                self.codex_closed(key, reason, message, delivery);
            }
            CodexEventKind::RootThread { thread_id } => {
                self.codex.roots.insert(generation, thread_id);
            }
            CodexEventKind::AgentDelta { thread_id, item_id, delta } => {
                if self.is_root(generation, &thread_id)
                    && let Some(id) = self.codex_owner(generation)
                {
                    self.agent_text(id, Some(item_id), &delta);
                }
            }
            CodexEventKind::Item { thread_id, item } => {
                if let Some(id) = self.codex_owner(generation) {
                    let root = self.is_root(generation, &thread_id);
                    self.show_item(id, root, &thread_id, item);
                }
            }
            // Activity is not the watchdog's business here: only `stallCleared` clears it.
            CodexEventKind::Activity { .. } => {}
            CodexEventKind::Unreadable { method, thread_id } => {
                if let Some(id) = self.codex_owner(generation) {
                    let subtask = thread_id.filter(|t| !self.is_root(generation, t));
                    let note = CodexNote {
                        subtask,
                        item_id: None,
                        title: "Codex sent something RF Code cannot show".into(),
                        body: method,
                        error: true,
                    };
                    self.codex_note(id, note);
                }
            }
            CodexEventKind::Notice { code, message: _ } => {
                let Some(id) = self.codex_owner(generation) else { return };
                let Some(codex) = self.codex_turn_mut(id) else { return };
                match code {
                    StallCode::Stall => codex.stalled = true,
                    StallCode::StallCleared => codex.stalled = false,
                    StallCode::StallAbort => {
                        // The engine stops the turn and cleans up; RF Code sends nothing.
                        codex.stalled = false;
                        self.notice(id, Notice::CodexSubtaskWaiting);
                    }
                }
            }
            CodexEventKind::Error { code } => {
                if code == "codex_protocol_incompatible" {
                    self.connection_incompatible(out);
                } else if let Some(id) = self.codex_owner(generation) {
                    self.notice(id, Notice::CodexError { code });
                }
            }
            CodexEventKind::AuthExpired { message: _ } => {
                // Contract §7: only the current generation, the one its conversation still runs.
                if let Some(id) = self.codex_owner(generation)
                    && self.codex_turn_mut(id).is_some()
                {
                    self.codex_auth_expired();
                }
            }
            CodexEventKind::Discarded => {
                let owner = self.codex_owner(generation);
                self.codex.dead.insert(generation);
                self.codex.spilled.remove(&generation);
                if !self.codex.take_held(generation).is_empty() {
                    self.unrouted();
                }
                for c in &mut self.conversations {
                    if let Some(codex) = c.turn.as_mut().and_then(|t| t.codex.as_mut()) {
                        codex.queue.retain(|p| p.request.key.generation != generation);
                    }
                }
                // Only this generation's conversation loses its Stop notice.
                if let Some(id) = owner
                    && let Some(codex) = self.codex_turn_mut(id)
                {
                    codex.stalled = false;
                }
            }
        }
    }

    /// v1.1 §2: the registry binds `generation` to `session_id` for good; held output follows.
    fn codex_bind(&mut self, generation: u64, session_id: String, out: &mut Vec<Command>) {
        match self.codex.sessions.get(&generation) {
            Some(bound) if *bound != session_id => self.connection_incompatible(out),
            Some(_) => {}
            None => {
                self.codex.sessions.insert(generation, session_id);
                self.codex_claim(generation);
                self.codex_replay(generation, out);
            }
        }
    }

    /// Output of a generation bound just now, in its order.
    fn codex_replay(&mut self, generation: u64, out: &mut Vec<Command>) {
        self.codex.spilled.remove(&generation);
        let held = self.codex.take_held(generation);
        if !held.is_empty() && self.codex_route(generation).is_none() {
            // GUARD N-2: no conversation has its session (deleted, say): only a notice.
            self.unrouted();
            return;
        }
        for kind in held {
            self.codex_event(CodexEvent { generation, kind }, out);
        }
    }

    /// Keep a little of an unbound generation's output; the rest is only a notice.
    fn codex_hold(&mut self, generation: u64, kind: CodexEventKind) {
        let book = &mut self.codex;
        let bytes = held_bytes(&kind);
        // Once some output is lost, the rest is not held either: no gaps on replay.
        let room = !book.spilled.contains(&generation)
            && (book.held.contains_key(&generation) || book.held.len() < HELD_GENERATIONS)
            && book.held_bytes + bytes <= HELD_BYTES;
        let held = room.then(|| book.held.entry(generation).or_default());
        match held {
            Some(held) if held.len() < HELD_EVENTS => {
                held.push(kind);
                book.held_bytes += bytes;
            }
            _ => {
                if book.spilled.insert(generation) {
                    self.unrouted();
                }
            }
        }
    }

    /// Codex output went to no conversation: the active one says so (not saved).
    fn unrouted(&mut self) {
        let active = self.active;
        self.notice(active, Notice::CodexUnrouted);
    }

    fn codex_request(&mut self, generation: u64, request: CodexRequest, out: &mut Vec<Command>) {
        let key = request.key.clone();
        // One key, one question: a second request with it is a protocol violation, never a card.
        if key.generation != generation || self.codex.asked.contains_key(&key) {
            self.connection_incompatible(out);
            return;
        }
        match self.codex.sessions.get(&generation) {
            Some(bound) if *bound != request.session_id => {
                // v1.1: one generation is one conversation; a request never moves it.
                self.connection_incompatible(out);
                return;
            }
            Some(_) => {}
            None => {
                // The engine's own sessionId for its generation, not a guess.
                self.codex.sessions.insert(generation, request.session_id.clone());
                self.codex_claim(generation);
                self.codex_replay(generation, out);
            }
        }
        self.codex.asked.insert(key, request.ask.kind_name());
        if let Some(root) = &request.root_thread_id {
            self.codex.roots.insert(generation, root.clone());
        }
        // Bound to `request.session_id` by now. GUARD N-4: a generation another turn of that
        // conversation claimed shows nothing there; the engine closes its question.
        let Some(id) = self.codex_owner(generation) else { return };
        if !request.known_thread {
            // No accept: the engine declines it at once and closes it as `unknownThread`.
            self.notice(id, Notice::CodexUnknownSubtask { method: request.method, thread_id: request.thread_id });
            return;
        }
        // No running Codex turn there: nothing to show; the engine closes it.
        let Some(codex) = self.codex_turn_mut(id) else { return };
        codex.queue.push(CodexPending { request, opened: false, answering: false });
    }

    fn codex_closed(&mut self, key: CodexKey, reason: CloseReason, message: Option<String>, delivery: Delivery) {
        if self.codex.dead.contains(&key.generation) {
            return;
        }
        let Some(kind) = self.codex.asked.get(&key).cloned() else { return };
        let owner = self.codex_route(key.generation);
        if let Some(previous) = self.codex.closed.get_mut(&key) {
            // Already closed: the first reason and message stay; only the delivery moves on, and
            // only forward (queued → written | undelivered).
            let forward =
                matches!((*previous, delivery), (Delivery::Queued, Delivery::Written | Delivery::Undelivered));
            if reason == CloseReason::Transport && forward {
                *previous = delivery;
                if delivery == Delivery::Undelivered
                    && let Some(id) = owner
                {
                    self.notice(id, Notice::CodexUndelivered { kind });
                }
            }
            return;
        }
        if reason == CloseReason::Transport {
            // Transport is only progress of an earlier close (contract §4); the engine never sends
            // it first. The card stays until a real close.
            return;
        }
        self.codex.closed.insert(key.clone(), delivery);
        for c in &mut self.conversations {
            if let Some(codex) = c.turn.as_mut().and_then(|t| t.codex.as_mut()) {
                codex.queue.retain(|p| p.request.key != key);
            }
        }
        let Some(id) = owner else { return };
        if matches!(
            reason,
            CloseReason::Timeout | CloseReason::Unsupported | CloseReason::Limit | CloseReason::Transport
        ) {
            self.notice(id, Notice::CodexClosed { kind: kind.clone(), reason, message });
        }
        if delivery == Delivery::Undelivered {
            self.notice(id, Notice::CodexUndelivered { kind });
        }
    }

    /// `_rf/codex/respond` or `/dismiss` answered.
    pub(super) fn codex_reply(&mut self, key: CodexKey, result: Result<ReplyBody, ReplyError>, out: &mut Vec<Command>) {
        if self.codex.dead.contains(&key.generation) {
            return;
        }
        match result {
            // Queued: the card waits for `closed` (which may already have come).
            Ok(ReplyBody::CodexDelivery { key: echoed }) if echoed == key => {}
            Ok(_) => self.connection_incompatible(out),
            Err(error) => {
                let code = match error {
                    ReplyError::Connection { data, .. } => data,
                    _ => None,
                };
                // Stale or busy: the engine will not take another answer for it; the card stays
                // off until it closes.
                let again = !matches!(code.as_deref(), Some("codex_stale" | "connection_busy"));
                let owner = self.conversations.iter().find_map(|c| {
                    let codex = c.turn.as_ref()?.codex.as_ref()?;
                    codex.queue.iter().any(|p| p.request.key == key).then_some(c.id)
                });
                if again && let Some(pending) = self.codex_card_mut(&key) {
                    pending.answering = false;
                }
                if let Some(id) = owner.or_else(|| self.codex_route(key.generation)) {
                    self.notice(id, Notice::CodexAnswerFailed { code });
                }
            }
        }
    }

    // ── helpers ─────────────────────────────────────────────────────────────────────────────

    /// The conversation of a C2 generation: only through the registry (contract v1.1 §2).
    fn codex_route(&self, generation: u64) -> Option<ConvId> {
        let session = self.codex.sessions.get(&generation)?;
        self.conversations.iter().find(|c| c.session_id() == Some(session.as_str())).map(|c| c.id)
    }

    /// The conversation of a C2 generation whose output still counts there (GUARD N-4): when the
    /// conversation runs a Codex turn, only the generation that turn claimed.
    fn codex_owner(&self, generation: u64) -> Option<ConvId> {
        let id = self.codex_route(generation)?;
        let codex = self.conversation(id)?.turn.as_ref().and_then(|t| t.codex.as_ref());
        match codex {
            Some(codex) if codex.generation != Some(generation) => None,
            _ => Some(id),
        }
    }

    /// A generation bound just now belongs to its conversation's Codex turn, if that turn has
    /// none yet. One bound before the turn began is an earlier turn's and never claims it, and
    /// neither does one seen unbound before the turn began (GUARD M-1, `retired`).
    fn codex_claim(&mut self, generation: u64) {
        let Some(id) = self.codex_route(generation) else { return };
        let Some(codex) = self.conv_mut(id).and_then(|c| c.turn.as_mut()).and_then(|t| t.codex.as_mut()) else {
            return;
        };
        if codex.generation.is_none() && !codex.retired.contains(&generation) {
            codex.generation = Some(generation);
        }
    }

    /// GUARD N-1: once no running Codex turn waits for its binding, held output can never be
    /// shown. It is dropped with one notice, and those generations are not held again.
    pub(super) fn codex_drop_unbound(&mut self) {
        if self.codex.held.is_empty() {
            return;
        }
        let waiting = self.conversations.iter().any(|c| {
            c.turn.as_ref().is_some_and(|t| !t.cancelling && t.codex.as_ref().is_some_and(|x| x.generation.is_none()))
        });
        if waiting {
            return;
        }
        let generations: Vec<u64> = self.codex.held.keys().copied().collect();
        for generation in generations {
            self.codex.take_held(generation);
            self.codex.spilled.insert(generation);
        }
        self.unrouted();
    }

    fn is_root(&self, generation: u64, thread: &str) -> bool {
        self.codex.roots.get(&generation).is_some_and(|root| root == thread)
    }

    /// The running, not cancelling Codex turn of a conversation.
    fn codex_turn_mut(&mut self, id: ConvId) -> Option<&mut CodexTurn> {
        self.conv_mut(id)?.turn.as_mut().filter(|t| !t.cancelling)?.codex.as_mut()
    }

    /// The open card with this key, in a running, not cancelling turn.
    fn codex_card_mut(&mut self, key: &CodexKey) -> Option<&mut CodexPending> {
        self.conversations.iter_mut().find_map(|c| {
            let codex = c.turn.as_mut().filter(|t| !t.cancelling)?.codex.as_mut()?;
            codex.queue.iter_mut().find(|p| &p.request.key == key)
        })
    }

    /// The assistant's text of the turn's own thread.
    fn agent_text(&mut self, id: ConvId, streamed: Option<String>, text: &str) {
        let Some(c) = self.conv_mut(id) else { return };
        let Some(turn) = c.turn.as_mut().filter(|t| !t.cancelling && t.codex.is_some()) else { return };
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

    fn show_item(&mut self, id: ConvId, root: bool, thread_id: &str, item: CodexItem) {
        let subtask = (!root).then(|| thread_id.to_owned());
        match item.kind {
            CodexItemKind::UserMessage => {}
            CodexItemKind::AgentMessage(text) if root => {
                let streamed = self
                    .conversation(id)
                    .and_then(|c| c.turn.as_ref())
                    .and_then(|t| t.codex.as_ref())
                    .is_some_and(|c| c.streamed.contains(&item.id));
                if !streamed && !text.is_empty() {
                    self.agent_text(id, None, &text);
                }
            }
            CodexItemKind::AgentMessage(text) => {
                if !text.is_empty() {
                    let note =
                        CodexNote { subtask, item_id: Some(item.id), title: item.title, body: text, error: item.error };
                    self.codex_note(id, note);
                }
            }
            CodexItemKind::Shown | CodexItemKind::CommandReads(_) => {
                let note = CodexNote {
                    subtask,
                    item_id: Some(item.id),
                    title: item.title,
                    body: item.body,
                    error: item.error,
                };
                self.codex_note(id, note);
            }
        }
    }

    /// Add a note, or replace the note of the same item and thread in place.
    fn codex_note(&mut self, id: ConvId, note: CodexNote) {
        let Some(c) = self.conv_mut(id) else { return };
        if !c.turn.as_ref().is_some_and(|t| t.codex.is_some() && !t.cancelling) {
            return;
        }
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

#[cfg(test)]
mod g5_read_budget_tests {
    use super::*;
    #[test]
    fn structured_read_payload_counts_toward_unbound_hold_ceiling() {
        let item = crate::CodexItem {
            id: "i".into(),
            kind: CodexItemKind::CommandReads(vec![crate::CommandRead {
                command: "x".repeat(HELD_BYTES),
                name: "n".into(),
                path: Some("/synthetic".into()),
            }]),
            title: "t".into(),
            body: String::new(),
            error: false,
        };
        let kind = CodexEventKind::Item { thread_id: "t".into(), item };
        assert!(held_bytes(&kind) > HELD_BYTES);
    }
}
