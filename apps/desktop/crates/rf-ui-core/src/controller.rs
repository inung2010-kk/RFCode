use crate::{
    dto::*,
    ledger::{Admission, Ledger},
    links::LinkBroker,
    projection::{self, *},
};
use rf_code_state::{AppState, CodexKey, Command, ConnectionState, ConvId, Input, Provider};
use rf_native_review::{Binding, Content};
use std::collections::VecDeque;

const EVENT_BYTES: usize = 1 << 20;
#[derive(Clone)]
pub struct Work {
    pub op_id: Handle,
    pub command: UiCommand,
}
pub enum Effect {
    Domain(Vec<Command>),
    PickProject { operation: Handle },
    Review { operation: Handle, binding: Binding, content: Box<Content> },
    Save { operation: Handle, conversation: ConvId },
    Preferences { operation: Handle, preferences: Preferences },
}
#[derive(Clone)]
struct Safety {
    lifetime: u64,
    id: Handle,
    target: Handle,
    kind: OperationKind,
    terminal: Option<(Outcome, Option<FailureCode>)>,
    token: AckToken,
    epoch: u64,
}

pub struct Controller {
    pub state: AppState,
    pub ledger: Ledger,
    pub links: LinkBroker,
    credit: crate::credit::Credit,
    window: u64,
    window_handle: Handle,
    project_handle: Option<Handle>,
    consent_handle: Handle,
    conversation_serial: u64,
    conversations: Vec<(ConvId, Handle)>,
    requests: Vec<(CodexKey, Handle, u64)>,
    message_handles: Vec<(ConvId, usize, Handle)>,
    turn_handle: Option<Handle>,
    last_turn: Option<(u64, u64)>,
    revision: u64,
    sequence: u64,
    snapshot_dirty: bool,
    preferences: Preferences,
    outbox: VecDeque<(ChannelEnvelope, usize)>,
    outbox_bytes: usize,
    stop: Option<Safety>,
    disconnect: Option<Safety>,
    safety_history: VecDeque<Safety>,
    connection_lifetime: u64,
    connection_lifetime_revision: u64,
    shutting_down: bool,
}
impl Controller {
    pub fn new(window: u64, now: u64) -> Self {
        let state = AppState::at(now);
        let active = state.active_id();
        let window_handle = opaque();
        let first = Token::new(&format!("c.{}.1", window_handle.as_str())).expect("bounded conversation handle");
        Self {
            state,
            credit: crate::credit::Credit::new(),
            ledger: Ledger::new(window, now),
            links: LinkBroker::new(0),
            window,
            window_handle,
            project_handle: None,
            consent_handle: opaque(),
            conversation_serial: 1,
            conversations: vec![(active, first)],
            requests: Vec::with_capacity(32),
            message_handles: Vec::with_capacity(2048),
            turn_handle: None,
            last_turn: None,
            revision: 1,
            sequence: 0,
            snapshot_dirty: false,
            preferences: Preferences { theme: Theme::Dark, font_scale: 100, wrap: true },
            outbox: VecDeque::new(),
            outbox_bytes: 0,
            stop: None,
            disconnect: None,
            safety_history: VecDeque::with_capacity(64),
            connection_lifetime: 0,
            connection_lifetime_revision: 0,
            shutting_down: false,
        }
    }
    pub fn window_handle(&self) -> Handle {
        self.window_handle
    }
    pub fn conversation_id(&self, handle: Handle) -> Option<ConvId> {
        self.conversation(handle)
    }
    pub fn native_input(
        &self,
        binding: &Binding,
        choice: rf_native_review::Choice,
        now: u64,
    ) -> Result<Input, RejectCode> {
        if binding.generation != self.state.generation().0 || binding.window != self.window {
            return Err(RejectCode::StaleTarget);
        }
        let handle = Handle::new(&binding.handle)?;
        if handle == self.consent_handle {
            if binding.revision != self.revision {
                return Err(RejectCode::StaleTarget);
            }
            return match choice {
                rf_native_review::Choice::Continue => Ok(Input::CodexConsent(true)),
                rf_native_review::Choice::Dismiss => Ok(Input::CodexConsent(false)),
                _ => Err(RejectCode::InvalidRequest),
            };
        }
        if let Some((key, _, revision)) = self.requests.iter().find(|(_, h, _)| *h == handle) {
            if *revision != binding.revision {
                return Err(RejectCode::StaleTarget);
            }
            return match choice {
                rf_native_review::Choice::Dismiss => Ok(Input::DismissCodex { key: key.clone() }),
                rf_native_review::Choice::Index { index, fields } => {
                    let pending = self
                        .state
                        .turn()
                        .and_then(|t| t.codex.as_ref())
                        .and_then(|q| q.queue.iter().find(|p| p.request.key == *key))
                        .ok_or(RejectCode::StaleTarget)?;
                    if !pending.allows(index, fields.as_ref()) {
                        return Err(RejectCode::InvalidRequest);
                    }
                    Ok(Input::ResolveCodex { key: key.clone(), index, fields })
                }
                _ => Err(RejectCode::InvalidRequest),
            };
        }
        if let Some(id) = self.conversation(handle) {
            if binding.revision != self.revision {
                return Err(RejectCode::StaleTarget);
            }
            if matches!(choice, rf_native_review::Choice::Delete) {
                return Ok(Input::DeleteConversation { id, now_ms: now });
            }
        }
        Err(RejectCode::StaleTarget)
    }
    pub fn native_request_url(&mut self, binding: &Binding) -> Result<(Input, String), RejectCode> {
        if binding.generation != self.state.generation().0 || binding.window != self.window {
            return Err(RejectCode::StaleTarget);
        }
        let handle = Handle::new(&binding.handle)?;
        let (key, _, _) = self
            .requests
            .iter()
            .find(|(_, h, r)| *h == handle && *r == binding.revision)
            .ok_or(RejectCode::StaleTarget)?;
        let key = key.clone();
        let pending = self
            .state
            .turn()
            .and_then(|t| t.codex.as_ref())
            .and_then(|q| q.queue.iter().find(|p| p.request.key == key))
            .ok_or(RejectCode::StaleTarget)?;
        let rf_code_state::CodexAsk::Mcp(m) = &pending.request.ask else { return Err(RejectCode::InvalidRequest) };
        let rf_code_state::McpMode::Url { url, .. } = &m.mode else { return Err(RejectCode::InvalidRequest) };
        let (handle, _) = self.links.register(url).ok_or(RejectCode::InvalidRequest)?;
        let (url, _) = self.links.native(handle, binding.generation)?;
        Ok((Input::CodexUrlOpened { key }, url))
    }
    pub fn preferences_saved(&mut self, preferences: Preferences) {
        self.preferences = preferences;
        self.emit_snapshot();
    }
    pub fn request_exists(&self, binding: &Binding) -> bool {
        Handle::new(&binding.handle).is_ok_and(|handle| {
            binding.generation == self.state.generation().0
                && self.requests.iter().any(|(_, h, r)| *h == handle && *r == binding.revision)
        })
    }
    pub fn revision(&self) -> Decimal {
        Decimal(self.revision)
    }
    fn next_sequence(&mut self) -> u64 {
        self.sequence = self.sequence.checked_add(1).expect("UI sequence exhausted");
        self.sequence
    }
    fn envelope(&self, sequence: u64, event: UiEvent) -> Envelope {
        Envelope {
            ui_protocol_version: UI_PROTOCOL_VERSION,
            view_epoch: self.ledger.epoch(),
            attach_generation: self.ledger.epoch(),
            connection_generation: Decimal(self.state.generation().0),
            sequence: Decimal(sequence),
            seq: Decimal(sequence),
            channel_state: self.credit.state(),
            event,
        }
    }
    pub fn attach(&mut self, window: u64, request: AttachRequest) -> Result<Envelope, RejectCode> {
        if request.protocol_version != UI_PROTOCOL_VERSION {
            return Err(RejectCode::InvalidRequest);
        }
        if self.credit.state() == ChannelState::ReplaceRequired || !self.credit.can_attach() {
            return Err(RejectCode::Capacity);
        }
        self.ledger.attach(window)?;
        self.sequence = 0;
        self.outbox.clear();
        self.outbox_bytes = 0;
        self.credit.attach(self.ledger.epoch())?;
        for s in self.safety_history.iter_mut().chain([&mut self.stop, &mut self.disconnect].into_iter().flatten()) {
            s.epoch = self.ledger.epoch().0;
        }
        let sequence = self.next_sequence();
        let snapshot = self.snapshot(sequence)?;
        let e = self.envelope(sequence, UiEvent::Snapshot { snapshot: Box::new(snapshot) });
        let c = ChannelEnvelope { envelope: e.clone(), receipt_token: ReceiptToken::from_entropy([0; 16]) };
        let bytes = serde_json::to_vec(&c).map(|b| b.len()).map_err(|_| RejectCode::Capacity)?;
        if !self.credit.required_snapshot(bytes) {
            return Err(RejectCode::Capacity);
        }
        Ok(e)
    }
    fn sync_handles(&mut self) {
        self.conversations.retain(|(id, _)| self.state.conversation(*id).is_some());
        for c in self.state.conversations() {
            if !self.conversations.iter().any(|(id, _)| *id == c.id()) && self.conversations.len() < 200 {
                self.conversation_serial =
                    self.conversation_serial.checked_add(1).expect("conversation handle space exhausted");
                let handle = Token::new(&format!("c.{}.{}", self.window_handle.as_str(), self.conversation_serial))
                    .expect("bounded conversation handle");
                self.conversations.push((c.id(), handle));
            }
        }
        if self.state.folder().is_some() && self.project_handle.is_none() {
            self.project_handle = Some(opaque());
        }
        let turn = self.state.turn().map(|t| (self.state.generation().0, t.op.0));
        if turn != self.last_turn {
            self.turn_handle = turn.map(|_| opaque());
            self.last_turn = turn;
        }
        let queue = self.state.turn().and_then(|t| t.codex.as_ref()).map(|c| c.queue.as_slice()).unwrap_or_default();
        self.requests.retain(|(key, _, _)| queue.iter().any(|p| p.request.key == *key));
        for p in queue {
            if !self.requests.iter().any(|(key, _, _)| *key == p.request.key) && self.requests.len() < 32 {
                self.requests.push((p.request.key.clone(), opaque(), self.revision));
            }
        }
    }
    fn conversation(&self, handle: Handle) -> Option<ConvId> {
        self.conversations.iter().find(|(_, h)| *h == handle).map(|(id, _)| *id)
    }
    fn active_handle(&self) -> Handle {
        self.conversations
            .iter()
            .find(|(id, _)| *id == self.state.active_id())
            .map(|(_, h)| *h)
            .unwrap_or(self.window_handle)
    }
    fn connection_view(&self) -> ConnectionView {
        if self.state.connection().is_some_and(|c| c.code.as_deref() == Some("connection_locked")) {
            return ConnectionView::Locked;
        }
        match self.state.connection().map(|c| c.state) {
            Some(ConnectionState::Ready) => ConnectionView::Ready,
            Some(ConnectionState::Error) => ConnectionView::Error,
            _ => ConnectionView::NotConnected,
        }
    }
    fn gate(&self, command: &UiCommand) -> Result<(), RejectCode> {
        let c = command.context();
        if self.shutting_down && !command.is_safety() {
            return Err(RejectCode::Unavailable);
        }
        if matches!(command, UiCommand::ApprovalReview(_) | UiCommand::RequestDismiss(_)) {
            if !self.requests.iter().any(|(_, h, r)| *h == c.target_handle && *r == c.revision.0) {
                return Err(RejectCode::StaleTarget);
            }
        } else if c.revision.0 != self.revision && !command.is_safety() {
            return Err(RejectCode::StaleTarget);
        }
        match command {
            UiCommand::ConversationCreate(_) | UiCommand::ProjectChoose(_) | UiCommand::PreferencesUpdate(_) => {
                if c.target_handle != self.window_handle {
                    return Err(RejectCode::StaleTarget);
                }
                if matches!(command, UiCommand::ConversationCreate(_)) && self.state.conversations().len() >= 200 {
                    return Err(RejectCode::Capacity);
                }
            }
            UiCommand::ConversationSelect(_)
            | UiCommand::ConversationRename(_)
            | UiCommand::ConversationDelete(_)
            | UiCommand::PromptSubmit(_) => {
                let id = self.conversation(c.target_handle).ok_or(RejectCode::StaleTarget)?;
                if matches!(command, UiCommand::PromptSubmit(_))
                    && (id != self.state.active_id() || !self.state.can_send())
                {
                    return Err(RejectCode::Unavailable);
                }
            }
            UiCommand::ConnectionCheck(_) | UiCommand::ConnectionDisconnect(_) => {
                if matches!(command, UiCommand::ConnectionDisconnect(_))
                    && c.revision.0 < self.connection_lifetime_revision
                {
                    return Err(RejectCode::StaleTarget);
                }
                if Some(c.target_handle) != self.project_handle && c.target_handle != self.window_handle {
                    return Err(RejectCode::StaleTarget);
                }
                if matches!(command, UiCommand::ConnectionCheck(_)) {
                    if self.state.connection_task() != rf_code_state::ConnectionTask::Idle {
                        return Err(RejectCode::Busy);
                    }
                    if !self.state.can_change_connection() {
                        return Err(RejectCode::Unavailable);
                    }
                }
            }
            UiCommand::TurnStop(_) => {
                if Some(c.target_handle) != self.turn_handle
                    && !self.stop.as_ref().is_some_and(|s| s.target == c.target_handle)
                {
                    return Err(RejectCode::StaleTarget);
                }
            }
            UiCommand::ConsentReview(_) => {
                if c.target_handle != self.consent_handle {
                    return Err(RejectCode::StaleTarget);
                }
            }
            UiCommand::LinkOpen(_) => {
                self.links.native(c.target_handle, self.state.generation().0)?;
            }
            UiCommand::ApprovalReview(_) | UiCommand::RequestDismiss(_) => {}
        }
        Ok(())
    }
    /// No OS I/O or waits. Receipt is returned before a native dialog, disk or client operation.
    pub fn dispatch(&mut self, window: u64, command: UiCommand, now: u64) -> (OperationReceipt, Option<Work>) {
        self.sync_handles();
        if command.is_safety() {
            if self.validate_safety_id(command.context().client_action_id).is_err() {
                return (OperationReceipt::rejected(RejectCode::InvalidRequest), None);
            }
            if let Err(code) =
                self.ledger.validate_view(window, command.context().view_epoch).and_then(|()| self.gate(&command))
            {
                return (OperationReceipt::rejected(code), None);
            }
            let slot = if matches!(command, UiCommand::TurnStop(_)) { &mut self.stop } else { &mut self.disconnect };
            let disconnect = matches!(command, UiCommand::ConnectionDisconnect(_));
            if let Some(existing) = slot.as_ref().filter(|s| {
                s.lifetime == self.connection_lifetime && (disconnect || s.target == command.context().target_handle)
            }) {
                return (OperationReceipt::accepted(existing.id), None);
            }
            Self::remember_safety(&mut self.safety_history, slot.take());
            let id = opaque();
            *slot = Some(Safety {
                lifetime: self.connection_lifetime,
                id,
                target: command.context().target_handle,
                kind: command.kind(),
                terminal: None,
                token: opaque(),
                epoch: self.ledger.epoch().0,
            });
            return (OperationReceipt::accepted(id), Some(Work { op_id: id, command }));
        }
        let gate = self.gate(&command);
        match self.ledger.admit(window, &command, now, gate) {
            Ok(Admission::Replay(id)) => (OperationReceipt::accepted(id), None),
            Ok(Admission::New(id)) => (OperationReceipt::accepted(id), Some(Work { op_id: id, command })),
            Err(code) => (OperationReceipt::rejected(code), None),
        }
    }
    /// Native menus do not require a functioning renderer, epoch or replay admission.
    pub fn native_safety(&mut self, disconnect: bool) -> Option<Work> {
        let target = if disconnect {
            self.window_handle
        } else {
            self.turn_handle.or_else(|| self.stop.as_ref().map(|s| s.target))?
        };
        let slot = if disconnect { &mut self.disconnect } else { &mut self.stop };
        if slot.as_ref().is_some_and(|s| s.lifetime == self.connection_lifetime && (disconnect || s.target == target)) {
            return None;
        }
        Self::remember_safety(&mut self.safety_history, slot.take());
        let context = ActionContext {
            view_epoch: self.ledger.epoch(),
            client_action_id: Token::new("native").expect("constant"),
            target_handle: target,
            revision: Decimal(self.revision),
        };
        let command = if disconnect {
            UiCommand::ConnectionDisconnect(ActionRequest { context })
        } else {
            UiCommand::TurnStop(ActionRequest { context })
        };
        let id = opaque();
        *slot = Some(Safety {
            lifetime: self.connection_lifetime,
            id,
            target,
            kind: command.kind(),
            terminal: None,
            token: opaque(),
            epoch: self.ledger.epoch().0,
        });
        Some(Work { op_id: id, command })
    }
    fn remember_safety(history: &mut VecDeque<Safety>, old: Option<Safety>) {
        if let Some(old) = old {
            if history.len() == 64 {
                history.pop_front();
            }
            history.push_back(old);
        }
    }
    pub fn execute(&mut self, work: Work, now: u64) -> Vec<Effect> {
        if self.gate(&work.command).is_err() {
            self.complete(work.op_id, Outcome::Stale, None);
            return Vec::new();
        }
        let target = work.command.context().target_handle;
        let create = matches!(work.command, UiCommand::ConversationCreate(_));
        let input = match work.command {
            UiCommand::ConversationCreate(_) => Some(Input::NewConversation { now_ms: now }),
            UiCommand::ConversationSelect(_) => self.conversation(target).map(Input::SelectConversation),
            UiCommand::PromptSubmit(p) => {
                self.state.reduce(Input::SetDraft(p.text));
                Some(Input::Submit { now_ms: now })
            }
            UiCommand::ConnectionCheck(_) => Some(Input::CheckCodex),
            UiCommand::ConnectionDisconnect(_) => Some(Input::Disconnect(Provider::Codex)),
            UiCommand::TurnStop(_) => Some(Input::StopTurn),
            UiCommand::RequestDismiss(_) => self
                .requests
                .iter()
                .find(|(_, h, _)| *h == target)
                .map(|(k, _, _)| Input::DismissCodex { key: k.clone() }),
            UiCommand::ProjectChoose(_) => return vec![Effect::PickProject { operation: work.op_id }],
            UiCommand::ConsentReview(_) => {
                let b = Binding {
                    generation: self.state.generation().0,
                    handle: target.as_str().into(),
                    revision: self.revision,
                    window: self.window,
                };
                self.ledger.presented(work.op_id);
                return vec![Effect::Review {
                    operation: work.op_id,
                    binding: b,
                    content: Box::new(Content::Consent { text: rf_code_state::CONSENT_TEXT }),
                }];
            }
            UiCommand::ApprovalReview(_) => {
                let Some((key, _, revision)) = self.requests.iter().find(|(_, h, _)| *h == target) else {
                    self.complete(work.op_id, Outcome::Stale, None);
                    return Vec::new();
                };
                let request = self
                    .state
                    .turn()
                    .and_then(|t| t.codex.as_ref())
                    .and_then(|q| q.queue.iter().find(|p| p.request.key == *key))
                    .map(|p| p.request.clone());
                let Some(request) = request else {
                    self.complete(work.op_id, Outcome::Stale, None);
                    return Vec::new();
                };
                let b = Binding {
                    generation: self.state.generation().0,
                    handle: target.as_str().into(),
                    revision: *revision,
                    window: self.window,
                };
                self.ledger.presented(work.op_id);
                return vec![Effect::Review {
                    operation: work.op_id,
                    binding: b,
                    content: Box::new(Content::Request(Box::new(request))),
                }];
            }
            UiCommand::LinkOpen(_) => {
                let Ok((url, host)) = self.links.native(target, self.state.generation().0) else {
                    self.complete(work.op_id, Outcome::Stale, None);
                    return Vec::new();
                };
                let b = Binding {
                    generation: self.state.generation().0,
                    handle: target.as_str().into(),
                    revision: self.revision,
                    window: self.window,
                };
                self.ledger.presented(work.op_id);
                return vec![Effect::Review {
                    operation: work.op_id,
                    binding: b,
                    content: Box::new(Content::Link { url, host }),
                }];
            }
            UiCommand::PreferencesUpdate(p) => {
                return vec![Effect::Preferences { operation: work.op_id, preferences: p.preferences }];
            }
            UiCommand::ConversationDelete(_) => {
                let Some(id) = self.conversation(target) else {
                    self.complete(work.op_id, Outcome::Stale, None);
                    return Vec::new();
                };
                let title = self.state.conversation(id).and_then(|c| c.title()).unwrap_or("Conversation").to_owned();
                let b = Binding {
                    generation: self.state.generation().0,
                    handle: target.as_str().into(),
                    revision: self.revision,
                    window: self.window,
                };
                return vec![Effect::Review {
                    operation: work.op_id,
                    binding: b,
                    content: Box::new(Content::Delete { title }),
                }];
            }
            UiCommand::ConversationRename(p) => {
                self.conversation(target).map(|id| Input::RenameConversation { id, title: p.title, now_ms: now })
            }
        };
        if let Some(input) = input {
            let mut commands = self.reduce(input);
            if create && !commands.iter().any(|c| matches!(c, Command::SaveConversation(_))) {
                commands.push(Command::SaveConversation(self.state.active_id()));
            }
            vec![Effect::Domain(commands)]
        } else {
            self.complete(work.op_id, Outcome::Failed, Some(FailureCode::StateRejected));
            Vec::new()
        }
    }
    pub fn reduce(&mut self, input: Input) -> Vec<Command> {
        let before = self.state.folder().map(|f| f.folder.clone());
        let generation = self.state.generation();
        let ready = self.state.connection().filter(|c| c.state == ConnectionState::Ready).map(|c| c.kind.clone());
        let commands = self.state.reduce(input);
        let after_ready = self.state.connection().filter(|c| c.state == ConnectionState::Ready).map(|c| c.kind.clone());
        if generation != self.state.generation() || (after_ready.is_some() && ready != after_ready) {
            self.connection_lifetime = self.connection_lifetime.checked_add(1).expect("connection lifetime exhausted");
            self.connection_lifetime_revision = self.revision.saturating_add(1);
        }
        if before != self.state.folder().map(|f| f.folder.clone()) {
            self.project_handle = None;
        }
        self.revision = self.revision.saturating_add(1);
        self.sync_handles();
        self.links.reset(self.state.generation().0);
        self.emit_snapshot();
        commands
    }
    pub fn complete(&mut self, id: Handle, outcome: Outcome, failure: Option<FailureCode>) {
        if (outcome == Outcome::Failed) != failure.is_some() {
            return;
        }
        let sequence = self.next_sequence();
        let mut settled = None;
        for safety in self.safety_history.iter_mut().chain([&mut self.stop, &mut self.disconnect].into_iter().flatten())
        {
            if safety.id == id && safety.terminal.is_none() {
                safety.terminal = Some((outcome, failure));
                settled = Some(Settled {
                    op_id: id,
                    kind: safety.kind,
                    outcome,
                    failure_code: failure,
                    ack_token: safety.token,
                });
            }
        }
        if settled.is_none() && self.ledger.settle(id, outcome, failure, sequence) {
            settled = self.ledger.terminal(id, sequence);
        }
        if let Some(operation) = settled {
            self.push(self.envelope(sequence, UiEvent::OperationSettled { operation }));
        }
    }
    pub fn page(&mut self, window: u64, request: PageRequest) -> Result<Page, RejectCode> {
        self.ledger.validate_view(window, request.view_epoch)?;
        let id = self.conversation(request.conversation_handle).ok_or(RejectCode::StaleTarget)?;
        let c = self.state.conversation(id).ok_or(RejectCode::StaleTarget)?;
        let start = usize::try_from(request.cursor.unwrap_or(Decimal(0)).0).map_err(|_| RejectCode::InvalidRequest)?;
        if start > c.messages().len() {
            return Err(RejectCode::StaleTarget);
        }
        let end = (start + PAGE_ITEMS).min(c.messages().len());
        let mut messages = Vec::new();
        for (offset, m) in c.messages()[start..end].iter().enumerate() {
            let index = start + offset;
            let handle = if let Some((_, _, handle)) =
                self.message_handles.iter().find(|(conv, i, _)| *conv == id && *i == index)
            {
                *handle
            } else {
                if self.message_handles.len() == 2048 {
                    self.message_handles.remove(0);
                }
                let h = opaque();
                self.message_handles.push((id, index, h));
                h
            };
            let view = projection::message(m, handle);
            messages.push(view);
            if serde_json::to_vec(&messages).map_err(|_| RejectCode::Capacity)?.len() > PAGE_BYTES - 1024 {
                messages.pop();
                break;
            }
        }
        let next = start + messages.len();
        Ok(Page {
            conversation_handle: request.conversation_handle,
            messages,
            next_cursor: (next < c.messages().len()).then_some(Decimal(next as u64)),
        })
    }
    pub fn snapshot(&mut self, sequence: u64) -> Result<Snapshot, RejectCode> {
        self.sync_handles();
        if self.state.conversations().len() > 200 || self.conversations.len() != self.state.conversations().len() {
            return Err(RejectCode::Capacity);
        }
        let page = self.page(
            self.window,
            PageRequest { view_epoch: self.ledger.epoch(), conversation_handle: self.active_handle(), cursor: None },
        )?;
        let project = self.state.folder().and_then(|f| {
            self.project_handle.map(|handle| ProjectView {
                handle,
                label: projection::text(f.folder.name().unwrap_or("Project")),
                branch: f.branch.as_deref().map(projection::text),
            })
        });
        let conversations = self
            .state
            .conversations()
            .iter()
            .filter_map(|c| {
                self.conversations.iter().find(|(id, _)| *id == c.id()).map(|(_, h)| ConversationView {
                    handle: *h,
                    title: projection::text(c.title().unwrap_or("New conversation")),
                    updated_ms: Decimal(c.updated_ms()),
                })
            })
            .collect();
        let requests = self
            .requests
            .iter()
            .map(|(key, h, r)| {
                let question_count = self
                    .state
                    .turn()
                    .and_then(|t| t.codex.as_ref())
                    .and_then(|q| q.queue.iter().find(|p| p.request.key == *key))
                    .map_or(0, |p| match &p.request.ask {
                        rf_code_state::CodexAsk::UserInput(q) => q.len(),
                        _ => 0,
                    });
                RequestPreview {
                    handle: *h,
                    revision: Decimal(*r),
                    protected: true,
                    question_count,
                    answer_window_seconds: 60,
                }
            })
            .collect();
        let mut operations = self.ledger.views(sequence);
        for s in self.safety_history.iter().chain([&self.stop, &self.disconnect].into_iter().flatten()) {
            operations.push(OperationView {
                op_id: s.id,
                kind: s.kind,
                phase: if s.terminal.is_some() { Phase::Settled } else { Phase::Queued },
                client_action_ids: Vec::new(),
                terminal: s.terminal.map(|(outcome, failure_code)| Settled {
                    op_id: s.id,
                    kind: s.kind,
                    outcome,
                    failure_code,
                    ack_token: s.token,
                }),
            });
        }
        if operations.len() > 256 {
            return Err(RejectCode::Capacity);
        }
        let snapshot = Snapshot {
            revision: self.revision(),
            window_handle: self.window_handle,
            replay_namespace: self.ledger.namespace(),
            next_action_number: self.ledger.next(),
            project,
            connection: self.connection_view(),
            active_conversation_handle: self.active_handle(),
            conversations,
            messages: page.messages,
            turn: self
                .turn_handle
                .map(|handle| TurnView { handle, stopping: self.stop.as_ref().is_some_and(|s| s.target == handle) }),
            badge: projection::badge(&self.state),
            requests,
            consent_handle: self.consent_handle,
            consent_accepted: self.state.codex_consent().accepted(),
            send_enabled: projection::send_enabled(&self.state),
            operations,
            rejected_actions: self.ledger.rejected_actions(),
            preferences: self.preferences.clone(),
        };
        if serde_json::to_vec(&snapshot).map_err(|_| RejectCode::Capacity)?.len() > crate::control::SNAPSHOT_BYTES {
            return Err(RejectCode::Capacity);
        }
        Ok(snapshot)
    }
    fn reserve_message(&mut self, envelope: Envelope, marker: bool) -> bool {
        let placeholder = ChannelEnvelope { envelope, receipt_token: ReceiptToken::from_entropy([0; 16]) };
        let n = serde_json::to_vec(&placeholder).map(|v| v.len()).unwrap_or(EVENT_BYTES + 1);
        match self.credit.reserve(placeholder.envelope.seq.0, n, marker) {
            Ok(Some(receipt_token)) => {
                self.outbox_bytes += n;
                self.outbox.push_back((ChannelEnvelope { envelope: placeholder.envelope, receipt_token }, n));
                true
            }
            _ => false,
        }
    }
    fn push(&mut self, envelope: Envelope) {
        if self.reserve_message(envelope, false) {
            return;
        }
        let sequence = self.next_sequence();
        let resync = self.envelope(sequence, UiEvent::ResyncRequired);
        self.reserve_message(resync, true);
    }
    pub fn channel_ack(&mut self, window: u64, request: ChannelAckRequest) -> AckReceipt {
        let result = self.ledger.validate_view(window, request.view_epoch).and_then(|()| self.credit.ack(&request));
        if result.is_ok() && self.credit.dirty() {
            self.snapshot_dirty = true;
        }
        AckReceipt { acknowledged: result.is_ok(), code: result.err() }
    }
    pub fn resync(&mut self, window: u64, request: ResyncRequest) -> Result<Envelope, RejectCode> {
        self.ledger.validate_view(window, request.view_epoch)?;
        if request.attach_generation != self.ledger.epoch() {
            return Err(RejectCode::StaleView);
        }
        let sequence = self.next_sequence();
        let snapshot = self.snapshot(sequence)?;
        let e = self.envelope(sequence, UiEvent::Snapshot { snapshot: Box::new(snapshot) });
        let c = ChannelEnvelope { envelope: e.clone(), receipt_token: ReceiptToken::from_entropy([0; 16]) };
        let bytes = serde_json::to_vec(&c).map(|b| b.len()).map_err(|_| RejectCode::Capacity)?;
        if !self.credit.required_snapshot(bytes) {
            return Err(RejectCode::Capacity);
        }
        Ok(e)
    }
    pub fn renderer_suspended(&mut self) {
        self.credit.suspend();
    }
    pub fn webview_destroyed(&mut self) {
        self.outbox.clear();
        self.outbox_bytes = 0;
        self.credit.destroyed();
    }
    pub fn outstanding(&self) -> (usize, usize) {
        self.credit.outstanding()
    }
    fn validate_safety_id(&self, id: ActionId) -> Result<(), RejectCode> {
        let prefix = format!("{}.safety.", self.ledger.namespace().as_str());
        let n = id.as_str().strip_prefix(&prefix).ok_or(RejectCode::InvalidRequest)?;
        let value = n.parse::<u64>().map_err(|_| RejectCode::InvalidRequest)?;
        if value == 0 || value.to_string() != n {
            return Err(RejectCode::InvalidRequest);
        }
        Ok(())
    }
    pub fn emit_snapshot(&mut self) {
        if self.ledger.epoch().0 > 0 {
            self.snapshot_dirty = true;
        }
    }
    pub fn has_dirty_snapshot(&self) -> bool {
        self.snapshot_dirty
    }
    pub fn flush_snapshot(&mut self) {
        if !self.snapshot_dirty {
            return;
        }
        let sequence = self.next_sequence();
        if let Ok(snapshot) = self.snapshot(sequence) {
            let e = self.envelope(sequence, UiEvent::Snapshot { snapshot: Box::new(snapshot) });
            let candidate = ChannelEnvelope { envelope: e.clone(), receipt_token: ReceiptToken::from_entropy([0; 16]) };
            let fits = serde_json::to_vec(&candidate).is_ok_and(|b| self.credit.fits_snapshot(b.len()));
            if self.credit.dirty() && !fits {
                let bytes = serde_json::to_vec(&candidate).map(|b| b.len()).unwrap_or(EVENT_BYTES + 1);
                self.credit.required_snapshot(bytes);
                return;
            }
            if self.credit.dirty() {
                self.credit.delivered_snapshot();
            }
            self.snapshot_dirty = false;
            self.push(e);
        }
    }
    pub fn channel_state(&self) -> ChannelState {
        self.credit.state()
    }
    pub fn marker_state(&self) -> crate::control::MarkerState {
        if self.credit.state() == ChannelState::ReplaceRequired {
            crate::control::MarkerState::RecoveryNeeded
        } else if self.credit.marker_sent() {
            crate::control::MarkerState::SendAttempted
        } else {
            crate::control::MarkerState::Reserved
        }
    }
    pub fn drain(&mut self) -> Vec<ChannelEnvelope> {
        self.outbox_bytes = 0;
        self.outbox.drain(..).map(|(e, _)| e).collect()
    }
    pub fn ack(&mut self, window: u64, request: AckRequest) -> AckReceipt {
        let result = self.ack_all(window, request);
        AckReceipt { acknowledged: result.is_ok(), code: result.err() }
    }
    fn ack_all(&mut self, window: u64, request: AckRequest) -> Result<(), RejectCode> {
        self.ledger.validate_view(window, request.view_epoch)?;
        if request.acknowledgements.is_empty()
            || request.acknowledgements.len() > 64
            || serde_json::to_vec(&request).map_err(|_| RejectCode::InvalidRequest)?.len() > 24 * 1024
        {
            return Err(RejectCode::InvalidRequest);
        }
        let mut general = Vec::new();
        for (i, a) in request.acknowledgements.iter().enumerate() {
            if request.acknowledgements[..i].iter().any(|b| b.op_id == a.op_id) {
                return Err(RejectCode::InvalidRequest);
            }
            if let Some(s) = self
                .safety_history
                .iter()
                .chain([&self.stop, &self.disconnect].into_iter().flatten())
                .find(|s| s.id == a.op_id)
            {
                if s.epoch != request.view_epoch.0 {
                    return Err(RejectCode::StaleView);
                }
                if s.terminal.is_none() || s.token != a.ack_token {
                    return Err(RejectCode::InvalidRequest);
                }
            } else {
                general.push(a.clone());
            }
        }
        if !general.is_empty() {
            self.ledger.ack(window, &AckRequest { view_epoch: request.view_epoch, acknowledgements: general })?;
        }
        Ok(())
    }
    pub fn begin_shutdown(&mut self) -> Vec<Command> {
        if self.shutting_down {
            return Vec::new();
        }
        self.shutting_down = true;
        self.reduce(Input::WindowClosing)
    }
}

