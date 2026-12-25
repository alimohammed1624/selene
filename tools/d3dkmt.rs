// SPDX-License-Identifier: MIT
//! Windows' user-mode graphics kernel interface. The structures are generated
//! by `scripts/bindings.sh`; every function returns an NTSTATUS.
#![allow(dead_code, unused_imports, non_camel_case_types, non_snake_case, non_upper_case_globals)]
#![allow(unsafe_op_in_unsafe_fn, clippy::all, clippy::restriction)]
use std::ffi::{c_char, c_void};

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../build/bindings/d3dkmt.rs"));

pub type NTSTATUS = i32;

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "C" {
    pub fn D3DKMTQueryAdapterInfo(args: *const D3DKMT_QUERYADAPTERINFO) -> NTSTATUS;
    pub fn D3DKMTCloseAdapter(args: *const D3DKMT_CLOSEADAPTER) -> NTSTATUS;
    pub fn D3DKMTCreateDevice(args: *mut D3DKMT_CREATEDEVICE) -> NTSTATUS;
    pub fn D3DKMTDestroyDevice(args: *const D3DKMT_DESTROYDEVICE) -> NTSTATUS;
    pub fn D3DKMTCreateContextVirtual(args: *mut D3DKMT_CREATECONTEXTVIRTUAL) -> NTSTATUS;
    pub fn D3DKMTDestroyContext(args: *const D3DKMT_DESTROYCONTEXT) -> NTSTATUS;
    pub fn D3DKMTCreateHwQueue(args: *mut D3DKMT_CREATEHWQUEUE) -> NTSTATUS;
    pub fn D3DKMTDestroyHwQueue(args: *const D3DKMT_DESTROYHWQUEUE) -> NTSTATUS;
    pub fn D3DKMTCreatePagingQueue(args: *mut D3DKMT_CREATEPAGINGQUEUE) -> NTSTATUS;
    pub fn D3DKMTDestroyPagingQueue(args: *mut D3DDDI_DESTROYPAGINGQUEUE) -> NTSTATUS;
    pub fn D3DKMTSubmitCommandToHwQueue(args: *const D3DKMT_SUBMITCOMMANDTOHWQUEUE) -> NTSTATUS;
    pub fn D3DKMTSubmitSignalSyncObjectsToHwQueue(args: *const D3DKMT_SUBMITSIGNALSYNCOBJECTSTOHWQUEUE) -> NTSTATUS;
    pub fn D3DKMTCreateSynchronizationObject2(args: *mut D3DKMT_CREATESYNCHRONIZATIONOBJECT2) -> NTSTATUS;
    pub fn D3DKMTDestroySynchronizationObject(args: *const D3DKMT_DESTROYSYNCHRONIZATIONOBJECT) -> NTSTATUS;
    pub fn D3DKMTEscape(args: *const D3DKMT_ESCAPE) -> NTSTATUS;
    pub fn D3DKMTCreateAllocation(args: *mut D3DKMT_CREATEALLOCATION) -> NTSTATUS;
    pub fn D3DKMTDestroyAllocation2(args: *const D3DKMT_DESTROYALLOCATION2) -> NTSTATUS;
    pub fn D3DKMTWaitForSynchronizationObjectFromCpu(
        args: *const D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU,
    ) -> NTSTATUS;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "C" {
    fn LoadLibraryA(name: *const c_char) -> HANDLE;
    fn GetProcAddress(module: HANDLE, name: *const c_char) -> *mut c_void;
    pub fn CreateEventW(security: *mut c_void, manual_reset: i32, initial_state: i32, name: *const u16) -> HANDLE;
    pub fn WaitForSingleObject(handle: HANDLE, milliseconds: u32) -> u32;
    pub fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protection: u32) -> *mut c_void;
    pub fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
    pub fn VirtualProtect(address: *mut c_void, size: usize, protection: u32, old: *mut u32) -> i32;
    pub fn UnmapViewOfFile(address: *const c_void) -> i32;
}

/// Adapters found by the unfiltered D3DKMTEnumAdapters3 that Mesa's Windows
/// Venus backend uses. `None` if this Windows does not have it.
pub fn enumerate() -> Option<Result<Vec<D3DKMT_ADAPTERINFO>, NTSTATUS>> {
    type Enumerate = unsafe extern "C" fn(*mut D3DKMT_ENUMADAPTERS3) -> NTSTATUS;
    // SAFETY: both names are NUL-terminated, and GetProcAddress accepts null.
    let function = unsafe { GetProcAddress(LoadLibraryA(c"gdi32.dll".as_ptr()), c"D3DKMTEnumAdapters3".as_ptr()) };
    if function.is_null() {
        return None;
    }
    // SAFETY: this is the signature d3dkmthk.h gives for that name.
    let function = unsafe { std::mem::transmute::<*mut c_void, Enumerate>(function) };
    let mut args = D3DKMT_ENUMADAPTERS3::default();
    // SAFETY: without an array, the call only fills in the count.
    let status = unsafe { function(&mut args) };
    if status != 0 {
        return Some(Err(status));
    }
    let mut adapters = vec![D3DKMT_ADAPTERINFO::default(); args.NumAdapters as usize];
    args.pAdapters = adapters.as_mut_ptr();
    // SAFETY: the array has NumAdapters entries.
    let status = unsafe { function(&mut args) };
    adapters.truncate(args.NumAdapters as usize);
    Some(if status == 0 { Ok(adapters) } else { Err(status) })
}

/// Read one kind of adapter information.
///
/// # Safety
/// `T` must be the structure Windows documents for `kind`.
pub unsafe fn query<T: Default>(adapter: D3DKMT_HANDLE, kind: KMTQUERYADAPTERINFOTYPE) -> (T, NTSTATUS) {
    let mut data = T::default();
    let args = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: kind,
        pPrivateDriverData: (&raw mut data).cast(),
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    // SAFETY: the buffer is `data`, with its real size.
    let status = unsafe { D3DKMTQueryAdapterInfo(&args) };
    (data, status)
}

/// Vendor and device ID.
pub fn pci_id(adapter: D3DKMT_HANDLE) -> ((u32, u32), NTSTATUS) {
    // SAFETY: the structure for this query.
    let (ids, status) = unsafe { query::<D3DKMT_QUERY_DEVICE_IDS>(adapter, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS) };
    ((ids.DeviceIds.VendorID, ids.DeviceIds.DeviceID), status)
}

pub const VIRTIO_GPU: (u32, u32) = (0x1af4, 0x1050);
