// SPDX-License-Identifier: MIT
//! The path to the host and back: the control queue, Windows' hardware queues
//! that feed it, completion, and recovery from a timeout. The counting rules
//! are in `selene_core::queue`.
use crate::adapter::{Adapter, AdapterRef, Kind};
use crate::ddk::*;
use crate::device::{Context, Parent, Process};
use crate::host::{HostContext, Owner, Request};
use crate::log::{Status, log};
use crate::os::{PoolBox, Shared, current_irql, milliseconds};
use crate::virtio::Ring;
use core::cell::UnsafeCell;
use core::ptr::{NonNull, null};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use selene_core::queue::Progress;
use selene_core::virtio_gpu::{CMD_GET_CAPSET_INFO, GetCapsetInfo, Header};
use selene_core::wddm::{Submission, limits};
use selene_core::wire::Wire;

/// Windows resets the engine after a command has run for two seconds by
/// default. It does not say which queue it gave up on, so a reset drops the
/// queues whose oldest command has been running for at least this long.
const STUCK_MILLISECONDS: u64 = 1500;

pub struct HwQueue {
    adapter: AdapterRef,
    /// Windows' handle for the context, to report which one was lost.
    context: HANDLE,
    /// Where Venus commands go. Without one, only the test command is allowed.
    host: Option<Shared<HostContext>>,
    process: Option<Parent<Process>>,
    /// Reach this only through `Engine::state`.
    state: UnsafeCell<State>,
}

struct State {
    progress: Progress,
    /// Windows' kernel mapping of the progress fence, null until first used
    /// and again once Windows has destroyed the queue.
    fence: *const AtomicU64,
    /// When the oldest pending command became the oldest.
    since: u64,
    /// Lost in a reset, and Windows has yet to be told.
    unreported: bool,
    previous: *const HwQueue,
    next: *const HwQueue,
}

/// The state shared by an adapter's queues, behind its spin lock.
pub struct Engine {
    /// The control queue, while the device is running.
    ring: Option<Ring>,
    /// Requests that did not fit in the ring, oldest first.
    waiting: Waiting,
    /// The host stopped answering. Nothing more is sent until a restart.
    lost: bool,
    next_fence: u64,
    /// Every queue between CreateHwQueue and DestroyHwQueue. The links are in
    /// the queues, and `HwQueue::destroy` unlinks before giving up ownership,
    /// so this only ever points to live queues.
    queues: *const HwQueue,
    /// Between ResetHwEngine and ResumeHwEngine Windows expects no progress.
    resetting: bool,
    #[cfg(feature = "stall-once")]
    injected: bool,
}

/// A first-in, first-out list of requests, linked through `Request::next`.
#[derive(Default)]
struct Waiting {
    head: Option<PoolBox<Request>>,
    /// The last request, or null when empty.
    tail: *mut Request,
}

impl Waiting {
    fn push(&mut self, mut request: PoolBox<Request>) {
        request.next = None;
        let last = request.as_ptr();
        // SAFETY: tail is null or the last request, which `head` owns. We have
        // the only access to the list.
        match unsafe { self.tail.as_mut() } {
            Some(tail) => tail.next = Some(request),
            None => self.head = Some(request),
        }
        self.tail = last;
    }
    fn push_front(&mut self, mut request: PoolBox<Request>) {
        request.next = self.head.take();
        if request.next.is_none() {
            self.tail = request.as_ptr();
        }
        self.head = Some(request);
    }
    fn pop(&mut self) -> Option<PoolBox<Request>> {
        let mut first = self.head.take()?;
        self.head = first.next.take();
        if self.head.is_none() {
            self.tail = core::ptr::null_mut();
        }
        Some(first)
    }
}

impl Engine {
    pub const fn new() -> Self {
        Self {
            ring: None,
            waiting: Waiting { head: None, tail: core::ptr::null_mut() },
            lost: false,
            next_fence: 0,
            queues: null(),
            resetting: false,
            #[cfg(feature = "stall-once")]
            injected: false,
        }
    }

    pub fn attach(&mut self, ring: Ring) {
        self.ring = Some(ring);
        self.lost = false;
    }
    /// From here on, requests are refused and nothing touches the device.
    pub fn detach(&mut self) -> Option<Ring> {
        self.ring.take()
    }
    pub fn is_attached(&self) -> bool {
        self.ring.is_some()
    }
    pub fn is_lost(&self) -> bool {
        self.lost
    }
    pub fn set_lost(&mut self) {
        self.lost = true;
    }

