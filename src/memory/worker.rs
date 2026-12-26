// SPDX-License-Identifier: MIT
//! The thread that takes memory from Windows, reports it and frees it.
use crate::ddk::*;
use crate::log::log;
use crate::os::{Event, Mutex, PoolBox, PoolSlice, milliseconds};
use crate::transport::{NO_VECTOR, Ring, Transport};
use crate::windows::{Chunk, LowMemory, Thread, Woken, clear, processors, read_memory, total_memory, wait};
use selene_core::balloon::{BLOCK, Policy, Step};

/// Features of the balloon device. The driver needs reporting, which discards
/// memory in pieces of any size. The device's older queue takes single pages.
const F_FREE_PAGE_HINT: u32 = 3;
const F_REPORTING: u32 = 5;
const QUEUE_SIZE: u16 = 32;
/// Write a log line after changes of this size.
const SHOWN: u64 = 1 << 30;

pub struct Worker {
    transport: Transport,
    stop: Event,
    ring: Mutex<Option<Ring<Chunk>>>,
    thread: Mutex<Option<Thread>>,
}

// SAFETY: the registers and queue can be used from any thread, one at a time.
unsafe impl Send for Worker {}

impl Worker {
    pub fn new(transport: Transport) -> Option<PoolBox<Self>> {
        let worker =
            PoolBox::new(Self { transport, stop: Event::new(), ring: Mutex::new(None), thread: Mutex::new(None) })?;
        // SAFETY: once, at its final address, and nobody else has it yet.
        unsafe { worker.stop.init() };
        Some(worker)
    }

    pub fn start(&self) -> NTSTATUS {
        let Err(status) = self.bring_up() else { return STATUS_SUCCESS };
        self.stop();
        status
    }

    fn bring_up(&self) -> Result<(), NTSTATUS> {
        let offered = self.transport.negotiate(1 << F_REPORTING)?;
        // The device numbers only the queues that it has: inflate, deflate,
        // statistics, then perhaps hints, then reports.
        let index = if offered & 1 << F_FREE_PAGE_HINT != 0 { 4 } else { 3 };
        let ring = self.transport.queue(index, QUEUE_SIZE, NO_VECTOR)?;
        ring.queue.without_interrupts();
        self.transport.run();
        *self.ring.lock() = Some(ring);
        clear(&self.stop);
        // SAFETY: `stop` joins the thread before the worker can go away.
        let thread = unsafe { Thread::start(Some(run), (&raw const *self).cast_mut().cast()) }?;
        thread.hurry();
        *self.thread.lock() = Some(thread);
        Ok(())
    }

    pub fn stop(&self) {
        self.stop.set();
        if let Some(thread) = self.thread.lock().take() {
            thread.join();
        }
        // The thread has reset the device. If that failed, the device may still
        // use the queue, so its memory is lost.
        let ring = self.ring.lock().take();
        if !self.transport.reset() {
            core::mem::forget(ring);
        }
    }
}

unsafe extern "C" fn run(context: PVOID) {
    // SAFETY: Thread::start got a worker, which outlives this thread.
    let worker = unsafe { &*context.cast_const().cast::<Worker>() };
    if let Some(ring) = worker.ring.lock().as_mut() {
        work(worker, ring);
    }
}

/// The memory that the host has been told about, and may be freed at any time.
struct Held {
    chunks: PoolSlice<Option<Chunk>>,
    count: usize,
    bytes: u64,
}

impl Held {
    /// Room for all of Windows' memory in the smallest possible chunks.
    fn new(total: u64) -> Option<Self> {
        let most = usize::try_from(total / BLOCK).ok()?;
        Some(Self { chunks: PoolSlice::new(most, || None)?, count: 0, bytes: 0 })
    }

    /// Without room, the chunk goes back to Windows.
    fn push(&mut self, chunk: Chunk) {
        if let Some(slot) = self.chunks.as_mut().get_mut(self.count) {
            self.bytes = self.bytes.saturating_add(chunk.bytes());
            self.count = self.count.saturating_add(1);
            *slot = Some(chunk);
        }
    }

    /// Free at least this much, if there is as much.
    fn free(&mut self, bytes: u64) {
        let keep = self.bytes.saturating_sub(bytes);
        while self.bytes > keep || (keep == 0 && self.count > 0) {
            let Some(last) = self.count.checked_sub(1) else { return };
            let chunk = self.chunks.as_mut().get_mut(last).and_then(Option::take);
            self.bytes = self.bytes.saturating_sub(chunk.map_or(0, |chunk| chunk.bytes()));
            self.count = last;
        }
    }
}

/// Take, report and free memory until the worker is told to stop.
fn work(worker: &Worker, ring: &mut Ring<Chunk>) {
    let total = total_memory();
    let Some(mut held) = Held::new(total) else { return };
    let mut policy = Policy::new(total, processors());
    let low = LowMemory::open();
    let mut woken = Woken::Timeout;
    let mut shown = 0;
    while woken != Woken::Stop {
        // Only once the host is done with a chunk may Windows use it again.
        while let Ok(Some(done)) = ring.queue.pop() {
            held.push(done.cookie);
        }
        let now = milliseconds();
        // Without figures, hold nothing.
        let reading = read_memory().unwrap_or_default();
        let (step, pause) = policy.next(now, &reading, held.bytes, woken == Woken::LowMemory);
        match step {
            // The host is slow or gone. Don't hand it more.
            Step::Take | Step::Search if ring.queue.num_free() < ring.queue.size() / 2 => {}
            Step::Take | Step::Search => {
                if !take(ring, step == Step::Search) {
                    policy.refused(now, step);
                }
            }
            Step::Free(bytes) => held.free(bytes),
            Step::Rest => {}
        }
        if held.bytes.abs_diff(shown) >= SHOWN || (held.bytes == 0 && shown != 0) {
            shown = held.bytes;
            log!("memory: holding {} MB, {} MB available", shown >> 20, reading.available >> 20);
        }
        woken = wait(&worker.stop, low.as_ref().filter(|_| held.bytes > 0), pause);
    }
    // Memory that the host was told about can only be freed when the host can't
    // discard it any more.
    let quiet = worker.transport.reset();
    while let Some(chunk) = ring.queue.abandon() {
        if !quiet {
            core::mem::forget(chunk);
        }
    }
}

/// Take a chunk from Windows and tell the host. False if there was none.
fn take(ring: &mut Ring<Chunk>, search: bool) -> bool {
    let Some(chunk) = Chunk::new(search) else { return false };
    let Some((segments, blocks)) = chunk.segments() else {
        log!("memory: unexpected pages");
        return false;
    };
    // The chunk comes back, and goes back to Windows, if the queue is full.
    let sent = ring.queue.add(&[], segments.get(..blocks).unwrap_or(&[]), chunk).is_ok();
    ring.kick();
    sent
}
