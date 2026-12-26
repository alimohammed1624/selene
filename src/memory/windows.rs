// SPDX-License-Identifier: MIT
//! What the driver asks of Windows' memory manager: pages, how much is left,
//! and a thread to work in.
use crate::ddk::*;
use crate::os::{Event, KERNEL_MODE, relative_time};
use core::ptr::{NonNull, null_mut};
use selene_core::balloon::{BLOCK, CHUNK, Reading};
use selene_core::virtqueue::Segment;

const PAGE: u64 = PAGE_SIZE as u64;
const PAGES_PER_BLOCK: usize = (BLOCK / PAGE) as usize;
/// The most blocks in a chunk, and the most segments in a request.
pub const MAX_BLOCKS: usize = (CHUNK / BLOCK) as usize;

/// Physical pages that belong to the driver, in blocks of BLOCK bytes that are
/// contiguous and aligned. The driver never maps or touches them.
pub struct Chunk {
    mdl: NonNull<MDL>,
}

impl Chunk {
    /// Up to CHUNK bytes, or `None` if Windows finds no blocks. Free blocks take
    /// it half a millisecond. With `search` it also makes blocks from pages that
    /// hold cached files, for which it needs 10 to 40.
    pub fn new(search: bool) -> Option<Self> {
        const FLAGS: u32 = MM_DONT_ZERO_ALLOCATION | MM_ALLOCATE_REQUIRE_CONTIGUOUS_CHUNKS;
        let flags = if search { FLAGS } else { FLAGS | MM_ALLOCATE_FAST_LARGE_PAGES };
        let at = |address: u64| LARGE_INTEGER { QuadPart: address.cast_signed() };
        // SAFETY: at PASSIVE_LEVEL. Any physical address will do.
        let mdl = unsafe { MmAllocatePagesForMdlEx(at(0), at(i64::MAX as u64), at(BLOCK), CHUNK, MmCached, flags) };
        Some(Self { mdl: NonNull::new(mdl)? })
    }

    pub fn bytes(&self) -> u64 {
        // SAFETY: Windows filled in the list, and nobody changes it.
        unsafe { self.mdl.as_ref() }.ByteCount.into()
    }

    /// The blocks, each checked, or `None` if Windows returned anything else.
    pub fn segments(&self) -> Option<([Segment; MAX_BLOCKS], usize)> {
        let pages = usize::try_from(self.bytes() / PAGE).ok()?;
        // SAFETY: an array with one entry for each page follows the list's header.
        let frames = unsafe { core::slice::from_raw_parts(self.mdl.as_ptr().add(1).cast::<u64>(), pages) };
        let mut segments = [Segment { address: 0, length: 0 }; MAX_BLOCKS];
        let mut count = 0usize;
        for block in frames.chunks(PAGES_PER_BLOCK) {
            let first = *block.first()?;
            let whole = block.len() == PAGES_PER_BLOCK && first.is_multiple_of(PAGES_PER_BLOCK as u64);
            if !whole || !(first..).zip(block).all(|(expected, frame)| expected == *frame) {
                return None;
            }
            *segments.get_mut(count)? = Segment { address: first.checked_mul(PAGE)?, length: BLOCK as u32 };
            count = count.checked_add(1)?;
        }
        Some((segments, count))
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        // SAFETY: we own the pages and the list, and nothing uses them any more.
        unsafe {
            MmFreePagesFromMdl(self.mdl.as_ptr());
            ExFreePoolWithTag(self.mdl.as_ptr().cast(), 0);
        }
    }
}

unsafe extern "C" {
    // The documentation covers this function, but the kernel headers leave it out.
    fn ZwQuerySystemInformation(class: u32, information: PVOID, length: u32, returned: *mut u32) -> NTSTATUS;
}

/// The size of the memory that Windows was given.
pub fn total_memory() -> u64 {
    // SAFETY: at PASSIVE_LEVEL. The list ends with an empty entry, and is ours to free.
    unsafe {
        let list = MmGetPhysicalMemoryRanges();
        let (mut total, mut at) = (0u64, list.cast_const());
        while let Some(range) = at.as_ref() {
            if range.NumberOfBytes.QuadPart == 0 {
                break;
            }
            total = total.saturating_add(range.NumberOfBytes.QuadPart.cast_unsigned());
            at = at.add(1);
        }
        if !list.is_null() {
            ExFreePoolWithTag(list.cast(), 0);
        }
        total
    }
}

pub fn processors() -> u32 {
    // SAFETY: only reads a number.
    unsafe { KeQueryActiveProcessorCountEx(ALL_PROCESSOR_GROUPS as u16) }
}

/// How much memory is left.
pub fn read_memory() -> Option<Reading> {
    /// SystemPerformanceInformation and the size of its structure.
    const PERFORMANCE: u32 = 2;
    const WORDS: usize = 312 / 4;
    /// The structure starts with the time that the processors were idle, in
    /// units of 100 ns. AvailablePages, CommittedPages and CommitLimit follow
    /// later. Microsoft documents the structure's size, not its fields, so the
    /// policy checks the values.
    const PAGES: usize = 11;
    let mut words = [0u32; WORDS];
    // SAFETY: writes at most the given length, at PASSIVE_LEVEL.
    let status = unsafe { ZwQuerySystemInformation(PERFORMANCE, words.as_mut_ptr().cast(), 312, null_mut()) };
    let [available, committed, limit] =
        words.get(PAGES..)?.first_chunk()?.map(|pages: u32| u64::from(pages).saturating_mul(PAGE));
    let [low, high, ..] = words;
    let idle = (u64::from(high) << 32 | u64::from(low)) / 10_000;
    let (free, evicted) = read_lists().unwrap_or((available, 0));
    (status >= 0).then_some(Reading { available, free, evicted, committed, limit, idle })
}

