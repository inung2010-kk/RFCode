//! Only a token carried inside a channel body can reclaim that body's reservation.
use crate::dto::{ChannelAckRequest, ChannelState, Decimal, ReceiptToken, RejectCode};
use std::{collections::VecDeque, io::Read};
pub const MAX_BYTES: usize = 1_048_576;
pub const MAX_MESSAGES: usize = 64;
pub const MARKER_RESERVE: usize = 1024;
struct Sent {
    seq: u64,
    bytes: usize,
    token: ReceiptToken,
}
pub struct Credit {
    replace_required: bool,
    generation: u64,
    sent: VecDeque<Sent>,
    bytes: usize,
    retired_bytes: usize,
    retired_count: usize,
    dirty: bool,
    marker_sent: bool,
    attached: bool,
}
impl Default for Credit {
    fn default() -> Self {
        Self::new()
    }
}
impl Credit {
    pub fn new() -> Self {
        Self {
            replace_required: false,
            generation: 0,
            sent: VecDeque::with_capacity(MAX_MESSAGES),
            bytes: 0,
            retired_bytes: 0,
            retired_count: 0,
            dirty: false,
            marker_sent: false,
            attached: false,
        }
    }
    pub fn can_attach(&self) -> bool {
        let (b, n) = self.outstanding();
        b <= MAX_BYTES - MARKER_RESERVE && n < MAX_MESSAGES
    }
    pub fn attach(&mut self, generation: Decimal) -> Result<(), RejectCode> {
        if self.replace_required || !self.can_attach() {
            return Err(RejectCode::Capacity);
        }
        self.retired_bytes += self.bytes;
        self.retired_count += self.sent.len();
        self.sent.clear();
        self.bytes = 0;
        self.generation = generation.0;
        self.dirty = false;
        self.marker_sent = false;
        self.attached = true;
        Ok(())
    }
    pub fn outstanding(&self) -> (usize, usize) {
        (self.retired_bytes + self.bytes, self.retired_count + self.sent.len())
    }
    pub fn fits_snapshot(&self, bytes: usize) -> bool {
        let (b, n) = self.outstanding();
        b.saturating_add(bytes) <= MAX_BYTES - MARKER_RESERVE && n < MAX_MESSAGES - 1
    }
    pub fn required_snapshot(&mut self, bytes: usize) -> bool {
        if !self.fits_snapshot(bytes) {
            self.replace_required = true;
            return false;
        }
        true
    }
    pub fn state(&self) -> ChannelState {
        let (b, n) = self.outstanding();
        if self.replace_required
            || !self.can_attach()
            || (!self.attached && b > 0)
            || (self.retired_count > 0 && (n >= MAX_MESSAGES - 1 || b > MAX_BYTES - MARKER_RESERVE - 262144))
        {
            ChannelState::ReplaceRequired
        } else if self.dirty {
            ChannelState::Saturated
        } else {
            ChannelState::Ok
        }
    }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
    pub fn marker_sent(&self) -> bool {
        self.marker_sent
    }
    pub fn delivered_snapshot(&mut self) {
        self.dirty = false;
        self.marker_sent = false;
    }
    pub fn suspend(&mut self) {
        self.attached = false;
    }
    pub fn destroyed(&mut self) {
        *self = Self::new();
    }
    pub fn reserve(&mut self, seq: u64, bytes: usize, marker: bool) -> Result<Option<ReceiptToken>, RejectCode> {
        if !self.attached || (!marker && self.replace_required) {
            return Ok(None);
        }
        let (total, count) = self.outstanding();
        let (bl, cl) = if marker { (MAX_BYTES, MAX_MESSAGES) } else { (MAX_BYTES - MARKER_RESERVE, MAX_MESSAGES - 1) };
        if (!marker && self.dirty)
            || (marker && self.marker_sent)
            || bytes == 0
            || self.sent.back().is_some_and(|s| seq <= s.seq)
            || total.saturating_add(bytes) > bl
            || count >= cl
        {
            if !marker {
                self.dirty = true;
            }
            return Ok(None);
        }
        let mut rng = std::fs::File::open("/dev/urandom").map_err(|_| RejectCode::Unavailable)?;
        let token = loop {
            let mut bytes = [0; 16];
            rng.read_exact(&mut bytes).map_err(|_| RejectCode::Unavailable)?;
            let token = ReceiptToken::from_entropy(bytes);
            if !self.sent.iter().any(|s| s.token.constant_eq(&token)) {
                break token;
            }
        };
        self.bytes += bytes;
        self.sent.push_back(Sent { seq, bytes, token });
        if marker {
            self.marker_sent = true;
        }
        Ok(Some(token))
    }
    pub fn ack(&mut self, r: &ChannelAckRequest) -> Result<(), RejectCode> {
        if !self.attached || r.attach_generation.0 != self.generation || r.view_epoch.0 != self.generation {
            return Err(RejectCode::StaleView);
        }
        if r.receipts.is_empty() || r.receipts.len() > 32 {
            return Err(RejectCode::InvalidRequest);
        }
        for (i, a) in r.receipts.iter().enumerate() {
            if r.receipts[..i].iter().any(|b| b.seq == a.seq || b.receipt_token.constant_eq(&a.receipt_token)) {
                return Err(RejectCode::InvalidRequest);
            }
            let mut found = false;
            for sent in &self.sent {
                let valid = sent.token.constant_eq(&a.receipt_token);
                found |= sent.seq == a.seq.0 && valid;
            }
            if !found {
                return Err(RejectCode::InvalidRequest);
            }
        }
        self.sent.retain(|sent| {
            let remove = r.receipts.iter().any(|a| a.seq.0 == sent.seq);
            if remove {
                self.bytes -= sent.bytes;
            }
            !remove
        });
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::ChannelReceipt;
    fn ack(g: u64, seq: u64, token: ReceiptToken) -> ChannelAckRequest {
        ChannelAckRequest {
            view_epoch: Decimal(g),
            attach_generation: Decimal(g),
            receipts: vec![ChannelReceipt { seq: Decimal(seq), receipt_token: token }],
        }
    }
    #[test]
    fn stalled_renderer_large_messages_and_marker_are_bounded() {
        let mut c = Credit::new();
        c.attach(Decimal(1)).unwrap();
        for n in 1..=10000 {
            let _ = c.reserve(n, 8192, false).unwrap();
            let (b, k) = c.outstanding();
            assert!(b <= MAX_BYTES && k <= MAX_MESSAGES);
        }
        assert_eq!(c.outstanding(), (63 * 8192, 63));
        let token = c.reserve(10001, 512, true).unwrap().unwrap();
        assert!(c.reserve(10002, 512, true).unwrap().is_none());
        assert_eq!(c.outstanding(), (63 * 8192 + 512, 64));
        c.ack(&ack(1, 10001, token)).unwrap();
        assert_eq!(c.outstanding(), (63 * 8192, 63));
    }
    #[test]
    fn byte_cap_counts_large_fetch_and_does_not_refund_failed_sends() {
        let mut c = Credit::new();
        c.attach(Decimal(7)).unwrap();
        for seq in 1..=3 {
            assert!(c.reserve(seq, 262144, false).unwrap().is_some());
        }
        assert!(c.reserve(4, 262144, false).unwrap().is_none());
        assert!(c.reserve(5, 512, true).unwrap().is_some());
        assert!(c.outstanding().0 <= MAX_BYTES);
    }
    #[test]
    fn individual_proofs_do_not_reclaim_skipped_messages() {
        let mut c = Credit::new();
        c.attach(Decimal(7)).unwrap();
        let a = c.reserve(2, 8192, false).unwrap().unwrap();
        let b = c.reserve(4, 9000, false).unwrap().unwrap();
        assert_eq!(c.ack(&ack(6, 4, b)), Err(RejectCode::StaleView));
        assert_eq!(c.ack(&ack(7, 3, b)), Err(RejectCode::InvalidRequest));
        c.ack(&ack(7, 4, b)).unwrap();
        assert_eq!(c.outstanding(), (8192, 1));
        assert_eq!(c.ack(&ack(7, 4, b)), Err(RejectCode::InvalidRequest));
        assert_eq!(c.outstanding(), (8192, 1));
        c.ack(&ack(7, 2, a)).unwrap();
        assert_eq!(c.outstanding(), (0, 0));
    }
    #[test]
    fn forged_129_acks_without_fetch_reclaim_zero() {
        let mut c = Credit::new();
        c.attach(Decimal(1)).unwrap();
        let fake = ReceiptToken::from_entropy([0; 16]);
        for seq in 1..=129 {
            let _ = c.reserve(seq, 8192, false).unwrap();
            assert_eq!(c.ack(&ack(1, seq, fake)), Err(RejectCode::InvalidRequest));
        }
        assert_eq!(c.outstanding(), (63 * 8192, 63));
    }
    #[test]
    fn batch_is_atomic_and_consumed_other_window_proof_is_rejected() {
        let mut c = Credit::new();
        c.attach(Decimal(1)).unwrap();
        let a = c.reserve(1, 8192, false).unwrap().unwrap();
        let b = c.reserve(2, 8192, false).unwrap().unwrap();
        let mut r = ack(1, 1, a);
        r.receipts.push(ChannelReceipt { seq: Decimal(2), receipt_token: a });
        assert!(c.ack(&r).is_err());
        assert_eq!(c.outstanding(), (16384, 2));
        let mut other = Credit::new();
        other.attach(Decimal(1)).unwrap();
        other.reserve(1, 8192, false).unwrap();
        assert!(other.ack(&ack(1, 1, a)).is_err());
        c.ack(&ack(1, 2, b)).unwrap();
        assert_eq!(c.outstanding(), (8192, 1));
    }
    #[test]
    fn reattach_and_suspend_preserve_debt_and_marker_reservation() {
        let mut c = Credit::new();
        c.attach(Decimal(1)).unwrap();
        let token = c.reserve(2, 262144, false).unwrap().unwrap();
        c.suspend();
        assert!(c.reserve(3, 8192, false).unwrap().is_none());
        c.attach(Decimal(2)).unwrap();
        assert_eq!(c.outstanding(), (262144, 1));
        assert_eq!(c.ack(&ack(1, 2, token)), Err(RejectCode::StaleView));
        for g in 3..100 {
            if c.attach(Decimal(g)).is_ok() {
                c.reserve(2, 262144, false).unwrap();
            }
            assert!(c.outstanding().0 <= MAX_BYTES);
        }
        c.destroyed();
        assert_eq!(c.outstanding(), (0, 0));
        assert!(c.reserve(3, 8192, false).unwrap().is_none());
    }
}

#[cfg(test)]
mod recovery_fit_tests {
    use super::*;
    #[test]
    fn three_unknown_large_messages_force_replacement_even_with_marker_and_invoke_quota() {
        let mut c = Credit::new();
        c.attach(Decimal(1)).unwrap();
        for seq in 1..=3 {
            c.reserve(seq, 262144, false).unwrap().unwrap();
        }
        assert_eq!(c.outstanding(), (786432, 3));
        assert!(!c.required_snapshot(262144));
        assert_eq!(c.state(), ChannelState::ReplaceRequired);
        assert_eq!(c.outstanding(), (786432, 3));
    }
    #[test]
    fn required_exact_remaining_byte_boundary_and_plus_one() {
        let mut c = Credit::new();
        c.attach(Decimal(1)).unwrap();
        c.reserve(1, 8192, false).unwrap().unwrap();
        let free = MAX_BYTES - MARKER_RESERVE - 8192;
        assert!(c.required_snapshot(free));
        assert!(!c.required_snapshot(free + 1));
        assert_eq!(c.state(), ChannelState::ReplaceRequired);
    }
}
