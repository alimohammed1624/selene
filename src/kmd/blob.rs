// SPDX-License-Identifier: MIT
//! Allocations: host memory that a program can map. The contents live on the
//! host. A mapping goes through the device's host-visible memory, the aperture.
use crate::adapter::{Adapter, AdapterRef, Kind};
use crate::ddk::*;
use crate::device::{Device, Parent, Process};
use crate::log::{Status, log};
use crate::os::{Buffer, Mutex, PoolBox, PoolSlice};
use core::cell::UnsafeCell;
use core::ptr::{null, null_mut};
use selene_core::pages::{PAGE, Pages, Run, words};
use selene_core::virtio_gpu::*;
use selene_core::wddm::{Batch, BlobRequest, answer_allocation, limits};
use selene_core::wire::Wire;

/// The memory the host maps blobs into. A run of pages goes back only after
/// the host has confirmed that nothing is mapped there.
pub struct Aperture {
    start: u64,
    pub pages: Pages<PoolSlice<u64>>,
}

impl Aperture {
    pub fn new((start, length): (u64, u64)) -> Option<Self> {
        let total = length / PAGE;
        let storage = PoolSlice::new(usize::try_from(words(total)).ok()?, || 0)?;
        Some(Self { start, pages: Pages::new(storage, total)? })
    }
}

pub struct Blob {
    adapter: AdapterRef,
    request: BlobRequest,
    /// Commands to run before creating the blob, until it is created.
    commands: Mutex<Option<(u8, Buffer)>>,
    /// Held while the host creates, maps, unmaps or destroys the blob, which
    /// can take long. Taken before the `Blobs` lock.
    changing: Mutex<()>,
    /// Reach this only through `Blobs::state`.
    state: UnsafeCell<State>,
}

struct State {
    host: Option<HostBlob>,
    /// Where the host has mapped it.
    run: Option<Run>,
    /// Goes away before `run` does.
    user: Option<UserMapping>,
    previous: *const Blob,
    next: *const Blob,
}

/// The resource on the host.
#[derive(Clone, Copy)]
struct HostBlob {
    resource_id: u32,
    context_id: u32,
    epoch: u32,
    /// The device that created it, the only one that may map it.
    device: *const Device,
    process: Parent<Process>,
}

/// A mapping in a program's address space.
struct UserMapping {
    address: PVOID,
    mdl: PMDL,
    process: PEPROCESS,
}

/// Every blob. Each exiting process in Windows takes this lock, so never wait
/// for the host while holding it.
struct Blobs {
    first: *const Blob,
}
// SAFETY: the pointer is only followed with the lock held, and `Blob::destroy`
// unlinks a blob before freeing it.
unsafe impl Send for Blobs {}

static BLOBS: Mutex<Blobs> = Mutex::new(Blobs { first: null() });

impl Blobs {
    fn state<'a>(&'a mut self, blob: &'a Blob) -> &'a mut State {
        // SAFETY: there is one Blobs, reachable only with its lock held, and
        // blobs' states are reachable only through it. Borrowing it mutably
        // therefore makes this reference the only one.
        unsafe { &mut *blob.state.get() }
    }

    fn link(&mut self, blob: &Blob) {
        let first = self.first;
        self.state(blob).next = first;
        if let Some(first) = linked(first) {
            self.state(first).previous = blob;
        }
        self.first = blob;
    }

    fn unlink(&mut self, blob: &Blob) {
        let state = self.state(blob);
        let (previous, next) = (state.previous, state.next);
        (state.previous, state.next) = (null(), null());
        match linked(previous) {
            Some(previous) => self.state(previous).next = next,
            None => self.first = next,
        }
        if let Some(next) = linked(next) {
            self.state(next).previous = previous;
        }
    }

    /// Visit every blob.
    fn each(&mut self, mut visit: impl FnMut(&mut Self, &Blob)) {
        let mut at = self.first;
        while let Some(blob) = linked(at) {
            visit(self, blob);
            at = self.state(blob).next;
        }
    }
}

/// Follow one of the pointers in `Blobs`, with its lock held.
fn linked<'a>(blob: *const Blob) -> Option<&'a Blob> {
    // SAFETY: null or a live blob, see `Blobs`.
    unsafe { blob.as_ref() }
}

/// Whether this is one of the adapter's blobs. Does not follow the pointer: a
/// program can name another driver's allocation, whose data is not ours.
pub fn exists(adapter: &Adapter, pointer: *const Blob) -> bool {
    let mut found = false;
    BLOBS.lock().each(|_, blob| found |= core::ptr::eq(blob, pointer) && core::ptr::eq(&*blob.adapter, adapter));
    found
}

