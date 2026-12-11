//! Native-only display replacement. Domain ownership, engine and native pending are untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub number: u64,
    pub alternate: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Creating,
    AwaitingDestroy,
    CleaningNew,
    Failed,
}
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub old: Identity,
    pub new: Identity,
}
pub struct Recovery {
    active: Identity,
    phase: Phase,
    plan: Option<Plan>,
    next: u64,
    automatic_used: bool,
}
impl Default for Recovery {
    fn default() -> Self {
        Self::new()
    }
}
impl Recovery {
    pub fn new() -> Self {
        Self {
            active: Identity { number: 1, alternate: false },
            phase: Phase::Idle,
            plan: None,
            next: 1,
            automatic_used: false,
        }
    }
    pub fn active(&self) -> Option<Identity> {
        matches!(self.phase, Phase::Idle).then_some(self.active)
    }
    pub fn plan(&self) -> Option<Plan> {
        self.plan
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn begin(&mut self, manual: bool) -> Option<Plan> {
        if !matches!(self.phase, Phase::Idle | Phase::Failed) || self.plan.is_some() || (!manual && self.automatic_used)
        {
            return None;
        }
        let number = self.next.checked_add(1)?;
        self.next = number;
        if !manual {
            self.automatic_used = true;
        }
        let plan = Plan { old: self.active, new: Identity { number, alternate: !self.active.alternate } };
        self.plan = Some(plan);
        self.phase = Phase::Creating;
        Some(plan)
    }
    /// A manual retry reuses the existing plan and never reserves a third WebView.
    pub fn retry_destroy(&self, manual: bool) -> Option<Plan> {
        if manual && self.phase == Phase::AwaitingDestroy { self.plan } else { None }
    }
    pub fn registration_failed(&mut self) {
        if self.phase == Phase::Creating {
            self.phase = Phase::CleaningNew;
        }
    }
    pub fn retry_creation_cleanup(&self, manual: bool) -> Option<Identity> {
        if manual && self.phase == Phase::CleaningNew { self.plan.map(|p| p.new) } else { None }
    }
    pub fn failed_new_destroyed(&mut self, identity: Identity, observed: bool, absent: bool) -> bool {
        if self.phase != Phase::CleaningNew || !observed || !absent || !self.plan.is_some_and(|p| p.new == identity) {
            return false;
        }
        self.plan = None;
        self.phase = Phase::Failed;
        true
    }
    pub fn created(&mut self, identity: Identity) -> bool {
        if self.phase != Phase::Creating || !self.plan.is_some_and(|p| p.new == identity) {
            return false;
        }
        self.phase = Phase::AwaitingDestroy;
        true
    }
    pub fn creation_failed(&mut self) {
        if self.phase == Phase::Creating {
            self.plan = None;
            self.phase = Phase::Failed;
        }
    }
    /// The adapter calls this only after the native Destroyed event AND manager absence.
    pub fn destroyed(
        &mut self,
        identity: Identity,
        observed_destroyed: bool,
        manager_absent: bool,
    ) -> Option<Identity> {
        if self.phase != Phase::AwaitingDestroy || !observed_destroyed || !manager_absent {
            return None;
        }
        let p = self.plan?;
        if p.old != identity {
            return None;
        }
        self.active = p.new;
        self.plan = None;
        self.phase = Phase::Idle;
        Some(self.active)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_native_replacement_max_two_live_and_one_automatic() {
        let mut r = Recovery::new();
        let p = r.begin(false).unwrap();
        assert!(r.active().is_none());
        assert!(r.begin(true).is_none());
        assert!(r.created(p.new));
        assert!(r.begin(true).is_none());
        assert!(r.destroyed(p.old, false, true).is_none());
        assert!(r.destroyed(p.old, true, false).is_none());
        assert_eq!(r.destroyed(p.old, true, true), Some(p.new));
        assert!(r.begin(false).is_none());
        let q = r.begin(true).unwrap();
        assert!(q.new.number > p.new.number);
        assert!(r.active().is_none());
    }
    #[test]
    fn creation_failure_is_explicit_and_cannot_loop_automatically() {
        let mut r = Recovery::new();
        r.begin(false).unwrap();
        r.creation_failed();
        assert_eq!(r.phase(), Phase::Failed);
        assert!(r.begin(false).is_none());
        assert!(r.begin(true).is_some());
    }
    #[test]
    fn wrong_destroyed_identity_cannot_promote_or_erase_debt() {
        let mut r = Recovery::new();
        let p = r.begin(true).unwrap();
        r.created(p.new);
        assert!(r.destroyed(p.new, true, true).is_none());
        assert_eq!(r.phase(), Phase::AwaitingDestroy);
        assert!(r.begin(true).is_none());
    }
    #[test]
    fn manual_destroy_retry_preserves_two_views_and_does_not_refund_without_evidence() {
        let mut r = Recovery::new();
        let p = r.begin(false).unwrap();
        r.created(p.new);
        assert!(r.retry_destroy(false).is_none());
        for _ in 0..3 {
            let retry = r.retry_destroy(true).unwrap();
            assert_eq!(retry.old, p.old);
            assert_eq!(retry.new, p.new);
            assert!(r.destroyed(retry.old, false, false).is_none());
            assert!(r.begin(true).is_none());
            assert!(r.active().is_none());
        }
        assert_eq!(r.destroyed(p.old, true, true), Some(p.new));
        assert!(r.retry_destroy(true).is_none());
    }
    #[test]
    fn registration_failure_retries_new_cleanup_without_third_view_or_old_debt_refund() {
        let mut r = Recovery::new();
        let p = r.begin(false).unwrap();
        r.registration_failed();
        assert_eq!(r.phase(), Phase::CleaningNew);
        assert!(r.begin(true).is_none());
        assert!(r.retry_creation_cleanup(false).is_none());
        assert_eq!(r.retry_creation_cleanup(true), Some(p.new));
        assert!(!r.failed_new_destroyed(p.new, false, true));
        assert!(!r.failed_new_destroyed(p.new, true, false));
        assert!(!r.failed_new_destroyed(p.old, true, true));
        assert!(r.failed_new_destroyed(p.new, true, true));
        assert!(r.active().is_none());
        assert!(r.begin(false).is_none());
        let next = r.begin(true).unwrap();
        assert_eq!(next.old, p.old);
        assert!(next.new.number > p.new.number);
    }
}
