// SPDX-License-Identifier: MIT
//! Safe wrappers for the few kernel services the driver uses.
use crate::ddk::*;
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::ptr::{NonNull, null_mut};

/// Shows as "Sele" in pool dumps.
const POOL_TAG: u32 = u32::from_le_bytes(*b"Sele");

/// An owned value in non-paged pool. Running out of memory is an ordinary
/// error here, unlike in `alloc::boxed::Box`.
pub struct PoolBox<T>(NonNull<T>);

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
}

impl<T> Deref for PoolBox<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: we own the initialised allocation until drop.
        unsafe { self.0.as_ref() }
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

/// A one-shot timer that runs a DPC, which can also be queued directly.
#[derive(Default)]
pub struct DpcTimer {
    timer: UnsafeCell<KTIMER>,
    dpc: UnsafeCell<KDPC>,
}

impl DpcTimer {
    /// # Safety
    /// Call once, when `self` has reached its final address. `routine` must
    /// accept `context`, which must stay valid until `stop` has returned.
    pub unsafe fn init(&self, routine: PKDEFERRED_ROUTINE, context: PVOID) {
        // SAFETY: both objects are ours, not in use yet and in non-paged pool.
        unsafe {
            KeInitializeTimer(self.timer.get());
            KeInitializeDpc(self.dpc.get(), routine, context);
        }
    }

    pub fn start(&self, microseconds: u32) {
        // Negative means relative, in units of 100 ns.
        let due = LARGE_INTEGER { QuadPart: i64::from(microseconds).saturating_mul(-10) };
        // SAFETY: init ran before anyone could reach this object. The kernel
        // serialises timer calls, at IRQL <= DISPATCH_LEVEL.
        unsafe { KeSetTimer(self.timer.get(), due, self.dpc.get()) };
    }

    /// Run the DPC as soon as possible, without the timer.
    pub fn run_now(&self) {
        // SAFETY: as for start. A DPC that is already queued stays queued once.
        unsafe { KeInsertQueueDpc(self.dpc.get(), null_mut(), null_mut()) };
    }

    /// Cancel the timer and wait for a DPC that already fired. PASSIVE_LEVEL.
    pub fn stop(&self) {
        // SAFETY: init ran, and the only caller runs at PASSIVE_LEVEL.
        unsafe {
            KeCancelTimer(self.timer.get());
            KeFlushQueuedDpcs();
        }
    }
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
