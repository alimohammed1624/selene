// SPDX-License-Identifier: MIT
//! Hands out runs of pages from the device's host-visible memory. One bit per
//! page, in memory the caller provides. The caller serialises access.

pub const PAGE: u64 = 4096;
const BITS: u64 = u64::BITS as u64;

/// 64-bit words of storage needed to track `pages`.
pub const fn words(pages: u64) -> u64 {
    pages.div_ceil(BITS)
}

/// A run of pages that is in use. Not `Clone`: freeing one takes it, so a run
/// cannot be freed twice.
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    first: u64,
    count: u64,
}

impl Run {
    /// Bytes from the start of the memory.
    pub fn offset(&self) -> u64 {
        self.first.saturating_mul(PAGE)
    }
    pub fn pages(&self) -> u64 {
        self.count
    }
}

pub struct Pages<S> {
    /// A set bit is a page in use.
    used: S,
    total: u64,
    in_use: u64,
    /// Where the last search ended. Starting there keeps a freed run unused
    /// for as long as possible, which makes stale mappings easier to notice.
    next: u64,
}

impl<S: AsRef<[u64]> + AsMut<[u64]>> Pages<S> {
    /// `storage` must be zeroed and have `words(total)` words.
    pub fn new(storage: S, total: u64) -> Option<Self> {
        let enough = u64::try_from(storage.as_ref().len()).ok()? >= words(total);
        (enough && total > 0).then_some(Self { used: storage, total, in_use: 0, next: 0 })
    }
    pub fn total(&self) -> u64 {
        self.total
    }
    pub fn in_use(&self) -> u64 {
        self.in_use
    }

    pub fn take(&mut self, count: u64) -> Option<Run> {
        if count == 0 || count > self.total.saturating_sub(self.in_use) {
            return None;
        }
        let first = self.search(self.next, self.total, count).or_else(|| {
            // Runs that straddle the starting point only show up here.
            let end = self.next.saturating_add(count).min(self.total);
            self.search(0, end, count)
        })?;
        self.mark(first, count, true);
        self.in_use = self.in_use.saturating_add(count);
        self.next = first.saturating_add(count);
        Some(Run { first, count })
    }

    pub fn give_back(&mut self, run: Run) {
        self.mark(run.first, run.count, false);
        self.in_use = self.in_use.saturating_sub(run.count);
    }

    fn word(&self, page: u64) -> u64 {
        // Past the end counts as used, so nothing there is ever handed out.
        usize::try_from(page / BITS).ok().and_then(|i| self.used.as_ref().get(i)).copied().unwrap_or(u64::MAX)
    }

    /// The first run of `count` free pages in `from..to`.
    fn search(&self, from: u64, to: u64, count: u64) -> Option<u64> {
        let (mut start, mut at) = (from, from);
        while at < to {
            let bit = at % BITS;
            let word = self.word(at) >> bit;
            if word & 1 != 0 {
                // Skip every used page in this word.
                at = at.checked_add(u64::from(word.trailing_ones()))?;
                start = at;
                continue;
            }
            // `word` was shifted, so its top bits are zero, not free pages.
            let free = u64::from(word.trailing_zeros()).min(BITS.saturating_sub(bit));
            at = at.checked_add(free)?;
            if at.min(to).saturating_sub(start) >= count {
                return Some(start);
            }
        }
        None
    }

    fn mark(&mut self, first: u64, count: u64, used: bool) {
        for page in first..first.saturating_add(count) {
            let word = usize::try_from(page / BITS).ok().and_then(|i| self.used.as_mut().get_mut(i));
            if let Some(word) = word {
                let bit = 1u64 << (page % BITS);
                *word = if used { *word | bit } else { *word & !bit };
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    fn pages(total: u64) -> Pages<Vec<u64>> {
        Pages::new(vec![0; words(total) as usize], total).unwrap()
    }

    #[test]
    fn needs_enough_storage() {
        assert!(Pages::new(vec![0; 1], 65).is_none());
        assert!(Pages::new(vec![0; 0], 0).is_none());
        assert!(Pages::new(vec![0; 2], 65).is_some());
    }

    #[test]
    fn fills_completely_and_refuses_more() {
        let mut p = pages(100);
        assert_eq!((p.take(0), p.take(101), p.take(u64::MAX)), (None, None, None));
        let all = p.take(100).unwrap();
        assert_eq!((all.offset(), all.pages(), p.in_use()), (0, 100, 100));
        assert_eq!(p.take(1), None);
        p.give_back(all);
        assert_eq!(p.in_use(), 0);
        // Page 100 has storage but does not exist.
        let runs: Vec<_> = (0..100).map(|_| p.take(1).unwrap()).collect();
        assert_eq!(p.take(1), None);
        assert!(runs.iter().all(|run| run.offset() < 100 * PAGE));
    }

    #[test]
    fn finds_runs_across_the_search_start() {
        let mut p = pages(256);
        let a = p.take(120).unwrap();
        let b = p.take(16).unwrap();
        let c = p.take(120).unwrap();
        p.give_back(b);
        p.give_back(a);
        // Free: 0..136, while the search starts at 256.
        let again = p.take(136).unwrap();
        assert_eq!((again.offset(), c.offset()), (0, 136 * PAGE));
    }

    /// Random use against a plain model: runs never overlap or leave range.
    #[test]
    fn random_runs_never_overlap() {
        const TOTAL: u64 = 1000;
        let mut p = pages(TOTAL);
        let mut model = vec![false; TOTAL as usize];
        let mut held: Vec<Run> = Vec::new();
        let mut seed = 7u64;
        let mut random = |below: u64| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (seed >> 33) % below
        };
        for _ in 0..50_000 {
            if random(2) == 0 {
                let count = 1 + random(90);
                let longest = model.split(|used| *used).map(<[bool]>::len).max().unwrap() as u64;
                match p.take(count) {
                    Some(run) => {
                        for page in run.first..run.first + run.count {
                            assert!(!core::mem::replace(&mut model[page as usize], true));
                        }
                        held.push(run);
                    }
                    None => assert!(longest < count, "refused {count} with {longest} free"),
                }
            } else if !held.is_empty() {
                let run = held.swap_remove(random(held.len() as u64) as usize);
                model[run.first as usize..(run.first + run.count) as usize].fill(false);
                p.give_back(run);
            }
            assert_eq!(p.in_use(), model.iter().filter(|used| **used).count() as u64);
        }
    }
}
