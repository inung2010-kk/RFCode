//! One window mutation lane. No original command bodies, paths or results are retained here.
use crate::dto::*;
use std::mem::size_of;

pub const KEY_LIMIT: usize = 256;
pub const ACTIVE_LIMIT: usize = 8;
pub const BYTE_LIMIT: usize = 262_144;
pub const CONTROL_RESERVE: usize = 32_768;
pub const ACTION_WINDOW: u64 = 64;
const RECENT: usize = 64;

#[derive(Clone, Copy)]
struct Key {
    id: ActionId,
    digest: [u8; 32],
    slot: usize,
}
#[derive(Clone, Copy)]
struct Operation {
    id: Handle,
    kind: OperationKind,
    target: Handle,
    digest: [u8; 32],
    phase: Phase,
    terminal: Option<(Outcome, Option<FailureCode>)>,
    settled_sequence: u64,
    settled_order: u64,
    ack: Option<(u64, u64, AckToken)>,
}
#[derive(Clone, Copy)]
struct Acked {
    id: Handle,
    epoch: u64,
    token: AckToken,
}
#[derive(Clone, Copy)]
struct Rejected {
    id: ActionId,
}

pub struct Ledger {
    window: u64,
    epoch: u64,
    namespace: Namespace,
    high: u64,
    used: u64,
    keys: Vec<Key>,
    ops: Vec<Option<Operation>>,
    recent: Vec<Acked>,
    rejected: Vec<Rejected>,
    rate_times: [u64; 120],
    rate_len: usize,
    rate_next: usize,
    tokens: u64,
    last_ms: u64,
    terminal_order: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    New(Handle),
    Replay(Handle),
}
impl Admission {
    pub fn id(self) -> Handle {
        match self {
            Self::New(id) | Self::Replay(id) => id,
        }
    }
}
impl Ledger {
    pub fn new(window: u64, now_ms: u64) -> Self {
        let ledger = Self {
            window,
            epoch: 0,
            namespace: opaque(),
            high: 0,
            used: 0,
            keys: Vec::with_capacity(KEY_LIMIT),
            ops: vec![None; KEY_LIMIT],
            recent: Vec::with_capacity(RECENT),
            rejected: Vec::with_capacity(RECENT),
            rate_times: [0; 120],
            rate_len: 0,
            rate_next: 0,
            tokens: 8000,
            last_ms: now_ms,
            terminal_order: 0,
        };
        assert!(ledger.general_bytes() <= BYTE_LIMIT - CONTROL_RESERVE);
        assert!(ledger.control_bytes() <= CONTROL_RESERVE);
        ledger
    }
    pub fn epoch(&self) -> Decimal {
        Decimal(self.epoch)
    }
    pub fn namespace(&self) -> Namespace {
        self.namespace
    }
    pub fn next(&self) -> Option<Decimal> {
        self.high.checked_add(1).map(Decimal)
    }
    pub fn attach(&mut self, window: u64) -> Result<Decimal, RejectCode> {
        if window != self.window {
            return Err(RejectCode::StaleView);
        }
        self.epoch = self.epoch.checked_add(1).ok_or(RejectCode::Unavailable)?;
        for op in self.ops.iter_mut().flatten() {
            if let Some((_, _, token)) = op.ack {
                op.ack = Some((self.epoch, 0, token));
            }
            if op.terminal.is_some() {
                op.settled_sequence = 0;
            }
        }
        for recent in &mut self.recent {
            recent.epoch = self.epoch;
        }
        Ok(self.epoch())
    }
    pub fn validate_view(&self, window: u64, epoch: Decimal) -> Result<(), RejectCode> {
        if window != self.window || epoch.0 != self.epoch || epoch.0 == 0 { Err(RejectCode::StaleView) } else { Ok(()) }
    }
    pub fn general_bytes(&self) -> usize {
        self.keys.capacity() * size_of::<Key>() + self.ops.capacity() * size_of::<Option<Operation>>()
    }
    pub fn control_bytes(&self) -> usize {
        size_of::<Self>()
            + self.recent.capacity() * size_of::<Acked>()
            + self.rejected.capacity() * size_of::<Rejected>()
    }
    pub fn allocated_bytes(&self) -> usize {
        self.general_bytes() + self.control_bytes()
    }
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }
    pub fn active(&self) -> usize {
        self.ops.iter().flatten().filter(|o| o.terminal.is_none()).count()
    }
    fn number(&self, key: ActionId) -> Result<u64, RejectCode> {
        let (namespace, text) = key.as_str().split_once('.').ok_or(RejectCode::InvalidRequest)?;
        if namespace != self.namespace.as_str() {
            return Err(RejectCode::StaleView);
        }
        let n = text.parse::<u64>().map_err(|_| RejectCode::InvalidRequest)?;
        if n == 0 || n.to_string() != text {
            return Err(RejectCode::InvalidRequest);
        }
        Ok(n)
    }
    fn consume(&mut self, n: u64) -> Result<(), RejectCode> {
        if self.high == u64::MAX {
            return Err(RejectCode::Unavailable);
        }
        if n <= self.high.saturating_sub(ACTION_WINDOW) {
            return Err(RejectCode::StaleTarget);
        }
        if n > self.high.saturating_add(ACTION_WINDOW) {
            return Err(RejectCode::InvalidRequest);
        }
        if n <= self.high {
            let bit = 1u64 << (self.high - n);
            if self.used & bit != 0 {
                return Err(RejectCode::StaleTarget);
            }
            self.used |= bit;
        } else {
            let delta = n - self.high;
            self.used = if delta == 64 { 1 } else { (self.used << delta) | 1 };
            self.high = n;
        }
        Ok(())
    }
    fn charge(&mut self, now: u64) -> Result<(), RejectCode> {
        if now < self.last_ms {
            return Err(RejectCode::InvalidRequest);
        }
        self.tokens = self.tokens.saturating_add((now - self.last_ms).saturating_mul(4)).min(8000);
        self.last_ms = now;
        if self.tokens < 1000 {
            return Err(RejectCode::RateLimited);
        }
        self.tokens -= 1000;
        if self.rate_len == 120 && now.saturating_sub(self.rate_times[self.rate_next]) < 60_000 {
            return Err(RejectCode::RateLimited);
        }
        self.rate_times[self.rate_next] = now;
        self.rate_next = (self.rate_next + 1) % 120;
        self.rate_len = (self.rate_len + 1).min(120);
        Ok(())
    }
    fn remember_rejection(&mut self, id: ActionId) {
        if self.rejected.len() == RECENT {
            self.rejected.remove(0);
        }
        self.rejected.push(Rejected { id });
    }
    /// Lookup/digest precede stale revision gates. New candidate numbers are consumed before admission.
    pub fn admit(
        &mut self,
        window: u64,
        command: &UiCommand,
        now: u64,
        gate: Result<(), RejectCode>,
    ) -> Result<Admission, RejectCode> {
        let c = command.context();
        self.validate_view(window, c.view_epoch)?;
        command.validate()?;
        if command.is_safety() {
            return Err(RejectCode::InvalidRequest);
        }
        let digest = command.digest()?;
        if let Some(key) = self.keys.iter().find(|k| k.id == c.client_action_id) {
            if key.digest != digest {
                return Err(RejectCode::InvalidRequest);
            }
            return Ok(Admission::Replay(self.ops[key.slot].as_ref().expect("key slot").id));
        }
        let n = self.number(c.client_action_id)?;
        self.consume(n)?;
        let result = self.admit_consumed(command, digest, now, gate);
        if result.is_err() {
            self.remember_rejection(c.client_action_id);
        }
        result
    }
    fn admit_consumed(
        &mut self,
        command: &UiCommand,
        digest: [u8; 32],
        now: u64,
        gate: Result<(), RejectCode>,
    ) -> Result<Admission, RejectCode> {
        self.charge(now)?;
        let equivalent = self.ops.iter().enumerate().filter_map(|(i, x)| x.as_ref().map(|o| (i, o))).find(|(_, o)| {
            o.terminal.is_none() && o.kind == command.kind() && o.target == command.context().target_handle
        });
        if equivalent.is_none() && gate == Err(RejectCode::Busy) {
            return Err(RejectCode::Busy);
        }
        if self.keys.len() >= KEY_LIMIT || self.allocated_bytes() > BYTE_LIMIT {
            return Err(RejectCode::Capacity);
        }
        let c = command.context();
        let kind = command.kind();
        if let Some((slot, op)) = equivalent {
            if op.digest != digest {
                return Err(RejectCode::Busy);
            }
            let id = op.id;
            self.keys.push(Key { id: c.client_action_id, digest, slot });
            return Ok(Admission::Replay(id));
        }
        gate?;
        if self.active() >= ACTIVE_LIMIT {
            return Err(RejectCode::Capacity);
        }
        let slot = self.ops.iter().position(Option::is_none).ok_or(RejectCode::Capacity)?;
        let id = opaque();
        self.ops[slot] = Some(Operation {
            id,
            kind,
            target: c.target_handle,
            digest,
            phase: Phase::Queued,
            terminal: None,
            settled_sequence: 0,
            settled_order: 0,
            ack: None,
        });
        self.keys.push(Key { id: c.client_action_id, digest, slot });
        Ok(Admission::New(id))
    }
    pub fn presented(&mut self, id: Handle) {
        if let Some(op) = self.ops.iter_mut().flatten().find(|o| o.id == id && o.terminal.is_none()) {
            op.phase = Phase::Presented;
        }
    }
    pub fn settle(&mut self, id: Handle, outcome: Outcome, failure: Option<FailureCode>, sequence: u64) -> bool {
        if (outcome == Outcome::Failed) != failure.is_some() {
            return false;
        }
        let Some(op) = self.ops.iter_mut().flatten().find(|o| o.id == id && o.terminal.is_none()) else { return false };
        self.terminal_order = self.terminal_order.saturating_add(1);
        op.phase = Phase::Settled;
        op.terminal = Some((outcome, failure));
        op.settled_sequence = sequence;
        op.settled_order = self.terminal_order;
        true
    }
    fn view(op: &mut Operation, epoch: u64, sequence: u64, ids: Vec<ActionId>) -> OperationView {
        let terminal = op.terminal.map(|(outcome, failure_code)| {
            let metadata = op.ack.get_or_insert_with(|| (epoch, sequence, opaque()));
            if metadata.0 != epoch || metadata.1 == 0 {
                metadata.0 = epoch;
                metadata.1 = sequence;
            }
            let (_, _, token) = *metadata;
            Settled { op_id: op.id, kind: op.kind, outcome, failure_code, ack_token: token }
        });
        OperationView { op_id: op.id, kind: op.kind, phase: op.phase, client_action_ids: ids, terminal }
    }
    pub fn views(&mut self, sequence: u64) -> Vec<OperationView> {
        let mut views = Vec::new();
        for (slot, op) in self.ops.iter_mut().enumerate() {
            if let Some(op) = op {
                let ids = self.keys.iter().filter(|k| k.slot == slot).map(|k| k.id).collect();
                views.push(Self::view(op, self.epoch, sequence, ids));
            }
        }
        views
    }
    pub fn terminal(&mut self, id: Handle, sequence: u64) -> Option<Settled> {
        let op = self.ops.iter_mut().flatten().find(|o| o.id == id && o.terminal.is_some())?;
        Self::view(op, self.epoch, sequence, Vec::new()).terminal
    }
    pub fn rejected_actions(&self) -> Vec<RejectedAction> {
        self.rejected.iter().map(|r| RejectedAction { client_action_id: r.id, not_executed: true }).collect()
    }
    pub fn ack(&mut self, window: u64, request: &AckRequest) -> Result<(), RejectCode> {
        self.validate_view(window, request.view_epoch)?;
        if request.acknowledgements.is_empty()
            || request.acknowledgements.len() > 64
            || serde_json::to_vec(request).map_err(|_| RejectCode::InvalidRequest)?.len() > 24 * 1024
        {
            return Err(RejectCode::InvalidRequest);
        }
        for (index, a) in request.acknowledgements.iter().enumerate() {
            if request.acknowledgements[..index].iter().any(|b| b.op_id == a.op_id) {
                return Err(RejectCode::InvalidRequest);
            }
            if self.recent.iter().any(|r| r.id == a.op_id && r.epoch == self.epoch && r.token == a.ack_token) {
                continue;
            }
            let op = self.ops.iter().flatten().find(|o| o.id == a.op_id).ok_or(RejectCode::StaleTarget)?;
            let (epoch, sequence, token) = op.ack.ok_or(RejectCode::InvalidRequest)?;
            if epoch != self.epoch {
                return Err(RejectCode::StaleView);
            }
            if op.terminal.is_none() || sequence == 0 || token != a.ack_token || op.settled_sequence > sequence {
                return Err(RejectCode::InvalidRequest);
            }
        }
        // Whole batch validated before any reclamation. Oldest settlement is reclaimed first.
        let mut slots: Vec<usize> = self
            .ops
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                o.as_ref().filter(|o| request.acknowledgements.iter().any(|a| a.op_id == o.id)).map(|_| i)
            })
            .collect();
        slots.sort_by_key(|i| (self.ops[*i].as_ref().expect("slot").settled_order, *i));
        for slot in slots {
            let op = self.ops[slot].take().expect("validated slot");
            let (epoch, _, token) = op.ack.expect("validated ack");
            if self.recent.len() == RECENT {
                self.recent.remove(0);
            }
            self.recent.push(Acked { id: op.id, epoch, token });
            self.keys.retain(|k| k.slot != slot);
        }
        Ok(())
    }
}
