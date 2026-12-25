// SPDX-License-Identifier: MIT
//! The test engine: hardware queues whose only command is a NOP, completed by
//! a timer DPC. The counting rules are in `selene_core::queue`.
use crate::adapter::{Adapter, AdapterRef, Kind, Object};
use crate::ddk::*;
use crate::log::{Status, log};
use crate::os::{PoolBox, SpinGuard, current_irql};
use core::cell::UnsafeCell;
use core::ptr::{NonNull, null};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use selene_core::queue::Progress;

/// Long enough for several submissions to be outstanding at once.
const COMPLETION_DELAY_US: u32 = 1000;

pub struct HwQueue {
    adapter: AdapterRef,
    /// Windows' handle for the context, to report which one was lost.
    context: HANDLE,
    /// Reach this only through `Engine::state`.
    state: UnsafeCell<State>,
}

struct State {
    progress: Progress,
    /// Windows' kernel mapping of the progress fence, null until first used.
    fence: *const AtomicU64,
    previous: *const HwQueue,
    next: *const HwQueue,
}

/// The state shared by an adapter's queues, behind its spin lock.
pub struct Engine {
    /// Queues with commands to complete, oldest first. The links are in the
    /// queues, so submitting never allocates. DestroyHwQueue removes a queue
    /// from here and from `stuck` before freeing it, so both only ever point
    /// to live queues.
    head: *const HwQueue,
    tail: *const HwQueue,
    timer_armed: bool,
    resetting: bool,
    /// The queue that will never complete, or null.
    stuck: *const HwQueue,
    #[cfg(feature = "stall-once")]
    injected: bool,
}

impl Engine {
    pub const fn new() -> Self {
        Self {
            head: null(),
            tail: null(),
            timer_armed: false,
            resetting: false,
            stuck: null(),
            #[cfg(feature = "stall-once")]
            injected: false,
        }
    }

    pub fn timer_stopped(&mut self) {
        self.timer_armed = false;
    }

    fn state<'a>(&'a mut self, queue: &'a HwQueue) -> &'a mut State {
        // SAFETY: an adapter has one Engine, reachable only with its lock held,
        // and its queues' states are reachable only through it. Borrowing the
        // Engine mutably therefore makes this reference the only one.
        unsafe { &mut *queue.state.get() }
    }

    fn push(&mut self, queue: &HwQueue) {
        let last = self.tail;
        let state = self.state(queue);
        (state.previous, state.next) = (last, null());
        self.tail = queue;
        match linked(last) {
            Some(last) => self.state(last).next = queue,
            None => self.head = queue,
        }
    }

    /// `queue` must be linked.
    fn unlink(&mut self, queue: &HwQueue) {
        let state = self.state(queue);
        let (previous, next) = (state.previous, state.next);
        (state.previous, state.next) = (null(), null());
        match linked(previous) {
            Some(previous) => self.state(previous).next = next,
            None => self.head = next,
        }
        match linked(next) {
            Some(next) => self.state(next).previous = previous,
            None => self.tail = previous,
        }
    }

    fn pop<'a>(&mut self) -> Option<&'a HwQueue> {
        let first = linked(self.head)?;
        self.unlink(first);
        Some(first)
    }
}

/// Follow one of the Engine's own pointers, with its lock held. Use the result before
/// releasing the lock.
fn linked<'a>(queue: *const HwQueue) -> Option<&'a HwQueue> {
    // SAFETY: null or a live queue, which cannot be freed while the lock is
    // held; see Engine::head.
    unsafe { queue.as_ref() }
}

impl HwQueue {
    pub fn create(context: &Object) -> Option<HANDLE> {
        let state = State { progress: Progress::default(), fence: null(), previous: null(), next: null() };
        let (adapter, handle) = (context.adapter, context.windows_handle);
        let queue = PoolBox::new(Self { adapter, context: handle, state: UnsafeCell::new(state) })?;
        adapter.created(Kind::Queue);
        Some(queue.into_handle())
    }

    pub fn destroy(queue: PoolBox<Self>) {
        let adapter = queue.adapter;
        // The completion DPC holds this lock across every write to the fence.
        let mut engine = adapter.engine.lock();
        if core::ptr::eq(engine.stuck, &*queue) {
            engine.stuck = null();
        }
        let progress = engine.state(&queue).progress;
        if progress.is_pending() {
            engine.unlink(&queue);
        }
        drop(engine);
        let (submitted, completed, peak) = (progress.submitted(), progress.completed(), progress.peak());
        log!("DestroyHwQueue: submitted {submitted} completed {completed} peak {peak}");
        adapter.destroyed(Kind::Queue);
    }