unsafe extern "C" {
    /// See map_user.c.
    fn selene_map_user(mdl: PMDL, cache: MEMORY_CACHING_TYPE) -> PVOID;
}

pub fn current_process() -> PEPROCESS {
    // SAFETY: only reads the current thread.
    unsafe { IoGetCurrentProcess() }
}

impl UserMapping {
    /// Map part of the aperture into the current process.
    fn new(address: u64, pages: u64, cache: MEMORY_CACHING_TYPE) -> Result<Self, NTSTATUS> {
        let mut range = _MM_PHYSICAL_ADDRESS_LIST {
            PhysicalAddress: LARGE_INTEGER { QuadPart: address.cast_signed() },
            NumberOfBytes: pages.saturating_mul(PAGE),
        };
        let mut mdl = null_mut();
        // SAFETY: the range is inside our own device's memory. The MDL is ours
        // from here on.
        let status = unsafe { MmAllocateMdlForIoSpace(&mut range, 1, &mut mdl) };
        if status < 0 {
            return Err(status);
        }
        // SAFETY: an MDL for device memory is locked by nature. This runs at
        // PASSIVE_LEVEL in the process that wants the mapping.
        let address = unsafe { selene_map_user(mdl, cache) };
        if address.is_null() {
            // SAFETY: not mapped, and not used again.
            unsafe { IoFreeMdl(mdl) };
            return Err(STATUS_INSUFFICIENT_RESOURCES);
        }
        Ok(Self { address, mdl, process: current_process() })
    }

    /// Remove it from the process. The caller holds the `Blobs` lock.
    fn remove(self) {
        let elsewhere = current_process() != self.process;
        let mut saved = KAPC_STATE::default();
        // SAFETY: `process_event` removes all of a process's mappings before
        // its address space goes away and needs the lock that we hold. So this
        // process and its address space still exist, and the mapping is there.
        unsafe {
            if elsewhere {
                KeStackAttachProcess(self.process.cast(), &mut saved);
            }
            MmUnmapLockedPages(self.address, self.mdl);
            if elsewhere {
                KeUnstackDetachProcess(&mut saved);
            }
            IoFreeMdl(self.mdl);
        }
    }
}

/// Windows calls this in the process itself, after its last thread and before
/// its address space goes away. The host's side of the mapping stays until
/// Windows closes the allocation.
unsafe extern "C" fn process_event(_parent: HANDLE, _process: HANDLE, created: BOOLEAN) {
    if created != FALSE {
        return;
    }
    let current = current_process();
    BLOBS.lock().each(|blobs, blob| {
        if let Some(user) = blobs.state(blob).user.take_if(|user| user.process == current) {
            user.remove();
        }
    });
}

/// Watch for exiting processes, or stop watching.
pub fn watch_processes(on: bool) -> NTSTATUS {
    // SAFETY: called from DriverEntry and Unload at PASSIVE_LEVEL. Removing
    // the callback waits for calls in progress.
    unsafe { PsSetCreateProcessNotifyRoutine(Some(process_event), if on { FALSE } else { TRUE }) }
}

impl Blob {
    /// The first half of an allocation, from CreateAllocation. Windows does
    /// not say for which device; `open` finds out.
    pub fn create(adapter: AdapterRef, request: BlobRequest, batch: Option<Batch>) -> Option<HANDLE> {
        let commands = match batch {
            Some(batch) => {
                let mut copy = Buffer::new(batch.commands.len())?;
                copy.bytes_mut().copy_from_slice(batch.commands);
                Some((batch.ring, copy))
            }
            None => None,
        };
        let state = State { host: None, run: None, user: None, previous: null(), next: null() };
        let (commands, changing, state) = (Mutex::new(commands), Mutex::new(()), UnsafeCell::new(state));
        let blob = PoolBox::new(Self { adapter, request, commands, changing, state })?;
        BLOBS.lock().link(&blob);
        Some(blob.into_handle())
    }

