// SPDX-License-Identifier: MIT
//! The callbacks Windows calls. Each one turns raw arguments into references
//! and passes them on. They all rely on the WDDM contract:
//!
//! - Argument structures are valid and unshared until the callback returns.
//! - A handle is one we returned, and is not used once its destroy callback
//!   has been called. Windows destroys children before their parent.
//! - StartDevice, StopDevice and RemoveDevice never overlap another call that
//!   uses the adapter's hardware.
use crate::adapter::{Adapter, AdapterRef};
use crate::blob::{self, Blob};
use crate::caps;
use crate::ddk::*;
use crate::device::{Context, Device, Parent, Process};
use crate::engine::{self, HwQueue};
use crate::log::{Hex, Status, log};
use crate::os::{PoolBox, Shared, current_irql, performance_counter};
use core::ptr::{NonNull, null_mut};
use selene_core::pages::PAGE;
use selene_core::wddm::{self, BlobRequest, MAX_SUBMISSION, Submission};

/// Borrow the object behind one of our handles.
///
/// # Safety
/// `handle` came from `PoolBox<T>::into_handle` and is not being destroyed.
unsafe fn borrow<'a, T>(handle: HANDLE) -> &'a T {
    // SAFETY: the contract above; objects are only changed through cells.
    unsafe { &*handle.cast::<T>() }
}

fn created(handle: Option<HANDLE>, out: &mut HANDLE) -> NTSTATUS {
    let Some(handle) = handle else { return STATUS_INSUFFICIENT_RESOURCES };
    *out = handle;
    STATUS_SUCCESS
}

/// For destroy callbacks: take the object back and pass it to `destroy`.
///
/// # Safety
/// `handle` is a `T` that Windows is done with.
unsafe fn destroy<T>(handle: HANDLE, destroy: impl FnOnce(PoolBox<T>)) -> NTSTATUS {
    // SAFETY: see above.
    if let Some(object) = unsafe { PoolBox::from_handle(handle) } {
        destroy(object);
    }
    STATUS_SUCCESS
}

