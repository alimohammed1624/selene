// SPDX-License-Identifier: MIT
//! One adapter, from AddDevice to RemoveDevice, and the objects Windows
//! creates on it.
use crate::ddk::*;
use crate::engine::Engine;
use crate::log::{Hex, Status, log};
use crate::os::{DpcTimer, PoolBox, SpinLock, current_irql};
use core::cell::UnsafeCell;
use core::ops::Deref;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering::Relaxed};

pub struct Adapter {
    windows: UnsafeCell<DXGKRNL_INTERFACE>,
    live: Live,
    pub engine: SpinLock<Engine>,
    /// Completes the pending commands.
    pub timer: DpcTimer,
    pub complete_irql: AtomicU8,
    pub interrupt_irql: AtomicU8,
    dpc_logged: AtomicBool,
}

/// Counts live objects, including the scheduler's startup objects.
#[derive(Default)]
struct Live {
    process: AtomicI32,
    device: AtomicI32,
    context: AtomicI32,
    queue: AtomicI32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Process,
    Device,
    Context,
    Queue,
}

impl Adapter {
    pub fn new() -> Option<PoolBox<Self>> {
        let adapter = PoolBox::new(Self {
            windows: UnsafeCell::default(),
            live: Live::default(),
            engine: SpinLock::new(Engine::new()),
            timer: DpcTimer::default(),
            complete_irql: AtomicU8::new(0),
            interrupt_irql: AtomicU8::new(0),
            dpc_logged: AtomicBool::new(false),
        })?;
        let context: *const Self = &*adapter;
        // SAFETY: the adapter is at its final address. RemoveDevice frees it,
        // and Windows calls StopDevice, which stops the timer, before that.
        unsafe { adapter.timer.init(Some(crate::engine::complete), context.cast_mut().cast()) };
        Some(adapter)
    }

    /// Windows' callbacks. All of them are absent before StartDevice.
    pub fn windows(&self) -> &DXGKRNL_INTERFACE {
        // SAFETY: only `start` writes this, when nothing else can be reading.
        unsafe { &*self.windows.get() }
    }

    /// # Safety
    /// Only for StartDevice: Windows makes no other call on this adapter until
    /// it returns, and `interface` is the one it passed.
    pub unsafe fn start(&self, interface: *const DXGKRNL_INTERFACE) -> NTSTATUS {
        let mut ours = DXGKRNL_INTERFACE::default();
        // SAFETY: Size is the first field, and Windows filled in that many
        // bytes. A callback this Windows lacks stays None.
        unsafe {
            let size = size_of_val(&ours).min((*interface).Size as usize);
            (&raw mut ours).cast::<u8>().copy_from_nonoverlapping(interface.cast(), size);
            *self.windows.get() = ours;
        }
        let status = self.enable_hardware_queues();
        if status == STATUS_SUCCESS {
            log!("StartDevice: Windows interface version {}, size {}", Hex(ours.Version), ours.Size);
        }
        status
    }

    /// This adapter has no software submission path. Let Dxgkrnl decide
    /// whether it can enable context scheduling before advertising it.
    fn enable_hardware_queues(&self) -> NTSTATUS {
        let windows = self.windows();
        let Some(query) = windows.DxgkCbQueryFeatureSupport else { return STATUS_NOT_SUPPORTED };
        let mut feature = DXGKARGCB_QUERYFEATURESUPPORT {
            DeviceHandle: windows.DeviceHandle,
            FeatureId: DXGK_FEATURE_HWSCH,
            DriverSupportState: DXGK_FEATURE_SUPPORT_ALWAYS_ON,
            ..Default::default()
        };
        // SAFETY: called at PASSIVE_LEVEL from StartDevice, with a local that
        // outlives the call.
        let status = unsafe { query(&mut feature) };
        log!("HWSCH state {} status {} enabled {}", feature.DriverSupportState, Status(status), feature.Enabled);
        if status < 0 {
            status
        } else if feature.Enabled == 0 {
            STATUS_NOT_SUPPORTED
        } else {
            STATUS_SUCCESS
        }
    }

    pub fn stop(&self) {
        self.timer.stop();
        self.engine.lock().timer_stopped();
        log!("StopDevice");
    }

    /// The miniport half of an interrupt, at DISPATCH_LEVEL.
    pub fn dpc(&self) {
        let windows = self.windows();
        if let Some(notify) = windows.DxgkCbNotifyDpc {
            // SAFETY: this is the DPC routine, the one place to call it from.
            unsafe { notify(windows.DeviceHandle) };
        }
        if !self.dpc_logged.swap(true, Relaxed) {
            let (complete, interrupt) = (self.complete_irql.load(Relaxed), self.interrupt_irql.load(Relaxed));
            log!("IRQL completion {complete} interrupt {interrupt} NotifyDpc {}", current_irql());
        }
    }

    fn live(&self, kind: Kind) -> &AtomicI32 {
        match kind {
            Kind::Process => &self.live.process,
            Kind::Device => &self.live.device,
            Kind::Context => &self.live.context,
            Kind::Queue => &self.live.queue,
        }
    }
    pub fn created(&self, kind: Kind) {
        self.live(kind).fetch_add(1, Relaxed);
    }
    pub fn destroyed(&self, kind: Kind) {
        self.live(kind).fetch_sub(1, Relaxed);
        if kind == Kind::Process {
            let [process, device, context, queue] =
                [Kind::Process, Kind::Device, Kind::Context, Kind::Queue].map(|k| self.live(k).load(Relaxed));
            log!("live process/device/context/queue {process}/{device}/{context}/{queue}");
        }
    }
}

/// A pointer from a child object to its adapter.
#[derive(Clone, Copy)]
pub struct AdapterRef(NonNull<Adapter>);

impl AdapterRef {
    /// For children only: Windows destroys every process, device, context and
    /// queue before it removes the adapter they belong to.
    fn new(adapter: &Adapter) -> Self {
        Self(NonNull::from(adapter))
    }
}

impl Deref for AdapterRef {
    type Target = Adapter;
    fn deref(&self) -> &Adapter {
        // SAFETY: the adapter outlives its children, see `new`.
        unsafe { self.0.as_ref() }
    }
}

/// A process, device or context. They hold no state of their own yet.
pub struct Object {
    pub adapter: AdapterRef,
    pub windows_handle: HANDLE,
    kind: Kind,
}

impl Object {
    /// Returns the handle to give Windows, or `None` if out of memory.
    pub fn create(adapter: &Adapter, windows_handle: HANDLE, kind: Kind) -> Option<HANDLE> {
        let object = PoolBox::new(Self { adapter: AdapterRef::new(adapter), windows_handle, kind })?;
        adapter.created(kind);
        Some(object.into_handle())
    }

    pub fn destroy(object: PoolBox<Self>) {
        let (adapter, kind) = (object.adapter, object.kind);
        drop(object);
        adapter.destroyed(kind);
    }
}
