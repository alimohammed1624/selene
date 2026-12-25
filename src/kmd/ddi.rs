// SPDX-License-Identifier: MIT
//! The callbacks Windows calls. Each one turns raw arguments into references
//! and passes them on. They all rely on the WDDM contract:
//!
//! - Argument structures are valid and unshared until the callback returns.
//! - A handle is one we returned, and is not used once its destroy callback
//!   has been called. Windows destroys children before their parent.
//! - StartDevice, StopDevice and RemoveDevice never overlap another call that
//!   uses the adapter's hardware.
use crate::adapter::{Adapter, Kind, Object};
use crate::caps;
use crate::ddk::*;
use crate::engine::{self, HwQueue};
use crate::log::{Hex, Status, log};
use crate::os::{PoolBox, current_irql, performance_counter};
use core::ptr::NonNull;
use selene_core::queue::Command;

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

/// # Safety
/// For destroy callbacks: `handle` is an `Object` that Windows is done with.
unsafe fn destroy_object(handle: HANDLE) -> NTSTATUS {
    // SAFETY: see above.
    if let Some(object) = unsafe { PoolBox::from_handle(handle) } {
        Object::destroy(object);
    }
    STATUS_SUCCESS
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
    // StopDevice has stopped its timer.
    drop(unsafe { PoolBox::<Adapter>::from_handle(handle) });
    STATUS_SUCCESS
}

unsafe extern "C" fn reset_device(_handle: PVOID) {}

unsafe extern "C" fn unload() {
    log!("Unload");
}

/// The device raises no interrupts yet, so none of them is ours.
unsafe extern "C" fn interrupt_routine(_handle: PVOID, _message: ULONG) -> BOOLEAN {
    FALSE
}

unsafe extern "C" fn dpc_routine(handle: PVOID) {
    // SAFETY: a live adapter handle.
    unsafe { borrow::<Adapter>(handle) }.dpc();
}

unsafe extern "C" fn set_power_state(
    _handle: PVOID,
    component: ULONG,
    state: DEVICE_POWER_STATE,
    _action: POWER_ACTION,
) -> NTSTATUS {
    log!("SetPowerState: component {} to D{}", Hex(component), state.wrapping_sub(1));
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
    created(Object::create(adapter, args.hDxgkProcess, Kind::Process), &mut args.hKmdProcess)
}

unsafe extern "C" fn destroy_process(_adapter: HANDLE, process: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this process.
    unsafe { destroy_object(process) }
}

unsafe extern "C" fn create_device(handle: HANDLE, args: *mut DXGKARG_CREATEDEVICE) -> NTSTATUS {
    // SAFETY: valid arguments and a live adapter handle.
    let (adapter, args) = unsafe { (borrow(handle), &mut *args) };
    created(Object::create(adapter, args.hDevice, Kind::Device), &mut args.hDevice)
}

unsafe extern "C" fn destroy_device(device: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this device.
    unsafe { destroy_object(device) }
}

unsafe extern "C" fn create_context(device: HANDLE, args: *mut DXGKARG_CREATECONTEXT) -> NTSTATUS {
    // SAFETY: valid arguments and a live device handle. The union pairs the
    // flag bits with their integer value.
    let (device, args, value, flags) = unsafe {
        let args = &mut *args;
        let flags = args.Flags.__bindgen_anon_1;
        (borrow::<Object>(device), args, flags.Value, flags.__bindgen_anon_1)
    };
    log!("CreateContext: node {}, flags {}", args.NodeOrdinal, Hex(value));
    let usable = flags.VirtualAddressing() != 0 && (flags.SystemContext() != 0 || flags.HwQueueSupported() != 0);
    if args.NodeOrdinal != 0 || args.PrivateDriverDataSize != 0 || !usable {
        return STATUS_NOT_SUPPORTED;
    }
    args.ContextInfo = DXGK_CONTEXTINFO {
        DmaBufferSize: caps::PAGING_BUFFER,
        // Without this Windows refuses the test command's private data.
        DmaBufferPrivateDataSize: size_of::<u64>() as UINT,
        DmaBufferSegmentSet: 1,
        AllocationListSize: DXGK_ALLOCATION_LIST_SIZE_GDICONTEXT,
        PatchLocationListSize: 256,
        ..Default::default()
    };
    created(Object::create(&device.adapter, args.hContext, Kind::Context), &mut args.hContext)
}

unsafe extern "C" fn destroy_context(context: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this context.
    unsafe { destroy_object(context) }
}

unsafe extern "C" fn create_hw_queue(context: HANDLE, args: *mut DXGKARG_CREATEHWQUEUE) -> NTSTATUS {
    // SAFETY: valid arguments and a live context handle. The union pairs the
    // flag bits with their integer value.
    let (context, args, flags) = unsafe {
        let args = &mut *args;
        let flags = args.Flags.__bindgen_anon_1.Value;
        (borrow::<Object>(context), args, flags)
    };
    if args.PrivateDriverDataSize != 0 || flags != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    created(HwQueue::create(context), &mut args.hHwQueue)
}

