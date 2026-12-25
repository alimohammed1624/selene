// SPDX-License-Identifier: MIT
//! Requests to the host and their answers.
use crate::ddk::*;
use crate::engine::HwQueue;
use crate::log::{Hex, log};
use crate::os::{Buffer, Event, MAX_SEGMENTS, PoolBox, Shared};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use selene_core::virtio_gpu::*;
use selene_core::virtqueue::Segment;
use selene_core::wddm::Batch;
use selene_core::wire::Wire;

/// Room for the longest answer we ask for: a capset.
pub const MAX_CAPSET: usize = 160;
const RESPONSE: usize = CapsetAnswer::SIZE;

/// One command and the space for its answer. The device may read and write
/// `memory` from the moment the request is queued until it is answered or the
/// device has been reset.
pub struct Request {
    pub owner: Owner,
    /// Links requests that wait for room in the ring.
    pub next: Option<PoolBox<Request>>,
    /// The answer comes first, then the command.
    memory: Buffer,
    kind: u32,
    /// The virtio fence the host must return, for queue submissions.
    fence: Option<u64>,
}

/// Who to tell about the answer.
pub enum Owner {
    Call(Shared<Waiter>),
    /// A hardware queue and the ID of its command.
    Queue(Shared<HwQueue>, u64),
    /// Already told.
    Nobody,
}

type Segments = ([Segment; MAX_SEGMENTS], usize);

impl Request {
    /// `None` if out of memory. Callable up to DISPATCH_LEVEL.
    pub fn new<T: Wire>(command: &T, payload: &[u8], owner: Owner) -> Option<PoolBox<Self>> {
        let end = RESPONSE.checked_add(T::SIZE)?.checked_add(payload.len())?;
        let mut memory = Buffer::new(end)?;
        let mut rest = memory.bytes_mut().get_mut(RESPONSE..)?;
        command.write(&mut rest)?;
        rest.get_mut(..payload.len())?.copy_from_slice(payload);
        let kind = Header::read(&mut memory.bytes().get(RESPONSE..)?)?.kind;
        PoolBox::new(Self { owner, next: None, memory, kind, fence: None })
    }

    /// Commands whose completion the host must confirm with this fence.
    pub fn set_fence(&mut self, id: u64) -> Option<()> {
        let command = self.memory.bytes_mut().get_mut(RESPONSE..)?;
        let mut header = Header::read(&mut &*command)?;
        header.fence_id = id;
        header.flags |= FLAG_FENCE | FLAG_RING_INDEX;
        self.fence = Some(id);
        header.write(&mut &mut *command)
    }

    /// What the device reads and what it writes.
    pub fn segments(&self) -> Option<(Segments, Segments)> {
        Some((self.memory.segments(RESPONSE..self.memory.len())?, self.memory.segments(0..RESPONSE)?))
    }

    /// Decode the answer. What the device did not write reads as zero. `None`
    /// if it is not a `kind`. Only for a request the device has given back.
    fn answer<T: Wire>(&self, written: u32, kind: u32) -> Option<T> {
        let mut bytes = self.memory.bytes().get(..RESPONSE)?;
        if usize::try_from(written).ok()? < Header::SIZE {
            log!("the host answered command {} with {written} bytes", Hex(self.kind));
            return None;
        }
        let header = Header::read(&mut &*bytes)?;
        if header.kind != kind {
            log!("the host answered command {} with {}", Hex(self.kind), Hex(header.kind));
            return None;
        }
        T::read(&mut bytes)
    }

    /// Whether the host did what a hardware queue asked for: it returned our
    /// own fence, or answered the test command, which cannot have one.
    pub fn finished(&self, written: u32) -> bool {
        match self.fence {
            Some(id) => self.answer::<Header>(written, RESP_OK_NODATA).is_some_and(|answer| {
                let ours = answer.flags & FLAG_FENCE != 0 && answer.fence_id == id;
                if !ours {
                    log!("the host returned the wrong fence");
                }
                ours
            }),
            None => self.answer::<CapsetInfo>(written, RESP_OK_CAPSET_INFO).is_some(),
        }
    }
}

/// Waits for one answer.
pub struct Waiter {
    event: Event,
    /// Written once, before `event` is set, and read only after that.
    answer: UnsafeCell<Option<(PoolBox<Request>, u32)>>,
}

impl Waiter {
    pub fn new() -> Option<Shared<Self>> {
        let waiter = Shared::new(Self { event: Event::new(), answer: UnsafeCell::new(None) })?;
        // SAFETY: it is at its final address and nobody else has it yet.
        unsafe { waiter.event.init() };
        Some(waiter)
    }

    /// Hand over the answer, or `None` if there will not be one.
    pub fn finish(&self, answer: Option<(PoolBox<Request>, u32)>) {
        // SAFETY: called once, by whoever took the request out of the ring or
        // the waiting list. The waiting thread does not look before the event.
        unsafe { *self.answer.get() = answer };
        self.event.set();
    }

    pub fn wait(&self, milliseconds: u32) -> bool {
        self.event.wait(milliseconds)
    }

    /// Only after `wait` returned true.
    pub fn read<T: Wire>(&self, kind: u32) -> Result<T, NTSTATUS> {
        // SAFETY: the event is set, so `finish` is done and nobody writes.
        match unsafe { &*self.answer.get() } {
            Some((request, written)) => request.answer(*written, kind).ok_or(STATUS_DEVICE_PROTOCOL_ERROR),
            None => Err(STATUS_DEVICE_REMOVED),
        }
    }
}

/// A virtio-gpu context on the host.
pub struct HostContext {
    pub id: u32,
    /// The device start it belongs to. A reset destroys every context.
    pub epoch: u32,
    /// Commands from hardware queues that the host has not answered.
    pub in_flight: AtomicU32,
}

impl HostContext {
    pub fn is_idle(&self) -> bool {
        self.in_flight.load(Relaxed) == 0
    }
    pub fn header(&self, kind: u32) -> Header {
        Header { kind, context_id: self.id, ..Header::ZERO }
    }
    /// The command that carries a batch, which goes after it as payload.
    pub fn submit(&self, batch: &Batch) -> Submit3d {
        let mut header = self.header(CMD_SUBMIT_3D);
        header.ring_index = batch.ring;
        Submit3d { header, size: batch.commands.len() as u32, padding: 0 }
    }
}