/// How much memory holds nothing, and how much was ever taken from the file
/// cache for something else.
fn read_lists() -> Option<(u64, u64)> {
    /// SystemMemoryListInformation: pages that hold zeros, other free pages,
    /// three more numbers, the cached pages of eight priorities, how many of
    /// those were reused, and one more. Tools like Sysinternals' RAMMap show
    /// them. Without them the driver only notices later that memory is short.
    const LISTS: u32 = 80;
    let mut lists = [0u64; 22];
    let size = size_of_val(&lists) as u32;
    // SAFETY: writes at most the given length, at PASSIVE_LEVEL.
    let status = unsafe { ZwQuerySystemInformation(LISTS, lists.as_mut_ptr().cast(), size, null_mut()) };
    let sum = |lists: &[u64]| lists.iter().fold(0u64, |sum, pages| sum.saturating_add(*pages)).saturating_mul(PAGE);
    (status >= 0).then_some((sum(lists.get(..2)?), sum(lists.get(13..21)?)))
}

/// Windows' own signal that memory is running out.
pub struct LowMemory {
    event: NonNull<KEVENT>,
    handle: HANDLE,
}

impl LowMemory {
    pub fn open() -> Option<Self> {
        let name = utf16(b"\\KernelObjects\\LowMemoryCondition");
        let mut text = UNICODE_STRING { Length: 66, MaximumLength: 66, Buffer: name.as_ptr().cast_mut() };
        let mut handle = null_mut();
        // SAFETY: at PASSIVE_LEVEL; both locals outlive the call.
        let event = unsafe { IoCreateNotificationEvent(&mut text, &mut handle) };
        Some(Self { event: NonNull::new(event)?, handle })
    }
}

impl Drop for LowMemory {
    fn drop(&mut self) {
        // SAFETY: opened by IoCreateNotificationEvent and not used again.
        unsafe { ZwClose(self.handle) };
    }
}

fn utf16(text: &[u8; 33]) -> [u16; 33] {
    text.map(u16::from)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woken {
    Stop,
    LowMemory,
    Timeout,
}

/// Make an event that was set wait again.
pub fn clear(event: &Event) {
    // SAFETY: the event is initialised; the kernel serialises access.
    unsafe { KeClearEvent(event.as_ptr()) };
}

/// Wait for an event, optionally for low memory, or until the time is up.
pub fn wait(stop: &Event, low: Option<&LowMemory>, milliseconds: u32) -> Woken {
    let mut objects = [stop.as_ptr().cast(), low.map_or(null_mut(), |low| low.event.as_ptr().cast())];
    let count = if low.is_some() { 2 } else { 1 };
    // SAFETY: both events outlive the call, as does the timeout. Up to three
    // objects need no wait blocks from us.
    let status = unsafe {
        let mut timeout = relative_time(milliseconds);
        let reason = _KWAIT_REASON::Executive;
        KeWaitForMultipleObjects(
            count,
            objects.as_mut_ptr(),
            WaitAny,
            reason,
            KERNEL_MODE,
            FALSE,
            &mut timeout,
            null_mut(),
        )
    };
    match status {
        0 => Woken::Stop,
        1 => Woken::LowMemory,
        _ => Woken::Timeout,
    }
}

/// A thread of the system process.
pub struct Thread(NonNull<core::ffi::c_void>);

impl Thread {
    /// # Safety
    /// `context` stays valid for `run` until `join` returns.
    pub unsafe fn start(run: PKSTART_ROUTINE, context: PVOID) -> Result<Self, NTSTATUS> {
        let mut handle = null_mut();
        // SAFETY: the caller's promise; at PASSIVE_LEVEL. The handle belongs to
        // the system process, where the framework calls us.
        let status = unsafe {
            PsCreateSystemThread(&mut handle, THREAD_ALL_ACCESS, null_mut(), null_mut(), null_mut(), run, context)
        };
        if status < 0 {
            return Err(status);
        }
        let mut thread = null_mut();
        // SAFETY: a handle that we just got and close afterwards.
        unsafe {
            ObReferenceObjectByHandle(handle, THREAD_ALL_ACCESS, null_mut(), KERNEL_MODE, &mut thread, null_mut());
            ZwClose(handle);
        }
        // A valid handle from the kernel always leads to its object.
        NonNull::new(thread).map(Self).ok_or(STATUS_INSUFFICIENT_RESOURCES)
    }

    /// Run before all ordinary threads: a game that loads with all processors
    /// must not keep the driver from returning memory.
    pub fn hurry(&self) {
        const LOW_REALTIME_PRIORITY: i32 = 16;
        // SAFETY: a thread that we hold a reference to.
        unsafe { KeSetPriorityThread(self.0.as_ptr().cast(), LOW_REALTIME_PRIORITY) };
    }

    /// Wait until the thread has ended.
    pub fn join(self) {
        // SAFETY: as above, and the reference ends here.
        unsafe {
            KeWaitForSingleObject(self.0.as_ptr(), _KWAIT_REASON::Executive, KERNEL_MODE, FALSE, null_mut());
            ObfDereferenceObject(self.0.as_ptr());
        }
    }
}
