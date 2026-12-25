// SPDX-License-Identifier: MIT
//! Bookkeeping for one hardware queue. The caller serialises access.

/// The entire private payload of the test command. It does no GPU work, but
/// the host must still answer it before it completes.
pub const TEST_NOP: u64 = 0x5345_4c45_4e4f_5001;
/// Commands Windows may have in flight on one queue. It holds further ones
/// back, and those of a program's other queues then overtake them. Mesa counts
/// on the order between its queues, so this is far more than a game ever has.
pub const MAX_PENDING: u32 = 1024;
const WORDS: usize = 16;
const _: () = assert!(MAX_PENDING as usize == WORDS * 64);
const PLACES: u64 = MAX_PENDING as u64;

/// Windows signals a queue's commands in order, but the host can finish them
/// in any order: each Vulkan queue has its own timeline. A fence value is
/// therefore published only once every earlier command has finished too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    submitted: u64,
    completed: u64,
    /// The host has finished a pending command: bit `id % MAX_PENDING`.
    finished: [u64; WORDS],
    peak: u64,
    stalled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accepted {
    /// This is the queue's first command ever.
    pub first: bool,
    /// The queue had nothing pending.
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
    pub fn is_stalled(&self) -> bool {
        self.stalled
    }

    /// True while there are commands that can still complete.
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

    /// The word and the bit that stand for a command.
    fn place(id: u64) -> (usize, u64) {
        let index = id % PLACES;
        ((index / 64) as usize, 1 << (index % 64))
    }

    /// The host finished command `id`. Returns whether it was one we were
    /// waiting for.
    pub fn finish(&mut self, id: u64) -> bool {
        let (word, bit) = Self::place(id);
        let Some(word) = self.finished.get_mut(word) else { return false };
        if id <= self.completed || id > self.submitted || *word & bit != 0 {
            return false;
        }
        *word |= bit;
        true
    }

    /// Retire every command that has finished along with all before it.
    /// Returns the fence value to publish if that is a new one.
    pub fn retire(&mut self) -> Option<u64> {
        if self.stalled {
            return None;
        }
        let before = self.completed;
        while self.completed < self.submitted {
            let next = self.completed.checked_add(1)?;
            let (word, bit) = Self::place(next);
            let word = self.finished.get_mut(word)?;
            if *word & bit == 0 {
                break;
            }
            *word &= !bit;
            self.completed = next;
        }
        (self.completed != before).then_some(self.completed)
    }

    /// The engine lost this queue. Its pending commands never complete.
    pub fn stall(&mut self) {
        self.stalled = true;
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn completes_in_order() {
        let mut p = Progress::default();
        assert_eq!((p.finish(1), p.retire()), (false, None));
        assert_eq!(p.submit(1), Some(Accepted { first: true, was_idle: true }));
        assert_eq!(p.submit(2), Some(Accepted { first: false, was_idle: false }));
        assert_eq!((p.finish(1), p.retire(), p.retire()), (true, Some(1), None));
        assert_eq!((p.finish(2), p.retire()), (true, Some(2)));
        assert_eq!(p.submit(3), Some(Accepted { first: false, was_idle: true }));
        assert_eq!((p.submitted(), p.completed(), p.peak()), (3, 2, 2));
    }

    #[test]
    fn later_commands_wait_for_earlier_ones() {
        let mut p = Progress::default();
        for id in 1..=4 {
            p.submit(id).unwrap();
        }
        assert!(p.finish(2) && p.finish(4));
        assert_eq!((p.retire(), p.completed(), p.is_pending()), (None, 0, true));
        assert!(p.finish(1));
        assert_eq!(p.retire(), Some(2));
        assert!(p.finish(3));
        assert_eq!((p.retire(), p.is_pending()), (Some(4), false));
    }

    #[test]
    fn answers_nobody_asked_for_are_ignored() {
        let mut p = Progress::default();
        p.submit(1).unwrap();
        p.submit(2).unwrap();
        for bad in [0, 3, 1025, 1026, u64::MAX] {
            assert!(!p.finish(bad), "{bad}");
        }
        assert!(p.finish(2) && !p.finish(2));
        assert_eq!(p.retire(), None);
        assert!(p.finish(1));
        assert_eq!((p.retire(), p.finish(1), p.finish(2), p.retire()), (Some(2), false, false, None));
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
    fn a_full_queue_refuses_more() {
        let most = u64::from(MAX_PENDING);
        let mut p = Progress::default();
        for round in 0..3 {
            // Rounds start at different places in the bitmap.
            let base = round * most + round * 7;
            for id in 1..=most {
                p.submit(base + id).unwrap();
            }
            assert_eq!(p.submit(base + most + 1), None);
            for id in (1..=most).rev() {
                assert_eq!(p.retire(), None);
                assert!(p.finish(base + id) && !p.finish(base + id));
            }
            assert_eq!((p.retire(), p.is_pending()), (Some(base + most), false));
            for id in base + most + 1..=base + most + 7 {
                p.submit(id).unwrap();
                assert!(p.finish(id));
                assert_eq!(p.retire(), Some(id));
            }
        }
        assert_eq!(p.peak(), most);
    }

    #[test]
    fn a_stalled_queue_never_completes() {
        let mut p = Progress::default();
        p.submit(1).unwrap();
        p.stall();
        assert!(!p.is_pending() && p.is_stalled());
        p.finish(1);
        assert_eq!((p.retire(), p.submit(2), p.completed()), (None, None, 0));
    }
}
