use std::collections::HashMap;
use std::sync::Mutex;

use rf_code_state::OpId;

use crate::connection::ConnReply;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind {
    Initialize,
    NewSession,
    Prompt,
    /// `_rf/session/close` (answers `{}`).
    CloseSession,
    /// `_rf/session/list`.
    ListSessions,
    /// `_rf/workspace/open` (G4-B).
    OpenWorkspace,
    /// `_rf/workspace/refresh` (G4-B).
    RefreshWorkspace,
    /// A G4-C connection request and the result it expects.
    Connection(ConnReply),
}

#[derive(Clone, Copy, Debug)]
pub struct Pending {
    pub op: OpId,
    pub kind: PendingKind,
}

#[derive(Debug)]
struct Inner {
    next_id: u64,
    entries: HashMap<u64, Pending>,
}

/// Wire-id to `OpId` correlation. Ids count from 0, like RFEngineKit; the state never sees them.
#[derive(Debug)]
pub struct PendingState {
    inner: Mutex<Inner>,
}

impl PendingState {
    pub fn new() -> Self {
        Self { inner: Mutex::new(Inner { next_id: 0, entries: HashMap::new() }) }
    }

    pub fn allocate(&self, op: OpId, kind: PendingKind) -> u64 {
        let mut inner = self.inner.lock().expect("pending mutex poisoned");
        let id = inner.next_id;
        inner.next_id += 1;
        inner.entries.insert(id, Pending { op, kind });
        id
    }

    pub fn remove(&self, id: u64) -> Option<Pending> {
        self.inner.lock().expect("pending mutex poisoned").entries.remove(&id)
    }
}

impl Default for PendingState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_count_from_zero_and_remove_once() {
        let pending = PendingState::new();
        assert_eq!(pending.allocate(OpId(1), PendingKind::Initialize), 0);
        assert_eq!(pending.allocate(OpId(2), PendingKind::Prompt), 1);
        assert_eq!(pending.remove(0).unwrap().op, OpId(1));
        assert!(pending.remove(0).is_none());
        assert_eq!(pending.remove(1).unwrap().op, OpId(2));
    }
}
