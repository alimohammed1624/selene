// SPDX-License-Identifier: MIT
//! Exercise the Windows Venus queue path without a GPU command stream.
mod d3dkmt;
use d3dkmt::*;
use selene_core::{hex::Status, queue::TEST_NOP};
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// Call a D3DKMT function, or fail with its name and status.
macro_rules! check {
    ($function:ident($args:expr)) => {
        // SAFETY: the argument is this function's own structure, and every
        // pointer in it refers to a local that outlives the call.
        match unsafe { $function($args) } {
            0 => {}
            status => return Err(format!("FAIL {}: {}", stringify!($function), Status(status))),
        }
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Batches,
    Loop,
    Reject,
    Single,
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mode = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => Mode::Batches,
        ["--loop"] => Mode::Loop,
        ["--reject"] => Mode::Reject,
        ["--single"] => Mode::Single,
        _ => {
            println!("usage: hwqueue.exe [--loop | --reject | --single]");
            return ExitCode::from(2);
        }
    };
    match run(mode) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            println!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn find_adapter() -> Result<D3DKMT_HANDLE, String> {
    let adapters = enumerate().ok_or("D3DKMTEnumAdapters3 is missing")?;
    let adapters = adapters.map_err(|status| format!("FAIL D3DKMTEnumAdapters3: {}", Status(status)))?;
    let mut found = None;
    for adapter in adapters {
        if found.is_none() && pci_id(adapter.hAdapter) == (VIRTIO_GPU, 0) {
            found = Some(adapter.hAdapter);
        } else {
            check!(D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: adapter.hAdapter }));
        }
    }
    found.ok_or("No 1af4:1050 adapter".into())
}

/// A fence value that Windows maps read-only into this process.
struct Mapping(*const AtomicU64);
impl Mapping {
    fn value(&self) -> u64 {
        // SAFETY: Windows returned this mapping with the fence and keeps it
        // until the fence is destroyed. Nothing reads it after that.
        unsafe { &*self.0 }.load(SeqCst)
    }
}

/// Waits for fences on one device.
struct Waiter {
    device: D3DKMT_HANDLE,
    event: HANDLE,
}
impl Waiter {
    /// Check both the asynchronous CPU wait and the read-only mapping. A lost
    /// interrupt or a device-removed sentinel must never count as completion.
    fn wait(&self, fence: D3DKMT_HANDLE, target: u64, mapping: &Mapping, last_submitted: u64) -> Result<(), String> {
        check!(D3DKMTWaitForSynchronizationObjectFromCpu(&D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU {
            hDevice: self.device,
            ObjectCount: 1,
            ObjectHandleArray: &fence,
            FenceValueArray: &target,
            hAsyncEvent: self.event,
            ..Default::default()
        }));
        // SAFETY: the event stays open for the life of the process.
        let result = unsafe { WaitForSingleObject(self.event, 15000) };
        let value = mapping.value();
        if result != 0 || value < target || value > last_submitted {
            return Err(format!("FAIL wait={result} target={target} mapped={value}"));
        }
        Ok(())
    }
}

fn run(mode: Mode) -> Result<(), String> {
    let adapter = find_adapter()?;
    // SAFETY: the structure for this query. Its union pairs bits with an integer.
    let (caps, status) = unsafe {
        let (caps, status) = query::<D3DKMT_WDDM_2_9_CAPS>(adapter, KMTQAITYPE_WDDM_2_9_CAPS);
        (caps.__bindgen_anon_1.__bindgen_anon_1, status)
    };
    if status != 0 {
        return Err(format!("FAIL D3DKMTQueryAdapterInfo: {}", Status(status)));
    }
    println!("1af4:1050 HwSchSupportState={} HwSchEnabled={}", caps.HwSchSupportState(), caps.HwSchEnabled());

    let mut device = D3DKMT_CREATEDEVICE::default();
    device.__bindgen_anon_1.hAdapter = adapter;
    check!(D3DKMTCreateDevice(&mut device));
    let device = device.hDevice;
    let mut context =
        D3DKMT_CREATECONTEXTVIRTUAL { hDevice: device, ClientHint: D3DKMT_CLIENTHINT_VULKAN, ..Default::default() };
    // SAFETY: the union pairs these bits with one integer.
    unsafe { context.Flags.__bindgen_anon_1.__bindgen_anon_1.set_HwQueueSupported(1) };
    check!(D3DKMTCreateContextVirtual(&mut context));
    let mut queue = D3DKMT_CREATEHWQUEUE { hHwContext: context.hContext, ..Default::default() };
    check!(D3DKMTCreateHwQueue(&mut queue));
    let mut paging = D3DKMT_CREATEPAGINGQUEUE {
        hDevice: device,
        Priority: D3DDDI_PAGINGQUEUE_PRIORITY_NORMAL,
        ..Default::default()
    };
    check!(D3DKMTCreatePagingQueue(&mut paging));
    println!("Created hardware and paging queues");

    if mode == Mode::Reject {
        let status = submit(&queue, 1, TEST_NOP ^ 1);
        println!("Unknown payload returned {}", Status(status));
        if status.cast_unsigned() != 0xc000_00e8 {
            return Err("FAIL expected 0xc00000e8".into());
        }
    } else {
        // SAFETY: an unnamed auto-reset event with default security.
        let event = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
        if event.is_null() {
            return Err("FAIL CreateEventW".into());
        }
        let waiter = Waiter { device, event };
        if mode == Mode::Single {
            check_submit(&queue, 1)?;
            let progress = Mapping(queue.HwQueueProgressFenceCPUVirtualAddress.cast());
            waiter.wait(queue.hHwQueueProgressFence, 1, &progress, 1)?;
        } else {
            batches(&queue, &waiter, mode == Mode::Loop)?;
        }
    }

    check!(D3DKMTDestroyHwQueue(&D3DKMT_DESTROYHWQUEUE { hHwQueue: queue.hHwQueue }));
    check!(D3DKMTDestroyContext(&D3DKMT_DESTROYCONTEXT { hContext: context.hContext }));
    check!(D3DKMTDestroyPagingQueue(&mut D3DDDI_DESTROYPAGINGQUEUE { hPagingQueue: paging.hPagingQueue }));
    check!(D3DKMTDestroyDevice(&D3DKMT_DESTROYDEVICE { hDevice: device }));
    check!(D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: adapter }));
    Ok(())
}