unsafe extern "C" fn destroy_hw_queue(queue: HANDLE) -> NTSTATUS {
    // SAFETY: Windows is done with this queue. The engine may still have it on
    // its list, but `destroy` unlinks it under the lock before freeing.
    if let Some(queue) = unsafe { PoolBox::from_handle(queue) } {
        HwQueue::destroy(queue);
    }
    STATUS_SUCCESS
}

/// No command on this test engine can access a GPU VA. There is no
/// translation cache, hardware page table or aperture to program.
unsafe extern "C" fn build_paging_buffer(_handle: HANDLE, args: *mut DXGKARG_BUILDPAGINGBUFFER) -> NTSTATUS {
    // SAFETY: valid arguments.
    match unsafe { (*args).Operation } {
        DXGK_OPERATION_UPDATE_PAGE_TABLE | DXGK_OPERATION_FLUSH_TLB => STATUS_SUCCESS,
        _ => STATUS_NOT_SUPPORTED,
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

/// Copy a command's private data before looking at it.
///
/// # Safety
/// `data` is null or has `size` readable bytes.
unsafe fn command(gpu_address: u64, length: u32, data: PVOID, size: u32) -> Command {
    let whole = !data.is_null() && size as usize == size_of::<u64>();
    // SAFETY: the caller's promise, and just checked for null and size.
    let payload = whole.then(|| unsafe { data.cast::<u64>().read_unaligned() });
    Command { gpu_address, length, payload }
}

/// A failure from SubmitCommandToHwQueue can arrive too late for the
/// submitting process to see it. Reject bad private data before queuing.
unsafe extern "C" fn validate_submit_command(_handle: HANDLE, args: *mut DXGKARG_VALIDATESUBMITCOMMAND) -> NTSTATUS {
    // SAFETY: valid arguments. Windows copied the private data into the kernel
    // and PrivateDriverDataSize is the size of that copy; the user program's
    // part of it must fit inside.
    let (args, flags, command) = unsafe {
        let args = &*args;
        let size = if args.UmdPrivateDataSize <= args.PrivateDriverDataSize { args.UmdPrivateDataSize } else { 0 };
        let command = command(args.Commands, args.CommandLength, args.pPrivateDriverData, size);
        (args, args.Flags.__bindgen_anon_1, command)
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
    if hardware_queue && command.is_test_nop() { STATUS_SUCCESS } else { STATUS_INVALID_USER_BUFFER }
}

unsafe extern "C" fn submit_command_to_hw_queue(
    _handle: HANDLE,
    args: *const DXGKARG_SUBMITCOMMANDTOHWQUEUE,
) -> NTSTATUS {
    // SAFETY: valid arguments and a live queue handle. The private data is in
    // Windows' DMA buffer, which has DmaBufferPrivateDataSize bytes of it.
    let (queue, args, flags, command) = unsafe {
        let args = &*args;
        let (data, size) = (args.pDmaBufferPrivateData, args.DmaBufferPrivateDataSize);
        let command = command(args.DmaBufferVirtualAddress, args.DmaBufferSize, data, size);
        (borrow::<HwQueue>(args.hHwQueue), args, args.Flags.__bindgen_anon_1.Value, command)
    };
    match NonNull::new(args.HwQueueProgressFenceCpuVa) {
        Some(fence) if flags == 0 && command.is_test_nop() => queue.submit(args.HwQueueProgressFenceId, fence.cast()),
        _ => STATUS_INVALID_PARAMETER,
    }
}

/// The test engine uses the CPU performance counter for both timelines.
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
    engine::resume(unsafe { borrow(handle) });
    STATUS_SUCCESS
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
        DxgkDdiCreateAllocation "CreateAllocation" (A B),
        DxgkDdiDestroyAllocation "DestroyAllocation" (A B),
        DxgkDdiDescribeAllocation "DescribeAllocation" (A B),
        DxgkDdiGetStandardAllocationDriverData "GetStandardAllocationDriverData" (A B),
        DxgkDdiOpenAllocation "OpenAllocation" (A B),
        DxgkDdiCloseAllocation "CloseAllocation" (A B),
        DxgkDdiPatch "Patch" (A B),
        DxgkDdiSubmitCommand "SubmitCommand" (A B),
        DxgkDdiPreemptCommand "PreemptCommand" (A B),
        DxgkDdiEscape "Escape" (A B),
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
    // SAFETY: Windows' own arguments, passed straight on. Dxgkrnl copies the
    // table. We are at PASSIVE_LEVEL.
    let status = unsafe { DxgkInitialize(driver, path, &mut table) };
    log!("DxgkInitialize, interface {}: {}", Hex(table.Version), Status(status));
    status
}
