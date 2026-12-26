// SPDX-License-Identifier: MIT
//! Safe wrappers for the few kernel services the driver uses.
use crate::ddk::*;
use core::cell::UnsafeCell;
use core::ops::Range;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU16, AtomicU32, Ordering::AcqRel, Ordering::Relaxed};
use selene_core::virtqueue::Segment;

/// Shows as "Sele" in pool dumps.
const POOL_TAG: u32 = u32::from_le_bytes(*b"Sele");

/// An owned value in non-paged pool. Running out of memory is an ordinary
/// error here, unlike in `alloc::boxed::Box`.
pub struct PoolBox<T>(NonNull<T>);

// SAFETY: it owns the value, like `Box`.
unsafe impl<T: Send> Send for PoolBox<T> {}

impl<T> PoolBox<T> {
    pub fn new(value: T) -> Option<Self> {
        const { assert!(align_of::<T>() <= 16) }; // all that ExAllocatePool2 promises
        // SAFETY: plain allocation, legal at IRQL <= DISPATCH_LEVEL. It zeroes.
        let memory = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED.into(), size_of::<T>() as SIZE_T, POOL_TAG) };
        let memory = NonNull::new(memory.cast::<T>())?;
        // SAFETY: the allocation is big enough, aligned and ours alone.
        unsafe { memory.write(value) };
        Some(Self(memory))
    }

    /// Give the value to Windows, to be taken back with `from_handle`.
    pub fn into_handle(self) -> HANDLE {
        let memory = self.0;
        core::mem::forget(self);
        memory.as_ptr().cast()
    }

    /// # Safety
    /// `handle` came from `into_handle` on the same type, is not used again,
    /// and nothing still borrows the value.
    pub unsafe fn from_handle(handle: HANDLE) -> Option<Self> {
        NonNull::new(handle.cast()).map(Self)
    }

    /// Where the value is, which does not change until it is dropped.
    pub fn as_ptr(&self) -> *mut T {
        self.0.as_ptr()
    }
}

impl<T> Deref for PoolBox<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: we own the initialised allocation until drop.
        unsafe { self.0.as_ref() }
    }
}

impl<T> DerefMut for PoolBox<T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above, and `self` is borrowed mutably.
        unsafe { self.0.as_mut() }
    }
}

impl<T> Drop for PoolBox<T> {
    fn drop(&mut self) {
        // SAFETY: we own the value and the allocation, and this ends both.
        unsafe {
            self.0.drop_in_place();
            ExFreePoolWithTag(self.0.as_ptr().cast(), POOL_TAG);
        }
    }
}

/// A kernel spin lock around the data it protects.
pub struct SpinLock<T> {
    lock: UnsafeCell<KSPIN_LOCK>,
    value: UnsafeCell<T>,
}

impl<T> SpinLock<T> {
    /// Zero is what KeInitializeSpinLock stores.
    pub const fn new(value: T) -> Self {
        Self { lock: UnsafeCell::new(0), value: UnsafeCell::new(value) }
    }

    /// Call at IRQL <= DISPATCH_LEVEL, never while already holding this lock.
    /// Runs at DISPATCH_LEVEL until the guard drops.
    pub fn lock(&self) -> SpinGuard<'_, T> {
        // SAFETY: the lock is initialised and lives as long as the guard.
        let irql = unsafe { KeAcquireSpinLockRaiseToDpc(self.lock.get()) };
        SpinGuard { lock: self, irql }
    }
}

pub struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
    irql: KIRQL,
}

impl<T> SpinGuard<'_, T> {
    /// The IRQL the caller was running at before it took the lock.
    pub fn previous_irql(&self) -> KIRQL {
        self.irql
    }
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard holds the lock, so nobody is changing the value.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard holds the lock, so nobody else can see the value.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: we hold the lock and `irql` is what acquiring it returned.
        unsafe { KeReleaseSpinLock(self.lock.lock.get(), self.irql) };
    }
}

/// A mutex that can be held while waiting for the host. Call at PASSIVE_LEVEL,
/// never while already holding it.
pub struct Mutex<T> {
    lock: UnsafeCell<ULONG_PTR>,
    value: UnsafeCell<T>,
}

