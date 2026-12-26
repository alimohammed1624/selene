// SPDX-License-Identifier: MIT
//! Decides when the memory driver takes memory from Windows and when it frees
//! it again. All sizes are in bytes and all times in milliseconds.
//!
//! - **Free memory** is taken as soon as Windows is idle. While it is busy, the
//!   memory must have been free for a while: a game that changes levels frees
//!   gigabytes and needs them again seconds later.
//! - **Cached files** are only given up while Windows is idle. A running game
//!   may need them, and finding them costs processor time. If Windows itself
//!   has to drop cached files to make room, the driver frees memory for them.
//! - **A reserve** stays with Windows. When a program has used half of it, the
//!   driver frees more, in steps that grow while the program goes on.
//! - **Commit.** Windows counts what the driver holds as promised to a program.
//!   So the driver holds no more than the page file makes up for, and a program
//!   can still ask for as much at once as if nothing was held.

const MIB: u64 = 1 << 20;
/// Memory is taken in blocks of this size, because the host can back the VM
/// with pages of it.
pub const BLOCK: u64 = 2 * MIB;
/// How much is taken and reported at once.
pub const CHUNK: u64 = 32 * MIB;

/// How long to take nothing after Windows needed memory back.
const CALM: u64 = 10_000;
/// How long memory must have been free before it is taken from a busy Windows.
const SETTLED: u64 = 30_000;
/// The time between two chunks of free memory, which makes about 2 GB a second.
const TAKE_PAUSE: u32 = 15;
/// The same for chunks that have to be searched for.
const SEARCH_PAUSE: u64 = 500;
/// When to try again after finding nothing.
const RETRY: u64 = 10_000;
/// Windows is idle when all processors together were busy for less than a
/// quarter of the time of one, in each second of the last ten. Even a light game
/// needs more. A share of all processors would not tell: with eight of them, that
/// game leaves 90% idle.
const IDLE_SAMPLE: u64 = 1000;
const IDLE_AFTER: u32 = 10;
/// Programs were seen using new memory at 36 GB/s. This leaves some room.
const FASTEST_USE: u64 = 48 * MIB;
/// Windows is short of room for files when it drops this much from its cache
/// within `EVICTION_SAMPLE`.
const EVICTION: u64 = 64 * MIB;
const EVICTION_SAMPLE: u64 = 1000;

/// What Windows says about its memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// Free, or only holding copies of what is on the disk.
    pub available: u64,
    /// The part of it that holds nothing at all.
    pub free: u64,
    /// How much was dropped from the file cache to make room since the start.
    pub evicted: u64,
    /// Promised to programs, whether they use it yet or not.
    pub committed: u64,
    /// The most that can be promised: the memory and the page file.
    pub limit: u64,
    /// How long all processors together have been idle since the start.
    pub idle: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Take one chunk of free memory.
    Take,
    /// Take one chunk, if need be from the file cache.
    Search,
    /// Free this much, or everything if less is held.
    Free(u64),
    Rest,
}

pub struct Policy {
    total: u64,
    processors: u64,
    /// What stays available to Windows.
    reserve: u64,
    /// Less than this is available: Windows needs memory back.
    floor: u64,
    /// How much was freed last, and until when Windows counts as busy with it.
    surge: u64,
    calm_from: u64,
    /// Since when more than the reserve was free all the time.
    free_since: Option<u64>,
    take_from: u64,
    search_from: u64,
    /// When the measurement of processor use began, and `Reading::idle` then.
    sample: Option<(u64, u64)>,
    /// For how many samples there was little to do.
    quiet: u32,
    /// The same for `Reading::evicted`.
    eviction: Option<(u64, u64)>,
}

impl Policy {
    pub fn new(total: u64, processors: u32) -> Self {
        let reserve = (total / 8).clamp(1024 * MIB, 2048 * MIB);
        Self {
            total,
            processors: processors.max(1).into(),
            reserve,
            floor: reserve / 2,
            surge: 0,
            calm_from: 0,
            free_since: None,
            take_from: 0,
            search_from: 0,
            sample: None,
            quiet: 0,
            eviction: None,
        }
    }

