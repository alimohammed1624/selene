// SPDX-License-Identifier: MIT
//! Split virtqueue, driver side. No allocation, no locking, no OS calls: the
//! caller owns the memory and serialises access.
//!
//! The shared memory is a slice of 16-bit atomics, the largest unit that every
//! field is aligned to. The device can change it at any time, and atomics are
//! how Rust allows that without unsafe code.
use core::sync::atomic::{AtomicU16, Ordering, fence};

const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const USED_NO_NOTIFY: u16 = 1;
const AVAIL_NO_INTERRUPT: u16 = 1;
/// The largest queue the virtio specification allows.
const MAX_SIZE: u16 = 1 << 15;
/// 16-bit units in one descriptor: address (4), length (2), flags, next.
const DESC_WORDS: usize = 8;

/// Physically contiguous guest memory.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub address: u64,
    pub length: u32,
}

/// Private state for one descriptor, so a misbehaving device cannot corrupt
/// the free list.
pub struct Slot<T> {
    next: u16,
    chain: u16,
    writable: u32,
    cookie: Option<T>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { next: 0, chain: 0, writable: 0, cookie: None }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Completion<T> {
    pub cookie: T,
    /// Bytes the device says it wrote, never more than the request had room for.
    pub written: u32,
}

/// The device broke the protocol. Reset it before building a new queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

pub struct Virtqueue<'m, T> {
    memory: &'m [AtomicU16],
    slots: &'m mut [Slot<T>],
    address: u64,
    size: u16,
    num_free: u16,
    free_head: u16,
    avail_index: u16,
    last_used: u16,
    last_kick: u16,
    broken: bool,
}

/// Offsets in 16-bit units. Each ring has flags, an index, its entries and one
/// event word; the used ring is aligned to four bytes.
const fn avail_offset(size: u16) -> usize {
    (size as usize).saturating_mul(DESC_WORDS)
}
const fn used_offset(size: u16) -> usize {
    avail_offset(size).saturating_add(size as usize).saturating_add(3).next_multiple_of(2)
}

/// 16-bit units of physically contiguous, 16-byte aligned memory for a queue.
pub const fn memory_words(size: u16) -> usize {
    used_offset(size).saturating_add((size as usize).saturating_mul(4)).saturating_add(3)
}

impl<'m, T> Virtqueue<'m, T> {
    /// One slot per descriptor; the count must be a power of two. `address` is
    /// the physical address of `memory`.
    pub fn new(slots: &'m mut [Slot<T>], memory: &'m [AtomicU16], address: u64) -> Option<Self> {
        let size = u16::try_from(slots.len()).ok()?;
        let aligned = memory.as_ptr().addr() & 15 == 0 && address & 15 == 0;
        if !size.is_power_of_two() || size > MAX_SIZE || memory.len() < memory_words(size) || !aligned {
            return None;
        }
        for word in memory {
            word.store(0, Ordering::Relaxed);
        }
        for (slot, next) in slots.iter_mut().zip(1..) {
            *slot = Slot { next, ..Slot::default() };
        }
        Some(Self {
            memory,
            slots,
            address,
            size,
            num_free: size,
            free_head: 0,
            avail_index: 0,
            last_used: 0,
            last_kick: 0,
            broken: false,
        })
    }

    /// Physical addresses of the descriptors, available ring and used ring.
    pub fn addresses(&self) -> [u64; 3] {
        [0, avail_offset(self.size), used_offset(self.size)]
            .map(|words| self.address.wrapping_add((words as u64).wrapping_mul(2)))
    }
    pub fn size(&self) -> u16 {
        self.size
    }
    pub fn num_free(&self) -> u16 {
        self.num_free
    }
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Queue one request: segments the device reads, then segments it writes.
    /// Returns the cookie if the queue is full or broken, or there is nothing
    /// to send.
    pub fn add(&mut self, readable: &[Segment], writable: &[Segment], cookie: T) -> Result<(), T> {
        let count = match u16::try_from(readable.len().saturating_add(writable.len())) {
            Ok(count) if !self.broken && count > 0 && count <= self.num_free => count,
            _ => return Err(cookie),
        };
        let head = self.free_head;
        let segments = readable.iter().map(|s| (s, 0)).chain(writable.iter().map(|s| (s, DESC_WRITE)));
        for (left, (segment, flags)) in (0..count).rev().zip(segments) {
            let slot = self.free_head;
            self.free_head = self.next(slot);
            let (flags, next) = if left > 0 { (flags | DESC_NEXT, self.free_head) } else { (flags, 0) };
            self.write_descriptor(slot, segment, flags, next);
        }
        self.num_free = self.num_free.saturating_sub(count);
        if let Some(slot) = self.slots.get_mut(usize::from(head)) {
            slot.chain = count;
            slot.writable = writable.iter().fold(0, |sum, s| sum.saturating_add(s.length));
            slot.cookie = Some(cookie);
        }

        let avail = avail_offset(self.size);
        self.store(avail.saturating_add(2).saturating_add(self.ring_position(self.avail_index)), head);
        self.avail_index = self.avail_index.wrapping_add(1);
        // Release: the descriptors must be visible before the index.
        if let Some(index) = self.memory.get(avail.saturating_add(1)) {
            index.store(self.avail_index, Ordering::Release);
        }
        Ok(())
    }