#[cfg(test)]
mod wire_budget_tests {
    use super::*;
    #[test]
    fn actual_utf8_escaping_and_body_proof_are_charged_exactly() {
        let mut c = Controller::new(1, 0);
        c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
        let sequence = c.next_sequence();
        let e = c.envelope(
            sequence,
            UiEvent::MessageDelta {
                message: MessageView {
                    handle: opaque(),
                    role: Role::Assistant,
                    content: DisplayText::Text { text: "한글\n\"\\".repeat(900) },
                },
            },
        );
        assert!(c.reserve_message(e, false));
        let event = c.drain().pop().unwrap();
        let body = serde_json::to_vec(&event).unwrap();
        let without_proof = serde_json::to_vec(&event.envelope).unwrap();
        assert!(body.len() > 8192);
        assert!(body.len() > without_proof.len() + 32);
        assert_eq!(c.outstanding(), (body.len(), 1));
        let r = ChannelAckRequest {
            view_epoch: event.envelope.view_epoch,
            attach_generation: event.envelope.attach_generation,
            receipts: vec![ChannelReceipt { seq: event.envelope.seq, receipt_token: event.receipt_token }],
        };
        assert!(c.channel_ack(2, r.clone()).code.is_some());
        assert_eq!(c.outstanding(), (body.len(), 1));
        assert!(c.channel_ack(1, r).acknowledged);
        assert_eq!(c.outstanding(), (0, 0));
    }
}