    /// What to do now, and how long to wait before asking again. `held` is what
    /// can be freed, and `low` is Windows' own alarm.
    pub fn next(&mut self, now: u64, reading: &Reading, held: u64, low: bool) -> (Step, u32) {
        self.watch_processors(now, reading.idle);
        let plenty = reading.free >= self.reserve.saturating_add(CHUNK);
        self.free_since = if plenty { self.free_since.or(Some(now)) } else { None };
        // Windows documents the size of its answer, not the fields. If they ever
        // move, hold nothing.
        let sane = reading.available <= self.total && reading.committed <= reading.limit;
        let missing = if sane { self.missing_commit(reading, held) } else { held };
        let short = low || reading.available < self.floor || self.evicting(now, reading.evicted);
        if short || missing > 0 {
            if short {
                let last = if now < self.calm_from { self.surge } else { 0 };
                self.surge = last.saturating_mul(2).clamp(self.reserve, self.total);
            }
            self.calm_from = now.saturating_add(CALM);
            self.eviction = None;
            let bytes = if short { self.surge.max(missing) } else { missing };
            return if held > 0 { (Step::Free(bytes), 1) } else { (Step::Rest, 1000) };
        }

        let spare = reading.available >= self.reserve.saturating_add(CHUNK);
        let after = Reading { committed: reading.committed.saturating_add(CHUNK), ..*reading };
        let promised = self.missing_commit(&after, held.saturating_add(CHUNK)) == 0;
        if spare && promised && now >= self.calm_from {
            // A busy Windows fills free memory with files that it may need again.
            let idle = self.quiet >= IDLE_AFTER;
            let settled = self.free_since.is_some_and(|since| now.saturating_sub(since) >= SETTLED);
            if (idle || settled) && now >= self.take_from {
                return (Step::Take, TAKE_PAUSE);
            }
            if idle && now >= self.search_from {
                self.search_from = now.saturating_add(SEARCH_PAUSE);
                self.eviction = None; // This drops files too.
                return (Step::Search, TAKE_PAUSE);
            }
        }
        if held == 0 {
            return (Step::Rest, 1000);
        }
        // Look again before a program can have used up what is left.
        let left = reading.available.saturating_sub(self.floor) / FASTEST_USE;
        (Step::Rest, left.clamp(TAKE_PAUSE.into(), 250) as u32)
    }

    /// Windows had no chunk for this step.
    pub fn refused(&mut self, now: u64, step: Step) {
        match step {
            Step::Take => self.take_from = now.saturating_add(RETRY),
            _ => self.search_from = now.saturating_add(RETRY),
        }
    }

    /// How much must be freed so that programs can be promised enough: all of
    /// the VM's memory that is not promised yet, and always a quarter of it.
    fn missing_commit(&self, reading: &Reading, held: u64) -> u64 {
        let others = reading.committed.saturating_sub(held);
        let wanted = self.total.saturating_sub(others).max(self.total / 4);
        wanted.saturating_sub(reading.limit.saturating_sub(reading.committed)).min(held)
    }

    fn evicting(&mut self, now: u64, evicted: u64) -> bool {
        let (begin, before) = *self.eviction.get_or_insert((now, evicted));
        if now.saturating_sub(begin) >= EVICTION_SAMPLE {
            self.eviction = Some((now, evicted));
        }
        evicted.saturating_sub(before) >= EVICTION
    }

    fn watch_processors(&mut self, now: u64, idle: u64) {
        let Some((begin, before)) = self.sample else {
            self.sample = Some((now, idle));
            return;
        };
        let passed = now.saturating_sub(begin);
        if passed >= IDLE_SAMPLE {
            let busy = passed.saturating_mul(self.processors).saturating_sub(idle.saturating_sub(before));
            self.quiet = if busy < passed / 4 { self.quiet.saturating_add(1) } else { 0 };
            self.sample = Some((now, idle));
        }
    }
}

