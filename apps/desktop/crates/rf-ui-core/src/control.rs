//! Snapshot generation has one owner and one coalesced request. Large invoke output has lifetime credit.
use crate::{dto::*, projection::Envelope};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
pub const SNAPSHOT_BYTES: usize = 260096;
pub const OUTPUT_BYTES: usize = 262144;
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MarkerState {
    Reserved,
    SendAttempted,
    RecoveryNeeded,
}
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlReply {
    pub channel_state: ChannelState,
    pub marker_state: MarkerState,
    pub envelope: Option<Box<Envelope>>,
    pub code: Option<RejectCode>,
    pub retry_after_ms: Option<Decimal>,
}
impl ControlReply {
    pub fn rejected(code: RejectCode, state: ChannelState, retry: Option<u64>) -> Self {
        Self {
            channel_state: state,
            marker_state: if state == ChannelState::ReplaceRequired {
                MarkerState::RecoveryNeeded
            } else {
                MarkerState::Reserved
            },
            envelope: None,
            code: Some(code),
            retry_after_ms: retry.map(Decimal),
        }
    }
}
struct Budget {
    full: usize,
    next_at: u64,
    attach_at: u64,
    backoff: u64,
}
pub struct ControlLane {
    active: AtomicBool,
    pending: AtomicBool,
    budget: Mutex<Budget>,
}
pub struct Permit {
    lane: Arc<ControlLane>,
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.lane.active.store(false, Ordering::Release);
    }
}
impl ControlLane {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            budget: Mutex::new(Budget { full: 0, next_at: 0, attach_at: 0, backoff: 250 }),
        })
    }
    pub fn enter(self: &Arc<Self>, now: u64, invoke: bool, attach: bool) -> Result<Permit, ControlReply> {
        if self.active.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            self.pending.store(true, Ordering::Release);
            return Err(ControlReply::rejected(RejectCode::Busy, ChannelState::Saturated, None));
        }
        let permit = Permit { lane: self.clone() };
        let mut b = self
            .budget
            .lock()
            .map_err(|_| ControlReply::rejected(RejectCode::Unavailable, ChannelState::ReplaceRequired, None))?;
        if invoke && b.full >= 4 {
            return Err(ControlReply::rejected(RejectCode::Capacity, ChannelState::ReplaceRequired, None));
        }
        let next = if attach { b.next_at.max(b.attach_at) } else { b.next_at };
        if now < next {
            return Err(ControlReply::rejected(RejectCode::RateLimited, ChannelState::Saturated, Some(next - now)));
        }
        b.next_at = now.saturating_add(250);
        if attach {
            b.attach_at = now.saturating_add(b.backoff);
            b.backoff = b.backoff.saturating_mul(2).min(30000);
        }
        if invoke {
            b.full += 1;
        }
        drop(b);
        Ok(permit)
    }
    pub fn progress(&self) {
        if let Ok(mut b) = self.budget.lock() {
            b.backoff = 250;
        }
    }
    pub fn pending(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
    pub fn destroyed(&self) {
        if let Ok(mut b) = self.budget.lock() {
            *b = Budget { full: 0, next_at: 0, attach_at: 0, backoff: 250 };
        }
        self.pending.store(false, Ordering::Release);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_active_one_flag_and_drop_cleanup() {
        let c = ControlLane::new();
        let p = c.enter(0, true, true).unwrap_or_else(|_| panic!("first"));
        for _ in 0..100 {
            assert!(c.enter(100, true, true).is_err());
        }
        assert!(c.pending());
        assert!(!c.pending());
        drop(p);
        assert!(c.enter(1000, true, true).is_ok());
    }
    #[test]
    fn invoke_quota_does_not_refill_with_progress_or_reattach() {
        let c = ControlLane::new();
        for i in 0..4 {
            drop(c.enter(i * 31000, true, true).unwrap_or_else(|_| panic!("quota")));
            c.progress();
        }
        assert!(matches!(
            c.enter(999999, true, true),
            Err(ControlReply { channel_state: ChannelState::ReplaceRequired, .. })
        ));
        assert!(c.enter(999999, false, false).is_ok());
        c.destroyed();
        assert!(c.enter(0, true, true).is_ok());
    }
    #[test]
    fn backoff_rate_and_small_failure_are_bounded() {
        let c = ControlLane::new();
        drop(c.enter(0, true, true).unwrap_or_else(|_| panic!("first")));
        let e = c.enter(249, true, true).err().unwrap();
        assert!(serde_json::to_vec(&e).unwrap().len() <= 512);
        assert_eq!(e.retry_after_ms, Some(Decimal(1)));
        drop(c.enter(250, true, true).unwrap_or_else(|_| panic!("second")));
        assert!(c.enter(749, true, true).is_err());
        assert!(c.enter(750, true, true).is_ok());
    }
}