    /// Queue the command that will signal `id` at `fence`. The caller checked
    /// the command itself; nothing of it needs to be kept.
    pub fn submit(&self, id: u64, fence: NonNull<AtomicU64>) -> NTSTATUS {
        let mut engine = self.adapter.engine.lock();
        if engine.resetting || !fence.is_aligned() {
            return STATUS_INVALID_PARAMETER;
        }
        let state = engine.state(self);
        if !state.fence.is_null() && state.fence != fence.as_ptr().cast_const() {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(accepted) = state.progress.submit(id) else { return STATUS_INVALID_PARAMETER };
        if accepted.was_idle {
            state.fence = fence.as_ptr();
            engine.push(self);
        }
        if !engine.timer_armed {
            engine.timer_armed = true;
            self.adapter.timer.start(COMPLETION_DELAY_US);
        }
        let irql = engine.previous_irql();
        drop(engine);
        if accepted.first {
            log!("SubmitCommandToHwQueue IRQL {irql}");
        }
        STATUS_SUCCESS
    }
}

/// The timer's DPC routine, at DISPATCH_LEVEL.
///
/// # Safety
/// `context` is the adapter that armed the timer. StopDevice waits for this
/// routine before the adapter can go away.
pub unsafe extern "C" fn complete(_dpc: *mut KDPC, context: PVOID, _: PVOID, _: PVOID) {
    // SAFETY: see above.
    let adapter = unsafe { &*context.cast::<Adapter>() };
    // The guard is gone before notify runs.
    let changed = complete_pending(&mut adapter.engine.lock());
    if changed {
        notify(adapter);
    }
}

/// Returns whether any fence changed.
fn complete_pending(engine: &mut SpinGuard<Engine>) -> bool {
    let mut changed = false;
    engine.timer_armed = false;
    while !engine.resetting {
        let Some(queue) = engine.pop() else { break };
        #[cfg(feature = "stall-once")]
        if !engine.injected {
            engine.injected = true;
            engine.stuck = queue;
            let progress = &mut engine.state(queue).progress;
            progress.stall();
            log!("deliberately stalled at {}", progress.completed());
            continue;
        }
        let State { progress, fence, .. } = engine.state(queue);
        // SAFETY: submit stored a valid fence before linking the queue, and
        // Windows keeps the mapping until DestroyHwQueue returns, which first
        // needs the lock we hold.
        let Some(fence) = (unsafe { fence.as_ref() }) else { continue };
        // Nothing to execute for a NOP. Publish each value in FIFO order
        // before the single coalesced interrupt.
        while let Some(value) = progress.complete_next() {
            fence.swap(value, SeqCst);
        }
        changed = true;
    }
    changed
}

/// Tell Windows to look at the fences. The engine lock must not be held.
fn notify(adapter: &Adapter) {
    adapter.complete_irql.store(current_irql(), Relaxed);
    let windows = adapter.windows();
    let Some(synchronize) = windows.DxgkCbSynchronizeExecution else { return };
    let mut ok = FALSE;
    let context = (&raw const *adapter).cast_mut().cast();
    // SAFETY: runs `interrupt` with our adapter before returning. The timer
    // only runs between StartDevice and StopDevice, when the handle is valid.
    let status = unsafe { synchronize(windows.DeviceHandle, Some(interrupt), context, 0, &mut ok) };
    if status < 0 || ok == FALSE {
        log!("Notify failed {}", Status(status));
    }
}

/// Runs at DIRQL, synchronised with the interrupt.
///
/// # Safety
/// `context` is the adapter that `notify` passed.
unsafe extern "C" fn interrupt(context: PVOID) -> BOOLEAN {
    // SAFETY: see above.
    let adapter = unsafe { &*context.cast::<Adapter>() };
    let windows = adapter.windows();
    // Zero is node and engine 0, the only ones.
    let mut data = DXGKARGCB_NOTIFY_INTERRUPT_DATA {
        InterruptType: DXGK_INTERRUPT_MONITORED_FENCE_SIGNALED,
        ..Default::default()
    };
    adapter.interrupt_irql.store(current_irql(), Relaxed);
    let (Some(notify), Some(queue_dpc)) = (windows.DxgkCbNotifyInterrupt, windows.DxgkCbQueueDpc) else {
        return FALSE;
    };
    // SAFETY: both must be called at DIRQL, as here. `data` is only read
    // during the call.
    unsafe {
        notify(windows.DeviceHandle, &mut data);
        queue_dpc(windows.DeviceHandle);
    }
    TRUE
}

/// Only the deliberately wedged queue has lost its state. Invalidate the OS
/// context, leaving the unexecuted fence untouched.
pub fn reset(adapter: &Adapter) -> NTSTATUS {
    let mut engine = adapter.engine.lock();
    engine.resetting = true;
    let lost = linked(engine.stuck).map(|queue| queue.context);
    engine.stuck = null();
    drop(engine);
    let windows = adapter.windows();
    let Some(context) = lost else { return STATUS_SUCCESS };
    let Some(invalidate) = windows.DxgkCbInvalidateHwContext else { return STATUS_NOT_SUPPORTED };
    let args =
        DXGKARGCB_INVALIDATEHWCONTEXT { hAdapter: windows.DeviceHandle, hHwContext: context, ..Default::default() };
    // SAFETY: Windows holds its context open while it resets the engine.
    let status = unsafe { invalidate(&args) };
    log!("InvalidateHwContext {}", Status(status));
    status
}

pub fn resume(adapter: &Adapter) {
    let mut engine = adapter.engine.lock();
    engine.resetting = false;
    if !engine.timer_armed && !engine.head.is_null() {
        adapter.timer.run_now();
    }
}

/// Windows gave up on the whole adapter: every pending queue is lost.
pub fn reset_all(adapter: &Adapter) {
    let mut engine = adapter.engine.lock();
    engine.resetting = true;
    engine.stuck = null();
    while let Some(queue) = engine.pop() {
        engine.state(queue).progress.stall();
    }
}