/// Private data that Windows has copied into the kernel.
///
/// # Safety
/// `data` is null or has `size` bytes that nobody else uses for as long as the
/// result does.
unsafe fn private<'a>(data: *const core::ffi::c_void, size: u32) -> &'a [u8] {
    if data.is_null() {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe { core::slice::from_raw_parts(data.cast(), size as usize) }
}

/// # Safety
/// As for `private`, and the bytes can be written.
unsafe fn private_mut<'a>(data: PVOID, size: u32) -> &'a mut [u8] {
    if data.is_null() {
        return &mut [];
    }
    // SAFETY: the caller's promise.
    unsafe { core::slice::from_raw_parts_mut(data.cast(), size as usize) }
}

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

unsafe extern "C" fn add_device(_pdo: *mut DEVICE_OBJECT, out: *mut PVOID) -> NTSTATUS {
    log!("AddDevice");
    // SAFETY: Windows passes a place for the handle.
    created(Adapter::new().map(PoolBox::into_handle), unsafe { &mut *out })
}

unsafe extern "C" fn start_device(
    handle: PVOID,
    _info: *mut DXGK_START_INFO,
    interface: *mut DXGKRNL_INTERFACE,
    sources: *mut ULONG,
    children: *mut ULONG,
) -> NTSTATUS {
    // SAFETY: this is StartDevice, so nothing else is using the adapter. The
    // two counts are ours to write: render only, no display outputs.
    unsafe {
        let status = borrow::<Adapter>(handle).start(interface);
        if status == STATUS_SUCCESS {
            *sources = 0;
            *children = 0;
        }
        status
    }
}

unsafe extern "C" fn stop_device(handle: PVOID) -> NTSTATUS {
    // SAFETY: a live adapter handle.
    unsafe { borrow::<Adapter>(handle) }.stop();
    STATUS_SUCCESS
}

unsafe extern "C" fn remove_device(handle: PVOID) -> NTSTATUS {
    log!("RemoveDevice");
    // SAFETY: the last call for this adapter; its children are gone and
    // StopDevice has made sure that no interrupt or DPC still uses it.
    drop(unsafe { PoolBox::<Adapter>::from_handle(handle) });
    STATUS_SUCCESS
}

unsafe extern "C" fn reset_device(_handle: PVOID) {}

unsafe extern "C" fn unload() {
    blob::watch_processes(false);
    log!("Unload");
}

unsafe extern "C" fn interrupt_routine(handle: PVOID, _message: ULONG) -> BOOLEAN {
    // SAFETY: a live adapter handle.
    if unsafe { borrow::<Adapter>(handle) }.interrupt() { TRUE } else { FALSE }
}

unsafe extern "C" fn dpc_routine(handle: PVOID) {
    // SAFETY: a live adapter handle.
    unsafe { borrow::<Adapter>(handle) }.dpc();
}

unsafe extern "C" fn set_power_state(
    handle: PVOID,
    component: ULONG,
    state: DEVICE_POWER_STATE,
    _action: POWER_ACTION,
) -> NTSTATUS {
    log!("SetPowerState: component {} to D{}", Hex(component), state.wrapping_sub(1));
    if component == DISPLAY_ADAPTER_HW_ID {
        // SAFETY: a live adapter handle.
        unsafe { borrow::<Adapter>(handle) }.set_power(state == PowerDeviceD0);
    }
    STATUS_SUCCESS
}

unsafe extern "C" fn query_adapter_info(handle: HANDLE, args: *const DXGKARG_QUERYADAPTERINFO) -> NTSTATUS {
    // SAFETY: a live adapter handle, and Windows sizes the buffers for Type.
    unsafe { caps::query(borrow(handle), &*args) }
}

unsafe extern "C" fn get_node_metadata(_handle: HANDLE, node: UINT, out: *mut DXGKARG_GETNODEMETADATA) -> NTSTATUS {
    log!("GetNodeMetadata: node {node}");
    // The upper half is the physical adapter index.
    if node & 0xffff != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // SAFETY: Windows passes a place for the answer.
    unsafe { *out = caps::node_metadata() };
    STATUS_SUCCESS
}

/// No clock or power controls on this virtual device.
unsafe extern "C" fn set_stable_power_state(_handle: HANDLE, args: *const DXGKARG_SETSTABLEPOWERSTATE) {
    // SAFETY: valid arguments.
    log!("SetStablePowerState: {}", unsafe { (*args).Enabled });
}

unsafe extern "C" fn create_process(handle: HANDLE, args: *mut DXGKARG_CREATEPROCESS) -> NTSTATUS {
    // SAFETY: valid arguments and a live adapter handle.
    let (adapter, args) = unsafe { (borrow(handle), &mut *args) };
    created(Process::create(AdapterRef::new(adapter)), &mut args.hKmdProcess)
}

unsafe extern "C" fn destroy_process(_adapter: HANDLE, process: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this process.
    unsafe { destroy(process, Process::destroy) }
}

unsafe extern "C" fn create_device(handle: HANDLE, args: *mut DXGKARG_CREATEDEVICE) -> NTSTATUS {
    // SAFETY: valid arguments and a live adapter handle. The process is ours
    // and outlives its devices.
    let (adapter, args, process) = unsafe {
        let args = &mut *args;
        let process = Parent::<Process>::from_handle(args.hKmdProcess);
        (borrow(handle), args, process)
    };
    created(Device::create(AdapterRef::new(adapter), process), &mut args.hDevice)
}

unsafe extern "C" fn destroy_device(device: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this device.
    unsafe { destroy(device, Device::destroy) }
}

/// Look up a D3DKMT allocation handle of the calling process and keep the blob
/// alive while `action` runs. Windows refuses the older DxgkCbGetHandleData to
/// WDDM 2 drivers.
fn with_blob(
    adapter: &Adapter,
    handle: D3DKMT_HANDLE,
    action: impl FnOnce(&Blob) -> Result<(), NTSTATUS>,
) -> Result<(), NTSTATUS> {
    let windows = adapter.windows();
    let (Some(acquire), Some(release)) = (windows.DxgkCbAcquireHandleData, windows.DxgkCbReleaseHandleData) else {
        return Err(STATUS_NOT_SUPPORTED);
    };
    let query = DXGKARGCB_GETHANDLEDATA { hObject: handle, Type: DXGK_HANDLE_ALLOCATION, ..Default::default() };
    let mut hold = null_mut();
    // SAFETY: at PASSIVE_LEVEL, with locals that outlive the call.
    let found = unsafe { acquire(&query, &mut hold) }.cast::<Blob>();
    if found.is_null() {
        return Err(STATUS_INVALID_HANDLE);
    }
    let result = if blob::exists(adapter, found) {
        // SAFETY: a live blob, and Windows keeps it until it is released.
        action(unsafe { &*found })
    } else {
        Err(STATUS_INVALID_HANDLE)
    };
    // SAFETY: undoes the call above.
    unsafe { release(DXGKARGCB_RELEASEHANDLEDATA { ReleaseHandle: hold, Type: DXGK_HANDLE_ALLOCATION }) };
    result
}

/// The driver's private calls. Windows copies the data in and out.
unsafe extern "C" fn escape(handle: HANDLE, args: *const DXGKARG_ESCAPE) -> NTSTATUS {
    // SAFETY: valid arguments, a live adapter handle and a live or null device.
    let (adapter, device, data) = unsafe {
        let args = &*args;
        let data = private_mut(args.pPrivateDriverData, args.PrivateDriverDataSize);
        (borrow::<Adapter>(handle), args.hDevice.cast::<Device>().as_ref(), data)
    };
    let (Some(device), Some(call)) = (device, wddm::Escape::read(data)) else { return STATUS_INVALID_PARAMETER };
    let result = match call {
        wddm::Escape::Capset => {
            let capset = *adapter.capset.lock();
            wddm::answer_capset(data, &capset).ok_or(STATUS_BUFFER_TOO_SMALL)
        }
        wddm::Escape::ContextInit { name, name_length } => device.create_host_context(name, name_length),
        wddm::Escape::Map { handle } => with_blob(adapter, handle, |blob| {
            let address = blob.map(device)?;
            wddm::answer_map(data, address).ok_or(STATUS_BUFFER_TOO_SMALL)
        }),
        wddm::Escape::Unmap { handle, address } => with_blob(adapter, handle, |blob| blob.unmap(device, address)),
    };
    status(result)
}

/// Windows does not say here which device asks, so the host only hears about
/// the blob in OpenAllocation, which follows within the same call.
unsafe extern "C" fn create_allocation(handle: HANDLE, args: *mut DXGKARG_CREATEALLOCATION) -> NTSTATUS {
    // SAFETY: valid arguments and a live adapter handle.
    let (adapter, args, resource) = unsafe {
        let args = &mut *args;
        let resource = private(args.pPrivateDriverData, args.PrivateDriverDataSize);
        (borrow::<Adapter>(handle), args, resource)
    };
    if args.NumAllocations != 1 {
        return STATUS_NOT_SUPPORTED;
    }
    // SAFETY: there is one entry, as just checked.
    let (info, data) = unsafe {
        let info = &mut *args.pAllocationInfo;
        let data = private(info.pPrivateDriverData, info.PrivateDriverDataSize);
        (info, data)
    };
    let (Some(batch), Some(request)) = (wddm::create_resource(resource), BlobRequest::read(data)) else {
        log!("CreateAllocation: invalid private data, {} and {} bytes", resource.len(), data.len());
        return STATUS_INVALID_PARAMETER;
    };
    let status = created(Blob::create(AdapterRef::new(adapter), request, batch), &mut info.hAllocation);
    // The memory is the host's. Windows would reserve as much of the guest's
    // for it, so tell it about one page only.
    info.Size = PAGE;
    info.__bindgen_anon_3.PhysicalAdapterIndex = 0;
    info.__bindgen_anon_2.SupportedReadSegmentSet = 1;
    info.SupportedWriteSegmentSet = 1;
    info.EvictionSegmentSet = 0;
    info.PreferredSegment = Default::default();
    info.HintedBank = Default::default();
    info.__bindgen_anon_4 = Default::default();
    info.pAllocationUsageHint = null_mut();
    info.AllocationPriority = D3DDDI_ALLOCATIONPRIORITY_NORMAL;
    status
}

unsafe extern "C" fn destroy_allocation(_handle: HANDLE, args: *const DXGKARG_DESTROYALLOCATION) -> NTSTATUS {
    // SAFETY: valid arguments. The list has NumAllocations of our handles, and
    // Windows is done with them.
    unsafe {
        let args = &*args;
        for i in 0..args.NumAllocations as usize {
            destroy(*args.pAllocationList.add(i), Blob::destroy);
        }
    }
    STATUS_SUCCESS
}

unsafe extern "C" fn open_allocation(device: HANDLE, args: *const DXGKARG_OPENALLOCATION) -> NTSTATUS {
    // SAFETY: valid arguments and a live device handle. The union pairs the
    // flag bits with their integer value.
    let (device, args, flags) = unsafe {
        let args = &*args;
        (borrow::<Device>(device), args, args.Flags.__bindgen_anon_1.__bindgen_anon_1)
    };
    // Opening another device's allocation would share it, which Mesa does not
    // do yet.
    if args.NumAllocations != 1 || flags.Create() == 0 {
        return STATUS_NOT_SUPPORTED;
    }
    // SAFETY: there is one entry, as just checked.
    let (info, data) = unsafe {
        let info = &mut *args.pOpenAllocation;
        let data = private_mut(info.pPrivateDriverData, info.PrivateDriverDataSize);
        (info, data)
    };
    status(with_blob(&device.adapter, info.hAllocation, |blob| {
        info.hDeviceSpecificAllocation = (&raw const *blob).cast_mut().cast();
        blob.open(device, data)
    }))
}

unsafe extern "C" fn close_allocation(_device: HANDLE, args: *const DXGKARG_CLOSEALLOCATION) -> NTSTATUS {
    // SAFETY: valid arguments. The list has NumAllocations handles from
    // open_allocation, whose allocations still exist.
    unsafe {
        let args = &*args;
        for i in 0..args.NumAllocations as usize {
            borrow::<Blob>(*args.pOpenHandleList.add(i)).close();
        }
    }
    STATUS_SUCCESS
}

unsafe extern "C" fn create_context(device: HANDLE, args: *mut DXGKARG_CREATECONTEXT) -> NTSTATUS {
    // SAFETY: valid arguments and a live device handle. The union pairs the
    // flag bits with their integer value.
    let (device, args, value, flags) = unsafe {
        let args = &mut *args;
        let flags = args.Flags.__bindgen_anon_1;
        (borrow::<Device>(device), args, flags.Value, flags.__bindgen_anon_1)
    };
    log!("CreateContext: node {}, flags {}", args.NodeOrdinal, Hex(value));
    let usable = flags.VirtualAddressing() != 0 && (flags.SystemContext() != 0 || flags.HwQueueSupported() != 0);
    if args.NodeOrdinal != 0 || args.PrivateDriverDataSize != 0 || !usable {
        return STATUS_NOT_SUPPORTED;
    }
    args.ContextInfo = DXGK_CONTEXTINFO {
        DmaBufferSize: caps::PAGING_BUFFER,
        // Venus commands travel in the private data. Windows refuses more.
        DmaBufferPrivateDataSize: MAX_SUBMISSION as UINT,
        DmaBufferSegmentSet: 1,
        AllocationListSize: DXGK_ALLOCATION_LIST_SIZE_GDICONTEXT,
        PatchLocationListSize: 256,
        ..Default::default()
    };
    created(Context::create(device, args.hContext), &mut args.hContext)
}

unsafe extern "C" fn destroy_context(context: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this context.
    unsafe { destroy(context, Context::destroy) }
}

unsafe extern "C" fn create_hw_queue(context: HANDLE, args: *mut DXGKARG_CREATEHWQUEUE) -> NTSTATUS {
    // SAFETY: valid arguments and a live context handle. The union pairs the
    // flag bits with their integer value.
    let (context, args, flags) = unsafe {
        let args = &mut *args;
        let flags = args.Flags.__bindgen_anon_1.Value;
        (borrow::<Context>(context), args, flags)
    };
    if args.PrivateDriverDataSize != 0 || flags != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    created(HwQueue::create(context), &mut args.hHwQueue)
}

unsafe extern "C" fn destroy_hw_queue(queue: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this queue.
    if let Some(queue) = unsafe { Shared::from_handle(queue) } {
        HwQueue::destroy(queue);
    }
    STATUS_SUCCESS
}

/// The host's GPU never sees a guest GPU address or the pages Windows keeps
/// for an allocation, so these have nothing to do. They leave the buffer
/// empty, and Windows then submits nothing. An operation that would have to
/// move real contents is declined rather than faked.
unsafe extern "C" fn build_paging_buffer(_handle: HANDLE, args: *mut DXGKARG_BUILDPAGINGBUFFER) -> NTSTATUS {
    // SAFETY: valid arguments.
    match unsafe { (*args).Operation } {
        DXGK_OPERATION_UPDATE_PAGE_TABLE
        | DXGK_OPERATION_FLUSH_TLB
        | DXGK_OPERATION_MAP_APERTURE_SEGMENT
        | DXGK_OPERATION_MAP_APERTURE_SEGMENT2
        | DXGK_OPERATION_UNMAP_APERTURE_SEGMENT => STATUS_SUCCESS,
        operation => {
            log!("BuildPagingBuffer: operation {operation} declined");
            STATUS_NOT_SUPPORTED
        }
    }
}

unsafe extern "C" fn get_root_page_table_size(_handle: HANDLE, args: *mut DXGKARG_GETROOTPAGETABLESIZE) -> SIZE_T {
    // SAFETY: valid arguments.
    let args = unsafe { &mut *args };
    log!("GetRootPageTableSize: {}", args.NumberOfPte);
    args.NumberOfPte = 512;
    PAGE_SIZE.into()
}

unsafe extern "C" fn set_root_page_table(_handle: HANDLE, args: *const DXGKARG_SETROOTPAGETABLE) {
    // SAFETY: valid arguments.
    log!("SetRootPageTable: {}", unsafe { (*args).NumEntries });
}

/// A failure from SubmitCommandToHwQueue can arrive too late for the
/// submitting process to see it. Reject bad private data before queuing.
unsafe extern "C" fn validate_submit_command(_handle: HANDLE, args: *mut DXGKARG_VALIDATESUBMITCOMMAND) -> NTSTATUS {
    // SAFETY: valid arguments. Windows copied the private data into the kernel
    // and PrivateDriverDataSize is the size of that copy; the user program's
    // part of it must fit inside.
    let (args, flags, data) = unsafe {
        let args = &*args;
        let size = if args.UmdPrivateDataSize <= args.PrivateDriverDataSize { args.UmdPrivateDataSize } else { 0 };
        (args, args.Flags.__bindgen_anon_1, private(args.pPrivateDriverData, size))
    };
    // SAFETY: the union pairs the flag bits with their integer value.
    let (value, hardware_queue) = unsafe { (flags.Value, flags.__bindgen_anon_1.HardwareQueueSubmission() != 0) };
    if args.HwQueueProgressFenceId == 1 {
        log!(
            "Validate IRQL {} flags {value} size {} umd {} length {}",
            current_irql(),
            args.PrivateDriverDataSize,
            args.UmdPrivateDataSize,
            args.CommandLength
        );
    }
    let submission = Submission::read(data, args.Commands, args.CommandLength);
    let (true, 1, Some(submission)) = (hardware_queue, args.ContextCount, submission) else {
        return STATUS_INVALID_USER_BUFFER;
    };
    // SAFETY: with this flag the "context" is a live hardware queue of ours.
    let queue = args.Context.first().and_then(|queue| unsafe { queue.cast::<HwQueue>().as_ref() });
    if queue.is_some_and(|queue| queue.accepts(&submission)) { STATUS_SUCCESS } else { STATUS_INVALID_USER_BUFFER }
}

unsafe extern "C" fn submit_command_to_hw_queue(
    _handle: HANDLE,
    args: *const DXGKARG_SUBMITCOMMANDTOHWQUEUE,
) -> NTSTATUS {
    // SAFETY: valid arguments and a live queue handle. The private data is in
    // Windows' DMA buffer, which has DmaBufferPrivateDataSize bytes of it.
    let (queue, args, flags, data) = unsafe {
        let args = &*args;
        let data = private(args.pDmaBufferPrivateData, args.DmaBufferPrivateDataSize);
        (Shared::<HwQueue>::from_borrowed_handle(args.hHwQueue), args, args.Flags.__bindgen_anon_1.Value, data)
    };
    let submission = Submission::read(data, args.DmaBufferVirtualAddress, args.DmaBufferSize);
    match (queue, submission, NonNull::new(args.HwQueueProgressFenceCpuVa)) {
        (Some(queue), Some(submission), Some(fence)) if flags == 0 => {
            HwQueue::submit(&queue, &submission, args.HwQueueProgressFenceId, fence.cast())
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

/// The host's GPU clock is out of reach, so both timelines use the CPU's.
unsafe extern "C" fn calibrate_gpu_clock(
    _handle: HANDLE,
    node: UINT32,
    engine: UINT32,
    out: *mut DXGKARG_CALIBRATEGPUCLOCK,
) -> NTSTATUS {
    if node != 0 || engine != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let (now, frequency) = performance_counter();
    // SAFETY: Windows passes a place for the answer.
    unsafe {
        *out = DXGKARG_CALIBRATEGPUCLOCK {
            GpuFrequency: frequency,
            GpuClockCounter: now,
            CpuClockCounter: now,
            ..Default::default()
        };
    }
    STATUS_SUCCESS
}

unsafe extern "C" fn query_dependent_engine_group(
    _handle: HANDLE,
    args: *mut DXGKARG_QUERYDEPENDENTENGINEGROUP,
) -> NTSTATUS {
    // SAFETY: valid arguments.
    let args = unsafe { &mut *args };
    log!("QueryDependentEngineGroup {}", args.NodeOrdinal);
    args.DependentNodeOrdinalMask = 1;
    STATUS_SUCCESS
}

unsafe extern "C" fn reset_hw_engine(handle: HANDLE, args: *mut DXGKARG_RESETHWENGINE) -> NTSTATUS {
    // SAFETY: valid arguments and a live adapter handle.
    let (adapter, node) = unsafe { (borrow(handle), (*args).NodeOrdinal) };
    log!("ResetHwEngine {node} IRQL {}", current_irql());
    engine::reset(adapter)
}

unsafe extern "C" fn resume_hw_engine(handle: HANDLE, _args: *mut DXGKARG_RESUMEHWENGINE) -> NTSTATUS {
    // SAFETY: a live adapter handle.
    engine::resume(unsafe { borrow(handle) });
    STATUS_SUCCESS
}

unsafe extern "C" fn reset_from_timeout(handle: HANDLE) -> NTSTATUS {
    log!("ResetFromTimeout");
    // SAFETY: a live adapter handle.
    engine::reset_all(unsafe { borrow(handle) });
    STATUS_SUCCESS
}

unsafe extern "C" fn restart_from_timeout(handle: HANDLE) -> NTSTATUS {
    log!("RestartFromTimeout");
    // SAFETY: a live adapter handle.
    let adapter = unsafe { borrow::<Adapter>(handle) };
    let result = adapter.recover();
    engine::resume(adapter);
    status(result)
}

/// Callbacks that log their name and decline without looking at their
/// arguments. The compiler works out each one's argument types, so every
/// signature is still checked.
macro_rules! decline {
    ($table:ident: $($field:ident $name:literal ($($arg:ident)*),)*) => {$(
        $table.$field = {
            unsafe extern "C" fn declined<$($arg),*>($(_: $arg),*) -> NTSTATUS {
                log!(concat!($name, ": not implemented"));
                STATUS_NOT_SUPPORTED
            }
            Some(declined)
        };
    )*};
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
unsafe extern "C" fn DriverEntry(driver: *mut DRIVER_OBJECT, path: *mut UNICODE_STRING) -> NTSTATUS {
    let mut table = DRIVER_INITIALIZATION_DATA {
        Version: DXGKDDI_INTERFACE_VERSION_WDDM2_9,
        DxgkDdiAddDevice: Some(add_device),
        DxgkDdiStartDevice: Some(start_device),
        DxgkDdiStopDevice: Some(stop_device),
        DxgkDdiRemoveDevice: Some(remove_device),
        DxgkDdiResetDevice: Some(reset_device),
        DxgkDdiUnload: Some(unload),
        DxgkDdiInterruptRoutine: Some(interrupt_routine),
        DxgkDdiDpcRoutine: Some(dpc_routine),
        DxgkDdiSetPowerState: Some(set_power_state),
        DxgkDdiSetStablePowerState: Some(set_stable_power_state),
        DxgkDdiQueryAdapterInfo: Some(query_adapter_info),
        DxgkDdiGetNodeMetadata: Some(get_node_metadata),
        DxgkDdiCreateProcess: Some(create_process),
        DxgkDdiDestroyProcess: Some(destroy_process),
        DxgkDdiCreateDevice: Some(create_device),
        DxgkDdiDestroyDevice: Some(destroy_device),
        DxgkDdiCreateContext: Some(create_context),
        DxgkDdiDestroyContext: Some(destroy_context),
        DxgkDdiCreateHwQueue: Some(create_hw_queue),
        DxgkDdiDestroyHwQueue: Some(destroy_hw_queue),
        DxgkDdiEscape: Some(escape),
        DxgkDdiCreateAllocation: Some(create_allocation),
        DxgkDdiDestroyAllocation: Some(destroy_allocation),
        DxgkDdiOpenAllocation: Some(open_allocation),
        DxgkDdiCloseAllocation: Some(close_allocation),
        DxgkDdiBuildPagingBuffer: Some(build_paging_buffer),
        DxgkDdiGetRootPageTableSize: Some(get_root_page_table_size),
        DxgkDdiSetRootPageTable: Some(set_root_page_table),
        DxgkDdiValidateSubmitCommand: Some(validate_submit_command),
        DxgkDdiSubmitCommandToHwQueue: Some(submit_command_to_hw_queue),
        DxgkDdiCalibrateGpuClock: Some(calibrate_gpu_clock),
        DxgkDdiQueryDependentEngineGroup: Some(query_dependent_engine_group),
        DxgkDdiResetHwEngine: Some(reset_hw_engine),
        DxgkDdiResumeHwEngine: Some(resume_hw_engine),
        DxgkDdiResetFromTimeout: Some(reset_from_timeout),
        DxgkDdiRestartFromTimeout: Some(restart_from_timeout),
        ..Default::default()
    };
    decline! { table:
        DxgkDdiDispatchIoRequest "DispatchIoRequest" (A B C),
        DxgkDdiQueryChildRelations "QueryChildRelations" (A B C),
        DxgkDdiQueryChildStatus "QueryChildStatus" (A B C),
        DxgkDdiQueryDeviceDescriptor "QueryDeviceDescriptor" (A B C),
        DxgkDdiQueryInterface "QueryInterface" (A B),
        DxgkDdiDescribeAllocation "DescribeAllocation" (A B),
        DxgkDdiGetStandardAllocationDriverData "GetStandardAllocationDriverData" (A B),
        DxgkDdiPatch "Patch" (A B),
        DxgkDdiSubmitCommand "SubmitCommand" (A B),
        DxgkDdiPreemptCommand "PreemptCommand" (A B),
        DxgkDdiCollectDbgInfo "CollectDbgInfo" (A B),
        DxgkDdiQueryCurrentFence "QueryCurrentFence" (A B),
        DxgkDdiRender "Render" (A B),
        DxgkDdiPresent "Present" (A B),
        DxgkDdiQueryEngineStatus "QueryEngineStatus" (A B),
        DxgkDdiResetEngine "ResetEngine" (A B),
        DxgkDdiCancelCommand "CancelCommand" (A B),
        DxgkDdiFormatHistoryBuffer "FormatHistoryBuffer" (A B),
        DxgkDdiSubmitCommandVirtual "SubmitCommandVirtual" (A B),
        DxgkDdiControlInterrupt "ControlInterrupt" (A B C),
    }
    let status = blob::watch_processes(true);
    if status < 0 {
        return status;
    }
    // SAFETY: Windows' own arguments, passed straight on. Dxgkrnl copies the
    // table. We are at PASSIVE_LEVEL.
    let status = unsafe { DxgkInitialize(driver, path, &mut table) };
    if status < 0 {
        blob::watch_processes(false);
    }
    log!("DxgkInitialize, interface {}: {}", Hex(table.Version), Status(status));
    status
}