// SAFETY: the lock hands the value to one thread at a time.
unsafe impl<T: Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    /// Zero is what ExInitializePushLock stores.
    pub const fn new(value: T) -> Self {
        Self { lock: UnsafeCell::new(0), value: UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        // SAFETY: the lock is initialised and outlives the guard. A push lock
        // needs normal kernel APCs off, or its holder could be suspended.
        unsafe {
            KeEnterCriticalRegion();
            ExAcquirePushLockExclusiveEx(self.lock.get(), 0);
        }
        MutexGuard { mutex: self }
    }
}

pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard holds the lock, so nobody is changing the value.
        unsafe { &*self.mutex.value.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard holds the lock, so nobody else can see the value.
        unsafe { &mut *self.mutex.value.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: undoes exactly what `lock` did, on the same thread.
        unsafe {
            ExReleasePushLockExclusiveEx(self.mutex.lock.get(), 0);
            KeLeaveCriticalRegion();
        }
    }
}

/// A value in non-paged pool with counted owners.
pub struct Shared<T>(NonNull<Counted<T>>);

/// `value` is first, so that a handle can be read as a `T`.
#[repr(C)]
struct Counted<T> {
    value: T,
    owners: AtomicU32,
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Option<Self> {
        let counted = PoolBox::new(Counted { value, owners: AtomicU32::new(1) })?;
        let memory = counted.0;
        core::mem::forget(counted);
        Some(Self(memory))
    }

    /// Give one ownership to Windows, to be taken back with `from_handle`.
    /// Until then the handle also points to a valid `T`.
    pub fn into_handle(self) -> HANDLE {
        let memory = self.0;
        core::mem::forget(self);
        memory.as_ptr().cast()
    }

    /// # Safety
    /// `handle` came from `into_handle` on the same type and is not used again.
    pub unsafe fn from_handle(handle: HANDLE) -> Option<Self> {
        NonNull::new(handle.cast()).map(Self)
    }

    /// Another ownership of the value behind a handle.
    ///
    /// # Safety
    /// `handle` came from `into_handle` on the same type and has not been
    /// taken back.
    pub unsafe fn from_borrowed_handle(handle: HANDLE) -> Option<Self> {
        // SAFETY: the handle's own ownership stays with the handle.
        let owned = core::mem::ManuallyDrop::new(unsafe { Self::from_handle(handle) }?);
        Some(Self::clone(&owned))
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        // SAFETY: we are an owner, so the value is alive.
        unsafe { self.0.as_ref() }.owners.fetch_add(1, Relaxed);
        Self(self.0)
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: we are an owner, so the value is alive.
        unsafe { &self.0.as_ref().value }
    }
}

impl<T> Drop for Shared<T> {
    fn drop(&mut self) {
        // SAFETY: we are an owner until this subtraction.
        if unsafe { self.0.as_ref() }.owners.fetch_sub(1, AcqRel) == 1 {
            drop(PoolBox(self.0)); // We were the last one.
        }
    }
}

/// A slice in non-paged pool.
pub struct PoolSlice<T> {
    start: NonNull<T>,
    len: usize,
}

impl<T> PoolSlice<T> {
    pub fn new(len: usize, mut value: impl FnMut() -> T) -> Option<Self> {
        const { assert!(align_of::<T>() <= 16) };
        let size = len.checked_mul(size_of::<T>())?;
        // SAFETY: plain allocation, legal at IRQL <= DISPATCH_LEVEL.
        let start = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED.into(), size as SIZE_T, POOL_TAG) };
        let start = NonNull::new(start.cast::<T>())?;
        for i in 0..len {
            // SAFETY: element `i` is inside the allocation, which is ours alone.
            unsafe { start.add(i).write(value()) };
        }
        Some(Self { start, len })
    }
}

impl<T> AsRef<[T]> for PoolSlice<T> {
    fn as_ref(&self) -> &[T] {
        // SAFETY: we own `len` initialised elements until drop.
        unsafe { core::slice::from_raw_parts(self.start.as_ptr(), self.len) }
    }
}

impl<T> AsMut<[T]> for PoolSlice<T> {
    fn as_mut(&mut self) -> &mut [T] {
        // SAFETY: as above, and `self` is borrowed mutably.
        unsafe { core::slice::from_raw_parts_mut(self.start.as_ptr(), self.len) }
    }
}

impl<T> Drop for PoolSlice<T> {
    fn drop(&mut self) {
        let all: *mut [T] = self.as_mut();
        // SAFETY: we own the elements and the allocation, and this ends both.
        unsafe {
            all.drop_in_place();
            ExFreePoolWithTag(self.start.as_ptr().cast(), POOL_TAG);
        }
    }
}