    /// Queue a request. The host sees requests in the order of these calls.
    pub fn send(&mut self, request: PoolBox<Request>) {
        if self.lost || self.ring.is_none() {
            return self.refuse(request);
        }
        self.waiting.push(request);
        self.fill();
    }

    /// Move waiting requests into the ring, as far as they fit.
    fn fill(&mut self) {
        while let Some(request) = self.waiting.pop() {
            let Some(((readable, r), (writable, w))) = request.segments() else {
                self.refuse(request); // Impossible for the sizes we send.
                continue;
            };
            let Some(ring) = &mut self.ring else { return self.refuse(request) };
            let (readable, writable) = (readable.get(..r).unwrap_or(&[]), writable.get(..w).unwrap_or(&[]));
            if let Err(request) = ring.queue.add(readable, writable, request) {
                self.waiting.push_front(request);
                break;
            }
        }
        if let Some(ring) = &mut self.ring {
            ring.kick();
        }
    }

    /// Tell the owner that there will be no answer.
    pub fn refuse(&mut self, request: PoolBox<Request>) {
        match &request.owner {
            Owner::Nobody => {}
            Owner::Call(waiter) => waiter.finish(None),
            Owner::Queue(queue, _) => {
                self.state(queue).progress.stall();
                queue.answered();
            }
        }
    }
    pub fn refuse_waiting(&mut self) {
        while let Some(request) = self.waiting.pop() {
            self.refuse(request);
        }
    }

    /// Process everything the host has answered. Returns whether any fence
    /// changed, in which case Windows must be told.
    pub fn collect(&mut self) -> bool {
        let mut changed = false;
        while let Some(ring) = &mut self.ring {
            let (mut request, written) = match ring.queue.pop() {
                Ok(Some(completion)) => (completion.cookie, completion.written),
                Ok(None) => break,
                Err(_) => {
                    if !self.lost {
                        log!("the device broke the virtqueue protocol");
                    }
                    self.lost = true;
                    break;
                }
            };
            // The owner leaves the request, or a waiter would own itself.
            match core::mem::replace(&mut request.owner, Owner::Nobody) {
                Owner::Nobody => {}
                Owner::Call(waiter) => waiter.finish(Some((request, written))),
                Owner::Queue(queue, id) => {
                    let done = request.finished(written);
                    let progress = &mut self.state(&queue).progress;
                    if !done || !progress.finish(id) {
                        // The host refused the command. It has not run, so its
                        // fence must never be signalled.
                        progress.stall();
                    }
                    queue.answered();
                    changed |= !self.resetting && self.publish(&queue);
                }
            }
        }
        self.fill();
        changed
    }

    /// Write the queue's fence if commands have retired.
    fn publish(&mut self, queue: &HwQueue) -> bool {
        let state = self.state(queue);
        let Some(value) = state.progress.retire() else { return false };
        state.since = milliseconds();
        // SAFETY: Windows keeps the mapping it passed to `submit` until
        // DestroyHwQueue returns, and `destroy` clears the pointer first.
        let Some(fence) = (unsafe { state.fence.as_ref() }) else { return false };
        fence.swap(value, SeqCst);
        true
    }

    fn state<'a>(&'a mut self, queue: &'a HwQueue) -> &'a mut State {
        // SAFETY: an adapter has one Engine, reachable only with its lock held,
        // and its queues' states are reachable only through it. Borrowing the
        // Engine mutably therefore makes this reference the only one.
        unsafe { &mut *queue.state.get() }
    }

    fn link(&mut self, queue: &HwQueue) {
        let first = self.queues;
        self.state(queue).next = first;
        if let Some(first) = linked(first) {
            self.state(first).previous = queue;
        }
        self.queues = queue;
    }

    fn unlink(&mut self, queue: &HwQueue) {
        let state = self.state(queue);
        let (previous, next) = (state.previous, state.next);
        (state.previous, state.next) = (null(), null());
        match linked(previous) {
            Some(previous) => self.state(previous).next = next,
            None => self.queues = next,
        }
        if let Some(next) = linked(next) {
            self.state(next).previous = previous;
        }
    }