#[cfg(test)]
mod safety_lifetime_tests {
    use super::*;
    fn snapshot(c: &mut Controller) -> Snapshot {
        c.snapshot(100).unwrap()
    }
    #[test]
    fn disconnect_is_shared_with_renderer_but_new_lifetime_gets_new_id_and_preserves_old_token() {
        let mut c = Controller::new(1, 0);
        c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
        let a = c.native_safety(true).unwrap();
        assert!(c.native_safety(true).is_none());
        c.complete(a.op_id, Outcome::Completed, None);
        let s = snapshot(&mut c);
        let token = s.operations.iter().find(|o| o.op_id == a.op_id).unwrap().terminal.as_ref().unwrap().ack_token;
        let before = c.connection_lifetime;
        c.reduce(Input::Restored(vec![]));
        assert_eq!(c.connection_lifetime, before);
        assert!(c.native_safety(true).is_none());
        // New real connection generation: synthetic reducer inputs, no engine process.
        let folder = rf_code_state::Folder {
            path: "/synthetic".into(),
            identity: rf_code_state::FolderIdentity {
                dev: "1".into(),
                ino: "2".into(),
                birth_sec: "3".into(),
                birth_nsec: 0,
            },
        };
        c.reduce(Input::OpenFolder { folder, now_ms: 1 });
        c.reduce(Input::SavesFlushed { ok: true });
        let old_request = ActionRequest {
            context: ActionContext {
                view_epoch: c.ledger.epoch(),
                client_action_id: Token::new(&format!("{}.safety.2", s.replay_namespace.as_str())).unwrap(),
                target_handle: c.window_handle,
                revision: s.revision,
            },
        };
        let (stale, work) = c.dispatch(1, UiCommand::ConnectionDisconnect(old_request), 99);
        assert!(matches!(stale, OperationReceipt::Rejected { code: RejectCode::StaleTarget, .. }));
        assert!(work.is_none());
        let b = c.native_safety(true).unwrap();
        assert_ne!(a.op_id, b.op_id);
        let s = snapshot(&mut c);
        let request = ActionRequest {
            context: ActionContext {
                view_epoch: c.ledger.epoch(),
                client_action_id: Token::new(&format!("{}.safety.3", s.replay_namespace.as_str())).unwrap(),
                target_handle: c.window_handle,
                revision: c.revision(),
            },
        };
        let (receipt, work) = c.dispatch(1, UiCommand::ConnectionDisconnect(request), 100);
        assert_eq!(receipt.op_id(), Some(b.op_id));
        assert!(work.is_none());
        c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
        let old = snapshot(&mut c).operations.into_iter().find(|o| o.op_id == a.op_id).unwrap().terminal.unwrap();
        assert_eq!(old.ack_token, token);
        let ack = AckRequest {
            view_epoch: c.ledger.epoch(),
            acknowledgements: vec![Acknowledgement { op_id: a.op_id, ack_token: token }],
        };
        assert!(c.ack(1, ack.clone()).acknowledged);
        assert!(c.ack(1, ack).acknowledged);
    }
    #[test]
    fn reconnect_in_the_same_engine_generation_renews_disconnect_but_status_refresh_does_not() {
        use rf_code_state::{EngineEvent, ReplyBody};
        let mut c = Controller::new(1, 0);
        c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
        let folder = rf_code_state::Folder {
            path: "/synthetic".into(),
            identity: rf_code_state::FolderIdentity {
                dev: "1".into(),
                ino: "2".into(),
                birth_sec: "3".into(),
                birth_nsec: 0,
            },
        };
        c.reduce(Input::OpenFolder { folder: folder.clone(), now_ms: 0 });
        let out = c.reduce(Input::SavesFlushed { ok: true });
        let init =
            out.iter().find_map(|x| if let Command::Initialize { op, .. } = x { Some(*op) } else { None }).unwrap();
        let generation = c.state.generation();
        let out = c.reduce(Input::Engine {
            generation,
            event: EngineEvent::Reply { op: init, result: Ok(ReplyBody::Initialized) },
        });
        let workspace =
            out.iter().find_map(|x| if let Command::OpenWorkspace { op, .. } = x { Some(*op) } else { None }).unwrap();
        c.reduce(Input::Engine {
            generation,
            event: EngineEvent::Reply {
                op: workspace,
                result: Ok(ReplyBody::WorkspaceOpened(rf_code_state::WorkspaceInfo { folder, branch: None })),
            },
        });
        let status = |seq, state| Input::Engine {
            generation,
            event: EngineEvent::Connection(rf_code_state::ConnectionStatus {
                seq,
                kind: Some("codex_app_server".into()),
                state,
                code: None,
                model: None,
                key_hint: None,
            }),
        };
        c.reduce(status(1, ConnectionState::Ready));
        let a = c.native_safety(true).unwrap();
        c.complete(a.op_id, Outcome::Failed, Some(FailureCode::OperationFailed));
        c.reduce(status(2, ConnectionState::Ready));
        assert!(c.native_safety(true).is_none());
        c.reduce(status(3, ConnectionState::None));
        c.reduce(status(4, ConnectionState::Ready));
        assert_eq!(c.state.generation(), generation);
        let b = c.native_safety(true).unwrap();
        assert_ne!(a.op_id, b.op_id);
        c.complete(b.op_id, Outcome::Completed, None);
        c.reduce(status(2, ConnectionState::None));
        assert!(c.native_safety(true).is_none(), "stale status cannot invent a new lifetime");
    }
    #[test]
    fn prior_safety_receipts_are_bounded_and_keep_the_original_token() {
        let mut c = Controller::new(1, 0);
        c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
        for lifetime in 0..100 {
            c.connection_lifetime = lifetime;
            let op = c.native_safety(true).unwrap();
            c.complete(op.op_id, Outcome::Completed, None);
            assert!(c.safety_history.len() <= 64);
        }
        assert_eq!(c.safety_history.len(), 64);
        let old = c.safety_history.front().unwrap().clone();
        assert!(
            c.ack(
                1,
                AckRequest {
                    view_epoch: c.ledger.epoch(),
                    acknowledgements: vec![Acknowledgement { op_id: old.id, ack_token: old.token }]
                }
            )
            .acknowledged
        );
    }
}