/// Zeroed bytes in non-paged pool that the device can be told to use.
pub struct Buffer(PoolSlice<u8>);

/// How many segments `Buffer::segments` can need for `MAX_PART` bytes.
pub const MAX_SEGMENTS: usize = 3;
pub const MAX_PART: usize = 2 * PAGE;
const PAGE: usize = PAGE_SIZE as usize;

impl Buffer {
    pub fn new(len: usize) -> Option<Self> {
        PoolSlice::new(len, || 0).map(Self)
    }
    pub fn len(&self) -> usize {
        self.0.len
    }
    pub fn bytes(&self) -> &[u8] {
        self.0.as_ref()
    }
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.0.as_mut()
    }

    /// The physical memory behind up to MAX_PART bytes, split where pages end.
    /// Returns the segments and how many there are, or `None` if out of range.
    pub fn segments(&self, range: Range<usize>) -> Option<([Segment; MAX_SEGMENTS], usize)> {
        let part = self.bytes().get(range).filter(|part| part.len() <= MAX_PART)?;
        let mut segments = [Segment { address: 0, length: 0 }; MAX_SEGMENTS];
        let (mut rest, mut count) = (part, 0usize);
        while let Some(first) = rest.first() {
            let start = &raw const *first;
            let in_page = PAGE.saturating_sub(start.addr() % PAGE);
            let length = in_page.min(rest.len());
            // SAFETY: the address is inside our own non-paged allocation.
            let address = unsafe { MmGetPhysicalAddress(start.cast_mut().cast()).QuadPart };
            *segments.get_mut(count)? = Segment { address: address.cast_unsigned(), length: length as u32 };
            count = count.saturating_add(1);
            rest = rest.get(length..)?;
        }
        Some((segments, count))
    }
}

/// Zeroed, page-aligned memory that is physically contiguous.
pub struct ContiguousMemory {
    start: NonNull<AtomicU16>,
    words: usize,
}

impl ContiguousMemory {
    /// `words` counts 16-bit units.
    pub fn new(words: usize) -> Option<Self> {
        let size = words.checked_mul(2)?;
        // SAFETY: called at PASSIVE_LEVEL; any physical address will do.
        let start = unsafe { MmAllocateContiguousMemory(size as SIZE_T, LARGE_INTEGER { QuadPart: i64::MAX }) };
        let start = NonNull::new(start.cast::<AtomicU16>())?;
        // SAFETY: the allocation has this many bytes and is ours alone.
        unsafe { start.write_bytes(0, words) };
        Some(Self { start, words })
    }
    pub fn words(&self) -> &[AtomicU16] {
        // SAFETY: initialised above and alive until drop. Atomics allow the
        // device to change them.
        unsafe { core::slice::from_raw_parts(self.start.as_ptr(), self.words) }
    }
    pub fn address(&self) -> u64 {
        // SAFETY: a mapped address.
        unsafe { MmGetPhysicalAddress(self.start.as_ptr().cast()).QuadPart }.cast_unsigned()
    }
}

impl Drop for ContiguousMemory {
    fn drop(&mut self) {
        // SAFETY: allocated by MmAllocateContiguousMemory, and not used again.
        unsafe { MmFreeContiguousMemory(self.start.as_ptr().cast()) };
    }
}

/// Device registers. Access outside them does nothing and reads as all ones,
/// which is also what a missing device answers.
pub struct Registers {
    start: NonNull<u8>,
    length: usize,
}

impl Registers {
    /// # Safety
    /// `length` bytes at `address` are device registers that belong to us.
    pub unsafe fn map(address: u64, length: usize) -> Option<Self> {
        let address = LARGE_INTEGER { QuadPart: address.cast_signed() };
        // SAFETY: the caller's promise; at PASSIVE_LEVEL.
        let start = unsafe { MmMapIoSpaceEx(address, length as SIZE_T, PAGE_READWRITE | PAGE_NOCACHE) };
        Some(Self { start: NonNull::new(start.cast())?, length })
    }