    /// The second half: create the blob on the host in the device's context
    /// and put the resource ID into the program's private data.
    pub fn open(&self, device: &Device, data: &mut [u8]) -> Result<(), NTSTATUS> {
        let process = device.process.ok_or(STATUS_NOT_SUPPORTED)?;
        let context = device.host().ok_or(STATUS_INVALID_DEVICE_STATE)?;
        let adapter = &*self.adapter;
        let size = self.request.size;
        let _changing = self.changing.lock();
        if BLOBS.lock().state(self).host.is_some() {
            return Err(STATUS_INVALID_DEVICE_STATE);
        }
        if context.epoch != adapter.epoch() {
            return Err(STATUS_DEVICE_REMOVED);
        }
        if !process.blobs.take(1, limits::BLOBS) {
            return Err(STATUS_QUOTA_EXCEEDED);
        }
        if !process.blob_bytes.take(size, limits::BLOB_BYTES) {
            process.blobs.give_back(1);
            return Err(STATUS_QUOTA_EXCEEDED);
        }
        let create = || {
            let resource_id = adapter.next_id(&adapter.last_resource)?;
            // The host handles these in order, so there is no need to wait in
            // between: first the commands that allocate the memory, then the
            // blob, then access to it.
            let commands = match &*self.commands.lock() {
                Some((ring, bytes)) => {
                    let batch = Batch { ring: *ring, commands: bytes.bytes() };
                    Some(adapter.begin(&context.submit(&batch), batch.commands)?)
                }
                None => None,
            };
            let blob = CreateBlob {
                resource_id,
                blob_mem: BLOB_MEM_HOST3D,
                blob_flags: self.request.flags,
                nr_entries: 0,
                blob_id: self.request.id,
                size,
                header: context.header(CMD_RESOURCE_CREATE_BLOB),
            };
            let created = adapter.begin(&blob, &[])?;
            let attach = ResourceCommand { header: context.header(CMD_CTX_ATTACH_RESOURCE), resource_id, padding: 0 };
            let attached = adapter.begin(&attach, &[]);
            let ran = commands.map_or(Ok(()), |commands| commands.finish::<Header>(RESP_OK_NODATA).map(drop));
            created.finish::<Header>(RESP_OK_NODATA)?;
            // It exists now, so failing means destroying it again.
            let attached = attached.and_then(|attached| attached.finish::<Header>(RESP_OK_NODATA));
            if let Err(status) = ran.and(attached.map(drop)) {
                self.destroy_host(resource_id, context.id, context.epoch);
                return Err(status);
            }
            Ok(resource_id)
        };
        let created = create().and_then(|resource_id| {
            if answer_allocation(data, resource_id, size).is_none() {
                self.destroy_host(resource_id, context.id, context.epoch);
                return Err(STATUS_INVALID_PARAMETER);
            }
            Ok(resource_id)
        });
        *self.commands.lock() = None;
        match created {
            Ok(resource_id) => {
                let (context_id, epoch) = (context.id, context.epoch);
                BLOBS.lock().state(self).host = Some(HostBlob { resource_id, context_id, epoch, device, process });
                adapter.created(Kind::Blob);
                Ok(())
            }
            Err(status) => {
                process.blobs.give_back(1);
                process.blob_bytes.give_back(size);
                log!("blob of {} KiB failed: {}", size / 1024, Status(status));
                Err(status)
            }
        }
    }

    /// Map the blob into the current process. Returns the address.
    pub fn map(&self, device: &Device) -> Result<u64, NTSTATUS> {
        let _changing = self.changing.lock();
        let (host, mapped) = {
            let mut blobs = BLOBS.lock();
            let state = blobs.state(self);
            (state.host, state.run.is_some())
        };
        let host = host.filter(|host| core::ptr::eq(host.device, device)).ok_or(STATUS_ACCESS_DENIED)?;
        if mapped || !self.request.is_mappable() {
            return Err(STATUS_INVALID_DEVICE_STATE);
        }
        if host.epoch != self.adapter.epoch() {
            return Err(STATUS_DEVICE_REMOVED);
        }
        let pages = self.request.size / PAGE;
        let (start, total, run) = {
            let mut aperture = self.adapter.aperture.lock();
            let aperture = aperture.as_mut().ok_or(STATUS_DEVICE_REMOVED)?;
            let run = aperture.pages.take(pages).ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
            (aperture.start, aperture.pages.total(), run)
        };
        // One process may not take all of it from the others.
        if !host.process.mapped_pages.take(pages, total.saturating_sub(total / 4)) {
            self.release(run);
            return Err(STATUS_QUOTA_EXCEEDED);
        }
        let failed = |status| {
            host.process.mapped_pages.give_back(pages);
            log!("mapping {pages} pages failed: {}", Status(status));
            Err(status)
        };
        let cache = match self.map_host(host.resource_id, &run) {
            Ok(cache) => cache,
            Err((status, unmapped)) => {
                if unmapped {
                    self.release(run);
                }
                return failed(status);
            }
        };
        match UserMapping::new(start.saturating_add(run.offset()), pages, cache) {
            Ok(user) => {
                let address = user.address.addr() as u64;
                // This process cannot exit before we return.
                let mut blobs = BLOBS.lock();
                let state = blobs.state(self);
                (state.run, state.user) = (Some(run), Some(user));
                self.adapter.created(Kind::Mapping);
                Ok(address)
            }
            Err(status) => {
                self.unmap_host(host.resource_id, host.epoch, run);
                failed(status)
            }
        }
    }

