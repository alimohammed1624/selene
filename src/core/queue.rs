// SPDX-License-Identifier: MIT
//! Bookkeeping for one hardware queue. The caller serialises access.

/// The entire private payload of the only command the test engine accepts.
pub const TEST_NOP: u64 = 0x5345_4c45_4e4f_5001;
/// Commands Windows may have in flight on one queue.
pub const MAX_PENDING: u32 = 64;

/// A submission as the user program described it.
pub struct Command {
    pub gpu_address: u64,
    pub length: u32,
    /// The private data, if there were exactly eight bytes of it.
    pub payload: Option<u64>,
}

impl Command {
    pub fn is_test_nop(&self) -> bool {
        self.gpu_address == 0 && self.length == 8 && self.payload == Some(TEST_NOP)
    }
}

/// The only legal command is a fixed NOP with consecutive IDs. The range
/// (completed, submitted] is therefore a complete FIFO representation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    submitted: u64,
    completed: u64,
    peak: u64,
    stalled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accepted {
    /// This is the queue's first command ever.
    pub first: bool,
    /// The queue had nothing pending, so the engine must be told about it.
    pub was_idle: bool,
}

impl Progress {
    pub fn submitted(&self) -> u64 {
        self.submitted
    }
    pub fn completed(&self) -> u64 {
        self.completed
    }
    /// The most commands that were ever pending at once.
    pub fn peak(&self) -> u64 {
        self.peak
    }

    /// True while the engine still has commands to complete.
    pub fn is_pending(&self) -> bool {
        !self.stalled && self.submitted != self.completed
    }

    /// Accept the command that will signal `id`, or `None` if it is out of
    /// order, the queue is full or the queue has stalled.
    pub fn submit(&mut self, id: u64) -> Option<Accepted> {
        let pending = self.submitted.checked_sub(self.completed)?;
        if self.stalled || pending >= u64::from(MAX_PENDING) || self.submitted.checked_add(1) != Some(id) {
            return None;
        }
        let accepted = Accepted { first: self.submitted == 0, was_idle: pending == 0 };
        self.submitted = id;
        self.peak = self.peak.max(pending.saturating_add(1));
        Some(accepted)
    }

    /// Retire the oldest command and return the fence value to publish.
    pub fn complete_next(&mut self) -> Option<u64> {
        if !self.is_pending() {
            return None;
        }
        self.completed = self.completed.checked_add(1)?;
        Some(self.completed)
    }

    /// The engine lost this queue. Its pending commands never complete.
    pub fn stall(&mut self) {
        self.stalled = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_nop_is_accepted() {
        let nop = || Command { gpu_address: 0, length: 8, payload: Some(TEST_NOP) };
        assert!(nop().is_test_nop());
        assert!(!Command { gpu_address: 1, ..nop() }.is_test_nop());
        assert!(!Command { length: 7, ..nop() }.is_test_nop());
        assert!(!Command { payload: None, ..nop() }.is_test_nop());
        for bit in 0..64 {
            assert!(!Command { payload: Some(TEST_NOP ^ (1 << bit)), ..nop() }.is_test_nop());
        }
    }

    #[test]
    fn completes_in_order() {
        let mut p = Progress::default();
        assert_eq!(p.complete_next(), None);
        assert_eq!(p.submit(1), Some(Accepted { first: true, was_idle: true }));
        assert_eq!(p.submit(2), Some(Accepted { first: false, was_idle: false }));
        assert_eq!((p.complete_next(), p.complete_next(), p.complete_next()), (Some(1), Some(2), None));
        assert_eq!(p.submit(3), Some(Accepted { first: false, was_idle: true }));
        assert_eq!((p.submitted(), p.completed(), p.peak()), (3, 2, 2));
    }

    #[test]
    fn ids_must_be_consecutive() {
        let mut p = Progress::default();
        for bad in [0, 2, u64::MAX] {
            assert_eq!(p.submit(bad), None);
        }
        p.submit(1).unwrap();
        assert_eq!((p.submit(1), p.submit(3)), (None, None));
        let mut last = Progress { submitted: u64::MAX, completed: u64::MAX, ..p };
        assert_eq!((last.submit(0), last.submit(u64::MAX)), (None, None));
    }

    #[test]
    fn at_most_64_pending() {
        let mut p = Progress::default();
        for id in 1..=64 {
            p.submit(id).unwrap();
        }
        assert_eq!(p.submit(65), None);
        assert_eq!(p.complete_next(), Some(1));
        assert!(p.submit(65).is_some());
        assert_eq!(p.peak(), 64);
    }

    #[test]
    fn a_stalled_queue_never_completes() {
        let mut p = Progress::default();
        p.submit(1).unwrap();
        p.stall();
        assert!(!p.is_pending());
        assert_eq!((p.complete_next(), p.submit(2), p.completed()), (None, None, 0));
    }
}