    /// The register at `offset`, if it is inside the mapping and aligned.
    pub fn at<T: Register>(&self, offset: usize) -> Option<NonNull<T>> {
        let end = offset.checked_add(size_of::<T>())?;
        // SAFETY: inside the mapping, as just checked.
        let register = (end <= self.length).then(|| unsafe { self.start.add(offset) })?.cast::<T>();
        register.is_aligned().then_some(register)
    }
    pub fn read<T: Register>(&self, offset: usize) -> T {
        // SAFETY: `at` returned a mapped, aligned register.
        self.at(offset).map_or(T::MISSING, |register| unsafe { register.read_volatile() })
    }
    pub fn write<T: Register>(&self, offset: usize, value: T) {
        if let Some(register) = self.at(offset) {
            // SAFETY: as for read.
            unsafe { register.write_volatile(value) };
        }
    }
}

impl Drop for Registers {
    fn drop(&mut self) {
        // SAFETY: mapped by MmMapIoSpaceEx with this length, and not used again.
        unsafe { MmUnmapIoSpace(self.start.as_ptr().cast(), self.length as SIZE_T) };
    }
}

/// Integers a device register can hold.
pub trait Register: Copy {
    const MISSING: Self;
}
impl Register for u8 {
    const MISSING: Self = Self::MAX;
}
impl Register for u16 {
    const MISSING: Self = Self::MAX;
}
impl Register for u32 {
    const MISSING: Self = Self::MAX;
}

/// Something to wait for, once.
pub struct Event(UnsafeCell<KEVENT>);

impl Event {
    /// Not usable before `init`.
    pub fn new() -> Self {
        Self(UnsafeCell::default())
    }
    /// # Safety
    /// Call once, when `self` has reached its final address in non-paged
    /// memory and before anyone else can reach it.
    pub unsafe fn init(&self) {
        // SAFETY: the caller's promise.
        unsafe { KeInitializeEvent(self.0.get(), NotificationEvent, FALSE) };
    }
    /// At IRQL <= DISPATCH_LEVEL.
    pub fn set(&self) {
        // SAFETY: init ran; the kernel serialises access.
        unsafe { KeSetEvent(self.as_ptr(), 0, FALSE) };
    }
    /// For calling Windows directly.
    pub fn as_ptr(&self) -> *mut KEVENT {
        self.0.get()
    }
    /// Whether it was set in time. Call below DISPATCH_LEVEL.
    pub fn wait(&self, milliseconds: u32) -> bool {
        let mut timeout = relative_time(milliseconds);
        // SAFETY: init ran, and the timeout outlives the call.
        let status = unsafe {
            KeWaitForSingleObject(self.0.get().cast(), _KWAIT_REASON::Executive, KERNEL_MODE, FALSE, &mut timeout)
        };
        status == STATUS_SUCCESS
    }
}

pub const KERNEL_MODE: KPROCESSOR_MODE = 0;

/// Negative means from now, in units of 100 ns.
pub fn relative_time(milliseconds: u32) -> LARGE_INTEGER {
    LARGE_INTEGER { QuadPart: i64::from(milliseconds).saturating_mul(-10_000) }
}

/// Check `done` until it is true, for this many milliseconds. PASSIVE_LEVEL.
/// A sleep can last a whole clock tick, 15.6 ms, so this counts real time.
pub fn poll(timeout: u64, mut done: impl FnMut() -> bool) -> bool {
    let start = milliseconds();
    loop {
        if done() {
            return true;
        }
        if milliseconds().saturating_sub(start) >= timeout {
            return false;
        }
        sleep(1);
    }
}

/// Call at PASSIVE_LEVEL.
fn sleep(milliseconds: u32) {
    // SAFETY: the interval outlives the call.
    unsafe { KeDelayExecutionThread(KERNEL_MODE, FALSE, &mut relative_time(milliseconds)) };
}

pub fn current_irql() -> KIRQL {
    // SAFETY: only reads a register.
    unsafe { KeGetCurrentIrql() }
}

/// The performance counter and its frequency.
pub fn performance_counter() -> (u64, u64) {
    let mut frequency = LARGE_INTEGER::default();
    // SAFETY: writes the frequency to our local. Both unions hold plain integers.
    let (now, frequency) = unsafe { (KeQueryPerformanceCounter(&mut frequency).QuadPart, frequency.QuadPart) };
    (now.cast_unsigned(), frequency.cast_unsigned())
}

/// Milliseconds since an arbitrary start.
pub fn milliseconds() -> u64 {
    let (now, frequency) = performance_counter();
    let per_millisecond = frequency.checked_div(1000).unwrap_or(1).max(1);
    now.checked_div(per_millisecond).unwrap_or(0)
}
