// SPDX-License-Identifier: MIT
//! One adapter, from AddDevice to RemoveDevice: starting and stopping the
//! device, calls to the host, and counts of what exists.
use crate::blob::Aperture;
use crate::ddk::*;
use crate::engine::{self, Engine};
use crate::host::{MAX_CAPSET, Owner, Request, Waiter};
use crate::log::{Hex, Status, log};
use crate::os::{Mutex, PoolBox, Shared, SpinLock, current_irql, poll};
use crate::virtio::Hardware;
use core::cell::UnsafeCell;
use core::ops::Deref;
use core::ptr::{NonNull, null_mut};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU8, AtomicU32, Ordering::Relaxed, Ordering::SeqCst};
use selene_core::virtio_gpu::*;
use selene_core::wire::Wire;

/// How long the host may take to answer a call, in milliseconds. Creating a
/// blob waits for the host to catch up with the program's earlier commands,
/// which can include compiling shaders, so this is generous.
const HOST_TIMEOUT: u32 = 15_000;

pub struct Adapter {
    windows: UnsafeCell<DXGKRNL_INTERFACE>,
    live: [AtomicI32; Kind::COUNT],
    pub engine: SpinLock<Engine>,
    hardware: Mutex<Option<Hardware>>,
    pub capset: Mutex<[u8; MAX_CAPSET]>,
    pub aperture: Mutex<Option<Aperture>>,
    /// Counts device starts. What was created in an earlier one is gone.
    epoch: AtomicU32,
    /// The last IDs given out. Never reused, so that a late command cannot
    /// name something newer.
    pub last_context: AtomicU32,
    pub last_resource: AtomicU32,
    /// Requests of destroyed contexts take up room in the ring. Only a reset
    /// brings them back.
    stranded: AtomicBool,
    /// While starting, calls poll: Windows may not deliver interrupts yet.
    starting: AtomicBool,
    interrupts: AtomicBool,
    /// The register to check for a shared interrupt, or null.
    interrupt_status: AtomicPtr<u8>,
    pub complete_irql: AtomicU8,
    pub interrupt_irql: AtomicU8,
    dpc_logged: AtomicBool,
}

/// What the adapter counts, including the scheduler's startup objects.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Process,
    Device,
    Context,
    Queue,
    HostContext,
    Blob,
    Mapping,
}
impl Kind {
    const COUNT: usize = 7;
}

/// A call the host has yet to answer.
pub struct Pending<'a> {
    adapter: &'a Adapter,
    waiter: Shared<Waiter>,
}