    /// True if the device needs a notification for requests added since the
    /// last call.
    pub fn should_kick(&mut self) -> bool {
        if self.avail_index == self.last_kick {
            return false;
        }
        self.last_kick = self.avail_index;
        // Publish the index before reading the flags, or both sides can sleep.
        fence(Ordering::SeqCst);
        self.load(used_offset(self.size)) & USED_NO_NOTIFY == 0
    }

    /// Ask the device not to interrupt, because the driver looks for completed
    /// requests by itself.
    pub fn without_interrupts(&self) {
        self.store(avail_offset(self.size), AVAIL_NO_INTERRUPT);
    }

    /// The next completed request, if there is one.
    pub fn pop(&mut self) -> Result<Option<Completion<T>>, Broken> {
        if self.broken {
            return Err(Broken);
        }
        let used = used_offset(self.size);
        // Acquire: read the index before the entry.
        let index = self.memory.get(used.saturating_add(1)).map_or(0, |word| word.load(Ordering::Acquire));
        let pending = index.wrapping_sub(self.last_used);
        if pending == 0 {
            return Ok(None);
        }
        let entry = used.saturating_add(2).saturating_add(self.ring_position(self.last_used).saturating_mul(4));
        let id = self.load(entry);
        let id_high = self.load(entry.saturating_add(1));
        let written =
            u32::from(self.load(entry.saturating_add(2))) | u32::from(self.load(entry.saturating_add(3))) << 16;

        let slot = self.slots.get_mut(usize::from(id)).filter(|_| id_high == 0 && pending <= self.size);
        let Some((slot, cookie)) = slot.and_then(|s| s.cookie.take().map(|cookie| (s, cookie))) else {
            self.broken = true;
            return Err(Broken);
        };
        let (chain, writable) = (slot.chain, slot.writable);
        slot.chain = 0;

        let mut tail = id;
        for _ in 1..chain {
            tail = self.next(tail);
        }
        if let Some(slot) = self.slots.get_mut(usize::from(tail)) {
            slot.next = self.free_head;
        }
        self.free_head = id;
        self.num_free = self.num_free.saturating_add(chain);
        self.last_used = self.last_used.wrapping_add(1);
        Ok(Some(Completion { cookie, written: written.min(writable) }))
    }

    /// Take back requests the device will never answer, one per call. Only for
    /// a device that has been reset; the queue is unusable from then on.
    pub fn abandon(&mut self) -> Option<T> {
        self.broken = true;
        self.slots.iter_mut().find_map(|slot| slot.cookie.take())
    }

    /// Every index on the free list is one we wrote, so it is always in range.
    fn next(&self, slot: u16) -> u16 {
        self.slots.get(usize::from(slot)).map_or(0, |s| s.next)
    }
    fn ring_position(&self, index: u16) -> usize {
        usize::from(index & self.size.saturating_sub(1))
    }
    fn load(&self, word: usize) -> u16 {
        self.memory.get(word).map_or(0, |w| w.load(Ordering::Relaxed))
    }
    fn store(&self, word: usize, value: u16) {
        if let Some(w) = self.memory.get(word) {
            w.store(value, Ordering::Relaxed);
        }
    }
    fn write_descriptor(&self, slot: u16, segment: &Segment, flags: u16, next: u16) {
        let (a, l) = (segment.address, segment.length);
        let words =
            [a as u16, (a >> 16) as u16, (a >> 32) as u16, (a >> 48) as u16, l as u16, (l >> 16) as u16, flags, next];
        for (word, value) in (usize::from(slot).saturating_mul(DESC_WORDS)..).zip(words) {
            self.store(word, value);
        }
    }
}

