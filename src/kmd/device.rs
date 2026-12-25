// SPDX-License-Identifier: MIT
//! What Windows creates on an adapter for a program: a process, its devices
//! and their contexts. Windows destroys children before their parent.
use crate::adapter::{AdapterRef, Kind};
use crate::ddk::*;
use crate::host::HostContext;
use crate::log::{Status, log};
use crate::os::{Mutex, PoolBox, Shared, poll};
use core::ops::Deref;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use selene_core::virtio_gpu::*;
use selene_core::wddm::limits;

/// How long to let the host finish a closed device's work, in milliseconds.
const DRAIN_TIMEOUT: u64 = 3000;

/// How much of something a process holds.
#[derive(Default)]
pub struct Quota(AtomicU64);

impl Quota {
    pub fn take(&self, amount: u64, limit: u64) -> bool {
        let new = |held: u64| held.checked_add(amount).filter(|total| *total <= limit);
        self.0.try_update(Relaxed, Relaxed, new).is_ok()
    }
    pub fn give_back(&self, amount: u64) {
        self.0.fetch_sub(amount, Relaxed);
    }
}

pub struct Process {
    adapter: AdapterRef,
    pub contexts: Quota,
    pub queues: Quota,
    pub blobs: Quota,
    pub blob_bytes: Quota,
    pub mapped_pages: Quota,
}

impl Process {
    pub fn create(adapter: AdapterRef) -> Option<HANDLE> {
        let process = PoolBox::new(Self {
            adapter,
            contexts: Quota::default(),
            queues: Quota::default(),
            blobs: Quota::default(),
            blob_bytes: Quota::default(),
            mapped_pages: Quota::default(),
        })?;
        adapter.created(Kind::Process);
        Some(process.into_handle())
    }
    pub fn destroy(process: PoolBox<Self>) {
        let adapter = process.adapter;
        drop(process);
        adapter.destroyed(Kind::Process);
    }
}

/// A pointer from a child object to its parent.
pub struct Parent<T>(NonNull<T>);

impl<T> Parent<T> {
    /// # Safety
    /// `handle` is null or one of our `T`, which outlives the child.
    pub unsafe fn from_handle(handle: HANDLE) -> Option<Self> {
        NonNull::new(handle.cast()).map(Self)
    }
}
impl<T> Clone for Parent<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Parent<T> {}
impl<T> Deref for Parent<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the parent outlives its children, see `from_handle`.
        unsafe { self.0.as_ref() }
    }
}

/// A D3DKMT device. It has at most one virtio-gpu context.
pub struct Device {
    pub adapter: AdapterRef,
    /// Windows' own devices have none.
    pub process: Option<Parent<Process>>,
    host: Mutex<Option<Shared<HostContext>>>,
}

impl Device {
    pub fn create(adapter: AdapterRef, process: Option<Parent<Process>>) -> Option<HANDLE> {
        let device = PoolBox::new(Self { adapter, process, host: Mutex::new(None) })?;
        adapter.created(Kind::Device);
        Some(device.into_handle())
    }

    pub fn host(&self) -> Option<Shared<HostContext>> {
        self.host.lock().clone()
    }

    pub fn create_host_context(&self, name: [u8; 64], name_len: u32) -> Result<(), NTSTATUS> {
        let process = self.process.ok_or(STATUS_NOT_SUPPORTED)?;
        let mut host = self.host.lock();
        if host.is_some() {
            return Err(STATUS_INVALID_DEVICE_STATE);
        }
        // A process that starts after the host stopped answering may find a
        // working device again.
        self.adapter.recover()?;
        if !process.contexts.take(1, limits::CONTEXTS) {
            return Err(STATUS_QUOTA_EXCEEDED);
        }
        let create = || {
            let context = HostContext {
                id: self.adapter.next_id(&self.adapter.last_context)?,
                epoch: self.adapter.epoch(),
                in_flight: AtomicU32::new(0),
            };
            let header = context.header(CMD_CTX_CREATE);
            let command = ContextCreate { header, name_len, context_init: CAPSET_VENUS, name };
            self.adapter.call::<_, Header>(&command, &[], RESP_OK_NODATA)?;
            let kept = Shared::new(context);
            if kept.is_none() {
                let _ =
                    self.adapter.call::<_, Header>(&Header { kind: CMD_CTX_DESTROY, ..header }, &[], RESP_OK_NODATA);
            }
            kept.ok_or(STATUS_INSUFFICIENT_RESOURCES)
        };
        match create() {
            Ok(context) => {
                self.adapter.created(Kind::HostContext);
                *host = Some(context);
                Ok(())
            }
            Err(status) => {
                process.contexts.give_back(1);
                Err(status)
            }
        }
    }

    pub fn destroy(device: PoolBox<Self>) {
        let adapter = device.adapter;
        let context = device.host.lock().take();
        if let Some(context) = context {
            // The host forgets a destroyed context's fences without answering
            // them, which would leave their requests in the ring for good. So
            // let its work finish first. A stuck one is cut off.
            poll(DRAIN_TIMEOUT, || context.is_idle() || context.epoch != adapter.epoch() || adapter.is_lost());
            let left = context.in_flight.load(Relaxed);
            if left > 0 {
                log!("destroying a context with {left} unanswered commands");
                adapter.strand_requests();
            }
            if context.epoch == adapter.epoch() {
                let status = adapter.call::<_, Header>(&context.header(CMD_CTX_DESTROY), &[], RESP_OK_NODATA);
                if let Err(status) = status {
                    log!("CTX_DESTROY {}", Status(status));
                }
            }
            if let Some(process) = device.process {
                process.contexts.give_back(1);
            }
            adapter.destroyed(Kind::HostContext);
        }
        drop(device);
        adapter.destroyed(Kind::Device);
    }
}

pub struct Context {
    pub adapter: AdapterRef,
    pub windows_handle: HANDLE,
    pub process: Option<Parent<Process>>,
    /// The device's context at the time. Mesa creates that one first.
    pub host: Option<Shared<HostContext>>,
}

impl Context {
    pub fn create(device: &Device, windows_handle: HANDLE) -> Option<HANDLE> {
        let (adapter, process) = (device.adapter, device.process);
        let context = PoolBox::new(Self { adapter, windows_handle, process, host: device.host() })?;
        adapter.created(Kind::Context);
        Some(context.into_handle())
    }
    pub fn destroy(context: PoolBox<Self>) {
        let adapter = context.adapter;
        drop(context);
        adapter.destroyed(Kind::Context);
    }
}