    /// Visit every queue.
    fn each(&mut self, mut visit: impl FnMut(&mut Self, &HwQueue)) {
        let mut at = self.queues;
        while let Some(queue) = linked(at) {
            visit(self, queue);
            at = self.state(queue).next;
        }
    }

    /// Give up on queues whose oldest command is at least this old.
    fn drop_older_than(&mut self, age: u64) -> bool {
        let (now, mut any) = (milliseconds(), false);
        self.each(|engine, queue| {
            let state = engine.state(queue);
            // A stalled queue has refused commands that Windows waits for.
            let waiting = state.progress.submitted() != state.progress.completed();
            if waiting
                && !state.fence.is_null()
                && (state.progress.is_stalled() || now.saturating_sub(state.since) >= age)
            {
                state.progress.stall();
                state.unreported = true;
                any = true;
            }
        });
        any
    }

    fn next_unreported(&mut self) -> Option<HANDLE> {
        let mut context = None;
        self.each(|engine, queue| {
            let state = engine.state(queue);
            if context.is_none() && core::mem::take(&mut state.unreported) {
                context = Some(queue.context);
            }
        });
        context
    }
}

/// Follow one of the Engine's own pointers, with its lock held. Use the result
/// before releasing the lock.
fn linked<'a>(queue: *const HwQueue) -> Option<&'a HwQueue> {
    // SAFETY: null or a live queue, which cannot be freed while the lock is
    // held; see Engine::queues.
    unsafe { queue.as_ref() }
}

impl HwQueue {
    pub fn create(context: &Context) -> Option<HANDLE> {
        let state = State {
            progress: Progress::default(),
            fence: null(),
            since: 0,
            unreported: false,
            previous: null(),
            next: null(),
        };
        let (adapter, process) = (context.adapter, context.process);
        if process.is_some_and(|process| !process.queues.take(1, limits::QUEUES)) {
            return None;
        }
        let (handle, host) = (context.windows_handle, context.host.clone());
        let queue = Shared::new(Self { adapter, context: handle, host, process, state: UnsafeCell::new(state) });
        let Some(queue) = queue else {
            process.inspect(|process| process.queues.give_back(1));
            return None;
        };
        adapter.engine.lock().link(&queue);
        adapter.created(Kind::Queue);
        Some(queue.into_handle())
    }

    /// Requests that are still on the host keep the memory alive, but they can
    /// no longer reach Windows' fence.
    pub fn destroy(queue: Shared<Self>) {
        let adapter = queue.adapter;
        let mut engine = adapter.engine.lock();
        engine.unlink(&queue);
        let state = engine.state(&queue);
        state.fence = null();
        let progress = state.progress;
        state.progress.stall();
        drop(engine);
        if let Some(process) = queue.process {
            process.queues.give_back(1);
        }
        let (submitted, completed, peak) = (progress.submitted(), progress.completed(), progress.peak());
        log!("DestroyHwQueue: submitted {submitted} completed {completed} peak {peak}");
        adapter.destroyed(Kind::Queue);
    }

    /// One of our requests has left the ring.
    fn answered(&self) {
        if let Some(host) = &self.host {
            host.in_flight.fetch_sub(1, Relaxed);
        }
    }

    pub fn accepts(&self, submission: &Submission) -> bool {
        matches!(submission, Submission::TestNop) || self.host.is_some()
    }