fn submit(queue: &D3DKMT_CREATEHWQUEUE, id: u64, mut payload: u64) -> NTSTATUS {
    let size = size_of_val(&payload) as u32;
    let args = D3DKMT_SUBMITCOMMANDTOHWQUEUE {
        hHwQueue: queue.hHwQueue,
        HwQueueProgressFenceId: id,
        CommandLength: size,
        PrivateDriverDataSize: size,
        pPrivateDriverData: (&raw mut payload).cast(),
        ..Default::default()
    };
    // SAFETY: the private data is `payload`, with its real size.
    unsafe { D3DKMTSubmitCommandToHwQueue(&args) }
}

fn check_submit(queue: &D3DKMT_CREATEHWQUEUE, id: u64) -> Result<(), String> {
    match submit(queue, id, TEST_NOP) {
        0 => Ok(()),
        status => Err(format!("FAIL D3DKMTSubmitCommandToHwQueue: {}", Status(status))),
    }
}

/// Submit eight commands at a time and check that they complete in order.
fn batches(queue: &D3DKMT_CREATEHWQUEUE, waiter: &Waiter, forever: bool) -> Result<(), String> {
    let mut sync = D3DKMT_CREATESYNCHRONIZATIONOBJECT2 { hDevice: waiter.device, ..Default::default() };
    sync.Info.Type = D3DDDI_MONITORED_FENCE;
    // SAFETY: the union pairs these bits with one integer.
    unsafe { sync.Info.Flags.__bindgen_anon_1.__bindgen_anon_1.set_NoGPUAccess(1) };
    check!(D3DKMTCreateSynchronizationObject2(&mut sync));
    // SAFETY: Windows filled in the variant for the type we asked for.
    let signaled = Mapping(unsafe { sync.Info.__bindgen_anon_1.MonitoredFence.FenceValueCPUVirtualAddress }.cast());
    let progress = Mapping(queue.HwQueueProgressFenceCPUVirtualAddress.cast());

    let (mut last, mut peak) = (0, 0);
    for batch in 0u64.. {
        if !forever && batch == 125 {
            break;
        }
        let ids = last + 1..=last + 8;
        let mut previous = last;
        for id in ids.clone() {
            check_submit(queue, id)?;
            let done = progress.value();
            if done > id || done < previous {
                return Err(format!("FAIL progress {done} after {previous}, submitted {id}"));
            }
            previous = done;
            peak = peak.max(id - done);
        }
        last += 8;
        check!(D3DKMTSubmitSignalSyncObjectsToHwQueue(&D3DKMT_SUBMITSIGNALSYNCOBJECTSTOHWQUEUE {
            BroadcastHwQueueCount: 1,
            BroadcastHwQueueArray: &queue.hHwQueue,
            ObjectCount: 1,
            ObjectHandleArray: &sync.hSyncObject,
            FenceValueArray: &last,
            ..Default::default()
        }));
        if signaled.value() == last && progress.value() < last {
            return Err("FAIL signal overtook progress".into());
        }
        for id in ids {
            waiter.wait(queue.hHwQueueProgressFence, id, &progress, last)?;
        }
        waiter.wait(sync.hSyncObject, last, &signaled, last)?;
        if batch == 0 {
            println!("First batch complete, peak pending {peak}");
        }
    }
    println!("Completed {last}, peak pending {peak}");
    if peak <= 2 {
        return Err("FAIL commands never overlapped".into());
    }
    check!(D3DKMTDestroySynchronizationObject(&D3DKMT_DESTROYSYNCHRONIZATIONOBJECT { hSyncObject: sync.hSyncObject }));
    Ok(())
}