/// Drives the queue against a fake device that completes requests out of order.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    const SIZE: u16 = 64;
    const PA: u64 = 0x10000;

    #[repr(align(4096))]
    struct Memory([AtomicU16; 4096]);
    impl Memory {
        fn new() -> Self {
            Self([const { AtomicU16::new(0xaaaa) }; 4096])
        }
    }

    struct Device<'m> {
        memory: &'m [AtomicU16],
        seen: u16,
    }
    impl Device<'_> {
        fn get(&self, word: usize) -> u16 {
            self.memory[word].load(Ordering::Acquire)
        }
        fn set(&self, word: usize, value: u16) {
            self.memory[word].store(value, Ordering::Release);
        }
        fn take(&mut self) -> u16 {
            let avail = usize::from(SIZE) * 8;
            assert_ne!(self.seen, self.get(avail + 1));
            let head = self.get(avail + 2 + usize::from(self.seen % SIZE));
            self.seen = self.seen.wrapping_add(1);
            head
        }
        fn complete(&self, id: u32, len: u32) {
            let used = used_offset(SIZE);
            let index = self.get(used + 1);
            let entry = used + 2 + usize::from(index % SIZE) * 4;
            for (i, value) in [id as u16, (id >> 16) as u16, len as u16, (len >> 16) as u16].into_iter().enumerate() {
                self.set(entry + i, value);
            }
            self.set(used + 1, index.wrapping_add(1));
        }
        /// (address, length, flags, next)
        fn descriptor(&self, slot: u16) -> (u64, u32, u16, u16) {
            let w: Vec<u64> = (0..8).map(|i| self.get(usize::from(slot) * 8 + i).into()).collect();
            (w[0] | w[1] << 16 | w[2] << 32 | w[3] << 48, (w[4] | w[5] << 16) as u32, w[6] as u16, w[7] as u16)
        }
    }

    fn slots() -> Vec<Slot<u32>> {
        (0..SIZE).map(|_| Slot::default()).collect()
    }
    fn segments(count: usize) -> Vec<Segment> {
        (1..=count as u64).map(|i| Segment { address: i << 44 | i << 12, length: 1 << 16 | 24 }).collect()
    }
    fn done(cookie: u32, written: u32) -> Result<Option<Completion<u32>>, Broken> {
        Ok(Some(Completion { cookie, written }))
    }

    #[test]
    fn rejects_bad_setups() {
        let (memory, mut slots) = (Memory::new(), slots());
        assert!(memory_words(SIZE) <= 4096);
        assert!(Virtqueue::new(&mut slots[..48], &memory.0, PA).is_none());
        assert!(Virtqueue::new(&mut slots[..0], &memory.0, PA).is_none());
        assert!(Virtqueue::new(&mut slots, &memory.0, PA + 1).is_none());
        assert!(Virtqueue::new(&mut slots, &memory.0[1..], PA).is_none());
        assert!(Virtqueue::new(&mut slots, &memory.0[..memory_words(SIZE) - 1], PA).is_none());
        let vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        // Same numbers as the C implementation this replaced: 16-byte
        // descriptors, then the rings at bytes 1024 and 1160.
        assert_eq!(vq.addresses(), [PA, PA + 1024, PA + 1160]);
        assert_eq!(memory_words(SIZE) * 2, 1160 + 6 + 8 * 64);
    }

    #[test]
    fn descriptors_and_free_list() {
        let (memory, mut slots) = (Memory::new(), slots());
        let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        let mut device = Device { memory: &memory.0, seen: 0 };
        assert!(!vq.should_kick());
        assert_eq!(vq.pop(), Ok(None));

        let s = segments(65);
        vq.add(&s[..2], &s[2..3], 7).unwrap();
        assert!(vq.should_kick() && !vq.should_kick());
        let head = device.take();
        let (address, length, flags, next) = device.descriptor(head);
        assert_eq!((address, length, flags), (s[0].address, s[0].length, 1));
        let (address, _, flags, next) = device.descriptor(next);
        assert_eq!((address, flags), (s[1].address, 1));
        let (address, _, flags, next) = device.descriptor(next);
        assert_eq!((address, flags, next), (s[2].address, 2, 0));

        // The device scribbling on descriptors must not corrupt our free list.
        for word in 0..usize::from(SIZE) * 8 {
            device.set(word, 0xffff);
        }
        device.complete(head.into(), 32);
        assert_eq!(vq.pop(), done(7, 32));
        assert_eq!(vq.num_free(), 64);

        assert_eq!(vq.add(&[], &[], 1), Err(1));
        assert_eq!(vq.add(&s[..60], &s[60..65], 1), Err(1));
        vq.add(&s[..60], &s[60..64], 2).unwrap();
        assert_eq!(vq.add(&s[..1], &[], 1), Err(1));
        // Descriptor 0 heads this chain; the device names one in the middle.
        device.complete(1, 0);
        assert_eq!((vq.pop(), vq.num_free()), (Err(Broken), 0));
    }

    #[test]
    fn uses_every_descriptor() {
        let (memory, mut slots) = (Memory::new(), slots());
        let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        let mut device = Device { memory: &memory.0, seen: 0 };
        let s = segments(64);
        for cookie in 0..3 {
            vq.add(&s[..60], &s[60..], cookie).unwrap();
            assert_eq!(vq.add(&s[..1], &[], 9), Err(9));
            let head = device.take();
            device.complete(head.into(), 0);
            assert_eq!((vq.pop(), vq.num_free()), (done(cookie, 0), 64));
        }
    }

    /// 300,000 random requests completed out of order; wraps the 16-bit indices.
    #[test]
    fn random_out_of_order() {
        let (memory, mut slots) = (Memory::new(), slots());
        let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        let mut device = Device { memory: &memory.0, seen: 0 };
        let s = segments(5);
        let mut seed = 1u64;
        let mut random = |below: u64| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (seed >> 33) % below
        };
        let (mut held, mut added, mut finished) = (Vec::new(), 0, 0);
        while finished < 300_000 {
            let (readable, writable) = (1 + random(4) as usize, random(2) as usize);
            if added < 300_000 && random(2) == 1 && vq.add(&s[..readable], &s[4..4 + writable], added).is_ok() {
                held.push((device.take(), added, writable));
                added += 1;
            } else if !held.is_empty() {
                let (head, cookie, writable) = held.swap_remove(random(held.len() as u64) as usize);
                let length = random(1000) as u32;
                device.complete(head.into(), length);
                assert_eq!(vq.pop(), done(cookie, if writable > 0 { length } else { 0 }));
                finished += 1;
            }
        }
        assert_eq!((vq.num_free(), vq.pop(), vq.is_broken()), (64, Ok(None), false));
    }

    #[test]
    fn honours_no_notify_and_catches_double_completion() {
        let (memory, mut slots) = (Memory::new(), slots());
        let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        let mut device = Device { memory: &memory.0, seen: 0 };
        let s = segments(1);
        device.set(used_offset(SIZE), 1);
        vq.add(&s, &[], 1).unwrap();
        assert!(!vq.should_kick());
        assert_eq!(device.get(usize::from(SIZE) * 8), 0);
        vq.without_interrupts();
        assert_eq!(device.get(usize::from(SIZE) * 8), 1);
        let head = device.take();
        device.complete(head.into(), 0);
        assert_eq!(vq.pop(), done(1, 0));
        device.complete(head.into(), 0);
        assert_eq!(vq.pop(), Err(Broken));
        assert!(vq.is_broken());
        assert_eq!((vq.pop(), vq.add(&s, &[], 2)), (Err(Broken), Err(2)));
    }

    /// Each of these must break the queue without completing anything.
    #[test]
    fn catches_lying_devices() {
        for (id, index) in [(9999, 1), (64, 1), (0x1_0000, 1), (u32::MAX, 1), (0, 65), (0, u16::MAX)] {
            let (memory, mut slots) = (Memory::new(), slots());
            let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
            let device = Device { memory: &memory.0, seen: 0 };
            vq.add(&segments(1), &[], 1).unwrap();
            device.complete(id, 0);
            device.set(used_offset(SIZE) + 1, index);
            assert_eq!(vq.pop(), Err(Broken), "id {id:#x} index {index}");
        }
    }

    #[test]
    fn abandoning_returns_every_request_once() {
        let (memory, mut slots) = (Memory::new(), slots());
        let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        for cookie in [5, 6, 7] {
            vq.add(&segments(2), &segments(1), cookie).unwrap();
        }
        let mut left: Vec<u32> = std::iter::from_fn(|| vq.abandon()).collect();
        left.sort_unstable();
        assert_eq!((left, vq.pop()), (std::vec![5, 6, 7], Err(Broken)));
    }

    #[test]
    fn written_length_is_bounded() {
        let (memory, mut slots) = (Memory::new(), slots());
        let mut vq = Virtqueue::new(&mut slots, &memory.0, PA).unwrap();
        let mut device = Device { memory: &memory.0, seen: 0 };
        let s = segments(1);
        vq.add(&s, &s, 1).unwrap();
        let head = device.take();
        device.complete(head.into(), u32::MAX);
        assert_eq!(vq.pop(), done(1, s[0].length));
    }
}