    /// Send the command that will signal `id` at `fence`.
    pub fn submit(queue: &Shared<Self>, submission: &Submission, id: u64, fence: NonNull<AtomicU64>) -> NTSTATUS {
        let owner = Owner::Queue(queue.clone(), id);
        let request = match (submission, &queue.host) {
            (Submission::Venus(batch), Some(host)) => Request::new(&host.submit(batch), batch.commands, owner),
            // Any command would do. This one needs no context and changes
            // nothing, and its answer shows that the host got this far.
            (Submission::TestNop, _) => {
                let header = Header { kind: CMD_GET_CAPSET_INFO, ..Header::ZERO };
                Request::new(&GetCapsetInfo { header, ..GetCapsetInfo::ZERO }, &[], owner)
            }
            _ => return STATUS_INVALID_PARAMETER,
        };
        let mut engine = queue.adapter.engine.lock();
        if engine.resetting || !fence.is_aligned() {
            return STATUS_INVALID_PARAMETER;
        }
        let next_fence = engine.next_fence.wrapping_add(1);
        let state = engine.state(queue);
        if !state.fence.is_null() && state.fence != fence.as_ptr().cast_const() {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(accepted) = state.progress.submit(id) else { return STATUS_INVALID_PARAMETER };
        state.fence = fence.as_ptr();
        if accepted.was_idle {
            state.since = milliseconds();
        }
        // Windows has counted this command, so without memory for it the queue
        // is lost and Windows' timeout reports that.
        let Some(mut request) = request else {
            state.progress.stall();
            return STATUS_SUCCESS;
        };
        #[cfg(feature = "stall-once")]
        if !engine.injected {
            engine.injected = true;
            let progress = &mut engine.state(queue).progress;
            progress.stall();
            log!("deliberately stalled at {}", progress.completed());
            return STATUS_SUCCESS;
        }
        if matches!(submission, Submission::Venus(_)) && request.set_fence(next_fence).is_some() {
            engine.next_fence = next_fence;
        }
        if let Some(host) = &queue.host {
            host.in_flight.fetch_add(1, Relaxed);
        }
        engine.send(request);
        let irql = engine.previous_irql();
        drop(engine);
        if accepted.first {
            log!("SubmitCommandToHwQueue IRQL {irql}");
        }
        STATUS_SUCCESS
    }
}

/// Tell Windows to look at the fences. The engine lock must not be held.
pub fn notify(adapter: &Adapter) {
    adapter.complete_irql.store(current_irql(), Relaxed);
    let windows = adapter.windows();
    let Some(synchronize) = windows.DxgkCbSynchronizeExecution else { return };
    let mut ok = FALSE;
    let context = (&raw const *adapter).cast_mut().cast();
    // SAFETY: runs `interrupt` with our adapter before returning. Completions
    // only arrive between StartDevice and StopDevice, when the handle is valid.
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

/// Wait until neither the interrupt routine nor a DPC is running any more.
/// PASSIVE_LEVEL, after telling the interrupt routine to ignore interrupts.
pub fn settle_interrupts(adapter: &Adapter) {
    unsafe extern "C" fn nothing(_: PVOID) -> BOOLEAN {
        TRUE
    }
    let windows = adapter.windows();
    let mut ok = FALSE;
    if let Some(synchronize) = windows.DxgkCbSynchronizeExecution {
        // SAFETY: `nothing` ignores its context. The call returns once it has
        // had the interrupt lock.
        unsafe { synchronize(windows.DeviceHandle, Some(nothing), core::ptr::null_mut(), 0, &mut ok) };
    }
    // SAFETY: PASSIVE_LEVEL.
    unsafe { KeFlushQueuedDpcs() };
}

/// Drop the queues that are stuck and tell Windows which contexts that costs.
/// Their unfinished fences stay as they are.
pub fn reset(adapter: &Adapter) -> NTSTATUS {
    let mut engine = adapter.engine.lock();
    engine.resetting = true;
    if !engine.drop_older_than(STUCK_MILLISECONDS) {
        engine.drop_older_than(0);
    }
    drop(engine);
    let windows = adapter.windows();
    let Some(invalidate) = windows.DxgkCbInvalidateHwContext else { return STATUS_NOT_SUPPORTED };
    let mut result = STATUS_SUCCESS;
    loop {
        let lost = adapter.engine.lock().next_unreported();
        let Some(context) = lost else { return result };
        let args =
            DXGKARGCB_INVALIDATEHWCONTEXT { hAdapter: windows.DeviceHandle, hHwContext: context, ..Default::default() };
        // SAFETY: Windows holds its context open while it resets the engine.
        let status = unsafe { invalidate(&args) };
        log!("InvalidateHwContext {}", Status(status));
        if status < 0 {
            result = status;
        }
    }
}

/// Publish what finished during the reset.
pub fn resume(adapter: &Adapter) {
    let mut engine = adapter.engine.lock();
    engine.resetting = false;
    let mut changed = false;
    engine.each(|engine, queue| changed |= engine.publish(queue));
    drop(engine);
    if changed {
        notify(adapter);
    }
}

/// Windows gave up on the whole adapter: every pending queue is lost.
pub fn reset_all(adapter: &Adapter) {
    let mut engine = adapter.engine.lock();
    engine.resetting = true;
    // Makes RestartFromTimeout reset the device.
    engine.lost = true;
    engine.each(|engine, queue| engine.state(queue).progress.stall());
}