/// Runs the policy against a simple model of Windows.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;
    /// Windows wakes the driver at its clock's next tick.
    const TICK: u64 = 16;

    struct Windows {
        total: u64,
        page_file: u64,
        /// Used by programs, and holding cached files.
        used: u64,
        cached: u64,
        committed: u64,
        held: u64,
        busy: bool,
        now: u64,
        idle: u64,
        policy: Policy,
        due: u64,
        searched: u64,
        freed: u64,
        evicted: u64,
        /// The least memory that was available.
        least: u64,
    }

    impl Windows {
        fn new(gigabytes: u64) -> Self {
            let total = gigabytes * GIB;
            Self {
                total,
                page_file: total,
                used: 2 * GIB,
                cached: GIB,
                committed: 2 * GIB,
                held: 0,
                busy: false,
                now: 0,
                idle: 0,
                policy: Policy::new(total, 8),
                due: 0,
                searched: 0,
                freed: 0,
                evicted: 0,
                least: total,
            }
        }
        fn available(&self) -> u64 {
            self.total - self.used - self.held
        }
        fn reading(&self) -> Reading {
            let committed = self.committed + self.held;
            let (available, limit) = (self.available(), self.total + self.page_file);
            let free = available - self.cached;
            Reading { available, free, evicted: self.evicted, committed, limit, idle: self.idle }
        }
        /// Programs and the driver take the place of cached files.
        fn make_room(&mut self) {
            let over = self.cached.saturating_sub(self.available());
            self.cached -= over;
            self.evicted += over;
        }
        /// Read files that aren't cached, at this many bytes per millisecond.
        fn read_files(&mut self, milliseconds: u64, speed: u64) {
            for _ in 0..milliseconds {
                self.cached += speed;
                self.make_room();
                self.run(1, 0);
            }
        }
        /// Let time pass while programs use this many more bytes per millisecond.
        fn run(&mut self, milliseconds: u64, growth: u64) {
            for _ in 0..milliseconds {
                self.now += 1;
                // A light game keeps half a processor busy.
                self.idle += if self.busy && self.now.is_multiple_of(2) { 7 } else { 8 };
                self.used += growth.min(self.available());
                self.committed = self.committed.max(self.used);
                self.make_room();
                self.least = self.least.min(self.available());
                if self.now < self.due || !self.now.is_multiple_of(TICK) {
                    continue;
                }
                let (step, wait) = self.policy.next(self.now, &self.reading(), self.held, false);
                self.due = self.now + u64::from(wait);
                match step {
                    Step::Take if self.available() - self.cached >= CHUNK => self.held += CHUNK,
                    Step::Search if self.available() >= CHUNK => {
                        self.held += CHUNK;
                        self.searched += CHUNK;
                        self.make_room();
                    }
                    Step::Free(bytes) => {
                        let bytes = bytes.min(self.held);
                        self.held -= bytes;
                        self.freed += bytes;
                    }
                    Step::Rest => {}
                    step => self.policy.refused(self.now, step),
                }
            }
        }
    }

    #[test]
    fn an_idle_vm_keeps_only_its_reserve() {
        for (memory, reserve) in [(4, 1), (8, 1), (16, 2), (24, 2), (64, 2)] {
            let mut windows = Windows::new(memory);
            windows.run(120_000, 0);
            let left = windows.available() - reserve * GIB;
            assert!(left < 2 * CHUNK, "{memory} GB: {} MB too many", left / MIB);
            // It then stays like that.
            let held = windows.held;
            windows.run(600_000, 0);
            assert_eq!((windows.held, windows.freed), (held, 0));
        }
    }

    #[test]
    fn a_program_never_waits_for_memory() {
        for memory in [8, 16, 24] {
            let mut windows = Windows::new(memory);
            windows.run(120_000, 0);
            windows.busy = true;
            // 36 GB/s, the fastest that was measured, until 1 GB is left.
            let wanted = windows.total - windows.used - GIB;
            windows.committed += wanted;
            windows.run(wanted / (36 * MIB), 36 * MIB);
            assert!(windows.least > 0, "{memory} GB");
            assert!(windows.available() <= GIB + 36 * MIB || windows.held == 0);
        }
    }

    #[test]
    fn takes_nothing_back_while_a_program_grows() {
        let mut windows = Windows::new(16);
        windows.run(60_000, 0);
        windows.busy = true;
        // 10 GB at 200 MB/s, as when a game loads.
        let mut held = windows.held;
        for _ in 0..50 {
            windows.run(1000, 200 * MIB / 1000);
            assert!(windows.held <= held);
            held = windows.held;
        }
        // Each time that the driver has to free memory it frees more.
        assert!(windows.least >= GIB / 2);
        // When the program ends, its memory goes back, although others are busy.
        windows.used = 2 * GIB;
        windows.committed = 2 * GIB;
        windows.run(40_000, 0);
        assert!(windows.held > 10 * GIB);
    }

    #[test]
    fn a_level_change_leaves_the_memory_with_the_game() {
        for gap in [200, 1000, 5000, 20_000] {
            let mut windows = Windows::new(16);
            windows.busy = true;
            windows.used = 11 * GIB;
            windows.committed = 11 * GIB;
            windows.run(120_000, 0);
            let (held, freed) = (windows.held, windows.freed);
            for _ in 0..4 {
                // The level goes, and the next one takes its place after a while.
                windows.used -= 6 * GIB;
                windows.run(gap, 0);
                windows.run(6 * 1024 / 4, 4 * MIB);
                windows.run(45_000, 0);
            }
            assert_eq!((windows.held, windows.freed), (held, freed), "{gap} ms");
        }
    }

    #[test]
    fn cached_files_stay_while_programs_work() {
        let mut windows = Windows::new(16);
        windows.busy = true;
        windows.cached = 6 * GIB;
        windows.run(600_000, 0);
        assert_eq!(windows.searched, 0);
        let free = windows.available() - 6 * GIB;
        assert!((2 * GIB..2 * GIB + 2 * CHUNK).contains(&free) && windows.evicted == 0);
        windows.busy = false;
        windows.run(120_000, 0);
        assert!(windows.available() < 2 * GIB + 2 * CHUNK && windows.searched > 3 * GIB);
    }

    #[test]
    fn a_busy_windows_can_cache_files() {
        let mut windows = Windows::new(16);
        windows.run(120_000, 0);
        windows.busy = true;
        // A game that loads 8 GB at 1 GB/s finds nearly all of it in the cache later.
        windows.read_files(8000, GIB / 1000);
        assert!(windows.cached > 7 * GIB, "{} MB", windows.cached / MIB);
        windows.run(600_000, 0);
        assert!(windows.cached > 7 * GIB);
        // Once nobody uses Windows any more, the memory goes back.
        windows.busy = false;
        windows.run(240_000, 0);
        assert!(windows.available() < 2 * GIB + 2 * CHUNK);
    }

    #[test]
    fn holds_no_more_than_the_page_file_makes_up_for() {
        for page_file in [0, 3 * GIB, 8 * GIB] {
            let mut windows = Windows::new(16);
            windows.page_file = page_file;
            windows.run(120_000, 0);
            assert!(windows.held <= page_file && windows.held + CHUNK > page_file.min(11 * GIB), "{page_file}");
            let reading = windows.reading();
            assert!(reading.limit - reading.committed >= windows.total - windows.committed);
        }
        // Programs were promised more than there is, but use little of it.
        let mut windows = Windows::new(16);
        windows.run(120_000, 0);
        windows.committed = 17 * GIB;
        windows.run(1000, 0);
        let reading = windows.reading();
        assert!(reading.limit - reading.committed >= 4 * GIB);
        assert!(windows.held > 0);
    }

    #[test]
    fn frees_everything_when_the_figures_make_no_sense() {
        let mut policy = Policy::new(16 * GIB, 8);
        let good =
            Reading { available: 8 * GIB, free: 8 * GIB, committed: 12 * GIB, limit: 32 * GIB, ..Default::default() };
        assert_eq!(policy.next(0, &good, 8 * GIB, false).0, Step::Rest);
        assert_eq!(policy.next(SETTLED, &good, 8 * GIB, false).0, Step::Take);
        for bad in [Reading { available: 17 * GIB, ..good }, Reading { limit: GIB, ..good }] {
            assert_eq!(policy.next(SETTLED, &bad, 8 * GIB, false).0, Step::Free(8 * GIB));
        }
    }

    #[test]
    fn windows_own_alarm_counts() {
        let mut policy = Policy::new(16 * GIB, 8);
        let reading =
            Reading { available: 8 * GIB, free: 8 * GIB, committed: 12 * GIB, limit: 32 * GIB, ..Default::default() };
        assert_eq!(policy.next(0, &reading, 8 * GIB, true).0, Step::Free(2 * GIB));
        assert_eq!(policy.next(1, &reading, 6 * GIB, true).0, Step::Free(4 * GIB));
        assert_eq!(policy.next(2, &reading, 0, true).0, Step::Rest);
        assert_eq!(policy.next(3, &reading, 0, false).0, Step::Rest);
        assert_eq!(policy.next(SETTLED, &reading, 0, false).0, Step::Take);
    }
}