impl Adapter {
    pub fn new() -> Option<PoolBox<Self>> {
        PoolBox::new(Self {
            windows: UnsafeCell::default(),
            live: [const { AtomicI32::new(0) }; Kind::COUNT],
            engine: SpinLock::new(Engine::new()),
            hardware: Mutex::new(None),
            capset: Mutex::new([0; MAX_CAPSET]),
            aperture: Mutex::new(None),
            epoch: AtomicU32::new(0),
            last_context: AtomicU32::new(0),
            last_resource: AtomicU32::new(0),
            stranded: AtomicBool::new(false),
            starting: AtomicBool::new(false),
            interrupts: AtomicBool::new(false),
            interrupt_status: AtomicPtr::new(null_mut()),
            complete_irql: AtomicU8::new(0),
            interrupt_irql: AtomicU8::new(0),
            dpc_logged: AtomicBool::new(false),
        })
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
        if status != STATUS_SUCCESS {
            return status;
        }
        if let Err(status) = self.start_hardware() {
            log!("StartDevice failed: {}", Status(status));
            self.stop();
            return status;
        }
        log!("StartDevice: Windows interface version {}, size {}", Hex(ours.Version), ours.Size);
        STATUS_SUCCESS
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

    fn start_hardware(&self) -> Result<(), NTSTATUS> {
        let found = Hardware::find(self.windows())?;
        *self.aperture.lock() = Some(Aperture::new(found.aperture).ok_or(STATUS_INSUFFICIENT_RESOURCES)?);
        let mut hardware = self.hardware.lock();
        self.bring_up(hardware.insert(found))
    }

    /// Start the device and read its Venus capset.
    fn bring_up(&self, hardware: &Hardware) -> Result<(), NTSTATUS> {
        let ring = hardware.start()?;
        let status = hardware.interrupt_status().map_or(null_mut(), NonNull::as_ptr);
        self.interrupt_status.store(status, SeqCst);
        self.epoch.fetch_add(1, SeqCst);
        self.stranded.store(false, SeqCst);
        self.engine.lock().attach(ring);
        self.starting.store(true, SeqCst);
        self.interrupts.store(true, SeqCst);
        let result = self.read_capset(hardware.num_capsets());
        self.starting.store(false, SeqCst);
        result
    }

    fn read_capset(&self, count: u32) -> Result<(), NTSTATUS> {
        for capset_index in 0..count.min(32) {
            let header = Header { kind: CMD_GET_CAPSET_INFO, ..Header::ZERO };
            let command = GetCapsetInfo { header, capset_index, padding: 0 };
            let info: CapsetInfo = self.call(&command, &[], RESP_OK_CAPSET_INFO)?;
            if info.capset_id != CAPSET_VENUS {
                continue;
            }
            let header = Header { kind: CMD_GET_CAPSET, ..Header::ZERO };
            let command = GetCapset { header, capset_id: CAPSET_VENUS, version: info.max_version };
            // A shorter capset leaves the rest of the answer zeroed.
            let answer: CapsetAnswer = self.call(&command, &[], RESP_OK_CAPSET)?;
            *self.capset.lock() = answer.data;
            log!("Venus capset version {}, {} bytes", info.max_version, info.max_size);
            return Ok(());
        }
        log!("the host offers no Venus");
        Err(STATUS_NOT_SUPPORTED)
    }

    /// Reset the device. Afterwards nothing in the guest is shared with it and
    /// everyone who waited for an answer has been told there is none.
    fn shut_down(&self, hardware: &Hardware) {
        let ring = self.engine.lock().detach();
        self.interrupts.store(false, SeqCst);
        if let Some(mut ring) = ring {
            if hardware.reset() {
                while let Some(request) = ring.queue.abandon() {
                    self.engine.lock().refuse(request);
                }
                drop(ring);
            } else {
                core::mem::forget(ring); // The device may still write to it.
            }
        }
        self.engine.lock().refuse_waiting();
        engine::settle_interrupts(self);
    }

    pub fn is_lost(&self) -> bool {
        self.engine.lock().is_lost()
    }

    /// A context is going away with requests that the host will not answer.
    pub fn strand_requests(&self) {
        self.stranded.store(true, SeqCst);
    }

    /// If the host had stopped answering, reset the device and try again. Also
    /// do so to free a ring with stranded requests, once no context is left
    /// that would suffer.
    pub fn recover(&self) -> Result<(), NTSTATUS> {
        let hardware = self.hardware.lock();
        let stranded = self.stranded.load(SeqCst) && self.count(Kind::HostContext) == 0;
        if !self.is_lost() && !stranded {
            return Ok(());
        }
        let hardware = hardware.as_ref().ok_or(STATUS_DEVICE_REMOVED)?;
        log!("restarting the device");
        self.shut_down(hardware);
        self.bring_up(hardware)
    }

    pub fn stop(&self) {
        // Blobs unmapped by now would have given their pages back.
        let mut hardware = self.hardware.lock();
        if let Some(hardware) = hardware.take() {
            self.shut_down(&hardware);
        }
        if let Some(aperture) = self.aperture.lock().take()
            && aperture.pages.in_use() > 0
        {
            log!("{} pages were still mapped", aperture.pages.in_use());
        }
        log!("StopDevice");
    }

    /// The device loses its state without power.
    pub fn set_power(&self, on: bool) {
        let hardware = self.hardware.lock();
        let Some(hardware) = hardware.as_ref() else { return };
        if on == self.engine.lock().is_attached() {
            return;
        }
        self.shut_down(hardware);
        if on && let Err(status) = self.bring_up(hardware) {
            log!("the device did not start again: {}", Status(status));
        }
    }

    pub fn epoch(&self) -> u32 {
        self.epoch.load(SeqCst)
    }

    /// An ID that `last` has not given out before.
    pub fn next_id(&self, last: &AtomicU32) -> Result<u32, NTSTATUS> {
        let next = last.try_update(Relaxed, Relaxed, |last| last.checked_add(1));
        next.map(|last| last.saturating_add(1)).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)
    }