    /// Ask the host to map the blob at `run`. A failure also says whether it
    /// is certain that nothing is mapped there.
    fn map_host(&self, resource_id: u32, run: &Run) -> Result<MEMORY_CACHING_TYPE, (NTSTATUS, bool)> {
        let header = Header { kind: CMD_RESOURCE_MAP_BLOB, ..Header::ZERO };
        let command = MapBlob { header, resource_id, padding: 0, offset: run.offset() };
        let info = self.adapter.call::<_, MapInfo>(&command, &[], RESP_OK_MAP_INFO);
        let info = info.map_err(|status| (status, status == STATUS_DEVICE_PROTOCOL_ERROR))?;
        match info.map_info & MAP_CACHE_MASK {
            MAP_CACHED => Ok(MmCached),
            MAP_WRITE_COMBINED => Ok(MmWriteCombined),
            MAP_UNCACHED => Ok(MmNonCached),
            other => {
                log!("the host gave no cache type: {other}");
                let unmapped = self.ask_unmap(resource_id).is_ok();
                Err((STATUS_NOT_SUPPORTED, unmapped))
            }
        }
    }

    fn ask_unmap(&self, resource_id: u32) -> Result<Header, NTSTATUS> {
        let header = Header { kind: CMD_RESOURCE_UNMAP_BLOB, ..Header::ZERO };
        self.adapter.call(&ResourceCommand { header, resource_id, padding: 0 }, &[], RESP_OK_NODATA)
    }

    /// Unmap on the host, and reuse the pages only if it says that is done. A
    /// device reset since then has unmapped everything too.
    fn unmap_host(&self, resource_id: u32, epoch: u32, run: Run) {
        if epoch == self.adapter.epoch()
            && let Err(status) = self.ask_unmap(resource_id)
        {
            log!("{} pages of the aperture are lost: {}", run.pages(), Status(status));
            return;
        }
        self.release(run);
    }

    fn release(&self, run: Run) {
        if let Some(aperture) = self.adapter.aperture.lock().as_mut() {
            aperture.pages.give_back(run);
        }
    }

    pub fn unmap(&self, device: &Device, address: u64) -> Result<(), NTSTATUS> {
        let _changing = self.changing.lock();
        let ours = {
            let mut blobs = BLOBS.lock();
            let state = blobs.state(self);
            state.host.is_some_and(|host| core::ptr::eq(host.device, device))
                && state
                    .user
                    .as_ref()
                    .is_some_and(|user| user.address.addr() as u64 == address && user.process == current_process())
        };
        if !ours {
            return Err(STATUS_ACCESS_DENIED);
        }
        self.remove_mapping();
        Ok(())
    }

    /// Remove the mapping from the process, then from the host. The caller
    /// holds `changing`.
    fn remove_mapping(&self) {
        let (run, host) = {
            let mut blobs = BLOBS.lock();
            let state = blobs.state(self);
            if let Some(user) = state.user.take() {
                user.remove();
            }
            (state.run.take(), state.host)
        };
        if let (Some(run), Some(host)) = (run, host) {
            host.process.mapped_pages.give_back(run.pages());
            self.unmap_host(host.resource_id, host.epoch, run);
            self.adapter.destroyed(Kind::Mapping);
        }
    }

    fn destroy_host(&self, resource_id: u32, context_id: u32, epoch: u32) {
        if epoch != self.adapter.epoch() {
            return;
        }
        let header = |kind, context_id| Header { kind, context_id, ..Header::ZERO };
        let detach = ResourceCommand { header: header(CMD_CTX_DETACH_RESOURCE, context_id), resource_id, padding: 0 };
        let unref = ResourceCommand { header: header(CMD_RESOURCE_UNREF, 0), resource_id, padding: 0 };
        // Nobody needs to know when the first one is done, only that it is.
        let detached = self.adapter.begin(&detach, &[]);
        let gone = self.adapter.call::<_, Header>(&unref, &[], RESP_OK_NODATA);
        let detached = detached.and_then(|pending| pending.finish::<Header>(RESP_OK_NODATA));
        if let Err(status) = detached.and(gone) {
            log!("destroying resource {resource_id}: {}", Status(status));
        }
    }

    /// Remove the mapping and the resource. Does nothing the second time.
    pub fn close(&self) {
        let _changing = self.changing.lock();
        self.remove_mapping();
        let host = BLOBS.lock().state(self).host.take();
        if let Some(host) = host {
            self.destroy_host(host.resource_id, host.context_id, host.epoch);
            host.process.blobs.give_back(1);
            host.process.blob_bytes.give_back(self.request.size);
            self.adapter.destroyed(Kind::Blob);
        }
    }

    pub fn destroy(blob: PoolBox<Self>) {
        blob.close();
        BLOBS.lock().unlink(&blob);
    }
}