    /// Send a command. Commands reach the host in the order they are sent.
    pub fn begin<T: Wire>(&self, command: &T, payload: &[u8]) -> Result<Pending<'_>, NTSTATUS> {
        let waiter = Waiter::new().ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        let request = Request::new(command, payload, Owner::Call(waiter.clone()));
        self.engine.lock().send(request.ok_or(STATUS_INSUFFICIENT_RESOURCES)?);
        Ok(Pending { adapter: self, waiter })
    }

    /// Send a command and wait for an answer of this kind. PASSIVE_LEVEL.
    pub fn call<T: Wire, A: Wire>(&self, command: &T, payload: &[u8], kind: u32) -> Result<A, NTSTATUS> {
        self.begin(command, payload)?.finish(kind)
    }

    /// Process what the host has answered.
    pub fn collect(&self) {
        // The guard is gone before notify runs.
        let changed = self.engine.lock().collect();
        if changed {
            engine::notify(self);
        }
    }

    /// The interrupt routine, at DIRQL. Returns whether it was ours.
    pub fn interrupt(&self) -> bool {
        if !self.interrupts.load(SeqCst) {
            return false;
        }
        if let Some(status) = NonNull::new(self.interrupt_status.load(SeqCst)) {
            // SAFETY: a register that stays mapped until `settle_interrupts`
            // has made sure that this routine is not running.
            if unsafe { status.read_volatile() } == 0 {
                return false;
            }
        }
        let windows = self.windows();
        if let Some(queue_dpc) = windows.DxgkCbQueueDpc {
            // SAFETY: called at DIRQL from the interrupt routine.
            unsafe { queue_dpc(windows.DeviceHandle) };
        }
        true
    }

    /// The miniport half of an interrupt, at DISPATCH_LEVEL.
    pub fn dpc(&self) {
        self.collect();
        let windows = self.windows();
        if let Some(notify) = windows.DxgkCbNotifyDpc {
            // SAFETY: this is the DPC routine, the one place to call it from.
            unsafe { notify(windows.DeviceHandle) };
        }
        let interrupt = self.interrupt_irql.load(Relaxed);
        if interrupt != 0 && !self.dpc_logged.swap(true, Relaxed) {
            let complete = self.complete_irql.load(Relaxed);
            log!("IRQL completion {complete} interrupt {interrupt} NotifyDpc {}", current_irql());
        }
    }

    fn count(&self, kind: Kind) -> i32 {
        self.live.get(kind as usize).map_or(0, |count| count.load(Relaxed))
    }
    fn add(&self, kind: Kind, amount: i32) {
        if let Some(count) = self.live.get(kind as usize) {
            count.fetch_add(amount, Relaxed);
        }
    }
    pub fn created(&self, kind: Kind) {
        self.add(kind, 1);
    }
    pub fn destroyed(&self, kind: Kind) {
        self.add(kind, -1);
        if kind == Kind::Process {
            let [process, device, context, queue] =
                [Kind::Process, Kind::Device, Kind::Context, Kind::Queue].map(|kind| self.count(kind));
            log!("live process/device/context/queue {process}/{device}/{context}/{queue}");
            let [context, blob, mapping] = [Kind::HostContext, Kind::Blob, Kind::Mapping].map(|kind| self.count(kind));
            let pages = self.aperture.lock().as_ref().map_or(0, |aperture| aperture.pages.in_use());
            log!("live host context/blob/mapping/aperture page {context}/{blob}/{mapping}/{pages}");
        }
    }
}

impl Pending<'_> {
    pub fn finish<A: Wire>(self, kind: u32) -> Result<A, NTSTATUS> {
        let answered = if self.adapter.starting.load(SeqCst) {
            poll(HOST_TIMEOUT.into(), || {
                self.adapter.collect();
                self.waiter.wait(0)
            })
        } else {
            self.waiter.wait(HOST_TIMEOUT)
        };
        if answered {
            return self.waiter.read(kind);
        }
        // The host may still act on the command later, so its effects are
        // unknown. Only a reset can clear that up.
        log!("the host stopped answering");
        self.adapter.engine.lock().set_lost();
        Err(STATUS_IO_TIMEOUT)
    }
}

/// A pointer from a child object to its adapter.
#[derive(Clone, Copy)]
pub struct AdapterRef(NonNull<Adapter>);

impl AdapterRef {
    /// For children only: Windows destroys everything it created on an adapter
    /// before it removes the adapter.
    pub fn new(adapter: &Adapter) -> Self {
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
