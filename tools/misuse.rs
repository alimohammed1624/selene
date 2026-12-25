// SPDX-License-Identifier: MIT
//! Calls Selene's driver directly in ways that Mesa never would. Everything
//! invalid must be refused, and nothing may cross from one device or process
//! to another.
mod d3dkmt;
use d3dkmt::*;
use selene_core::hex::Status;
use selene_core::virtio_gpu::{BLOB_MAPPABLE, BLOB_MEM_HOST3D, CAPSET_VENUS};
use selene_core::wddm::{self, *};
use selene_core::wire::Wire;
use std::process::{Command, ExitCode};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Instant;

type Result<T> = std::result::Result<T, String>;

const MIB: u64 = 1 << 20;
const INVALID_PARAMETER: u32 = 0xc000_000d;
const INVALID_HANDLE: u32 = 0xc000_0008;
const ACCESS_DENIED: u32 = 0xc000_0022;
const INVALID_DEVICE_STATE: u32 = 0xc000_0184;
const QUOTA_EXCEEDED: u32 = 0xc000_0044;
const INVALID_USER_BUFFER: u32 = 0xc000_00e8;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => refusals().and_then(|()| races()),
        ["--steal", handle] => steal(handle.parse().unwrap_or(0)),
        ["--unanswered"] => unanswered(),
        _ => Err("usage: misuse.exe [--unanswered]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            println!("FAIL {message}");
            ExitCode::FAILURE
        }
    }
}

fn ok(what: &str, status: NTSTATUS) -> Result<()> {
    if status == 0 { Ok(()) } else { Err(format!("{what}: {}", Status(status))) }
}

/// The call must fail with exactly this status.
fn refused(what: &str, status: NTSTATUS, expected: u32) -> Result<()> {
    if status.cast_unsigned() != expected {
        return Err(format!("{what}: {}, expected {expected:#x}", Status(status)));
    }
    println!("refused: {what}");
    Ok(())
}

fn encode<T: Wire>(value: &T, extra: usize) -> Vec<u8> {
    let mut bytes = vec![0; T::SIZE + extra];
    value.write(&mut &mut bytes[..]).expect("sized above");
    bytes
}

/// A D3DKMT device, closed when dropped.
struct Device {
    adapter: D3DKMT_HANDLE,
    device: D3DKMT_HANDLE,
}
// SAFETY: handles are plain numbers, valid in the whole process.
unsafe impl Sync for Device {}

struct Blob {
    resource: D3DKMT_HANDLE,
    allocation: D3DKMT_HANDLE,
}

const CONTEXT: ContextInit = {
    let mut debug_name = [0; 64];
    debug_name[0] = b'm';
    ContextInit { tag: CONTEXT_INIT_TAG, capset_id: CAPSET_VENUS, num_rings: 64, debug_name }
};
const BLOB: CreateAllocation = CreateAllocation {
    blob: wddm::Blob { tag: ALLOCATE_BLOB_TAG, id: 0, mem: BLOB_MEM_HOST3D, flags: BLOB_MAPPABLE, size: 4096 },
    modifier: 0x00ff_ffff_ffff_ffff,
    resource_id: 0,
    reserved: 0,
};

impl Device {
    fn open() -> Result<Self> {
        let adapters = enumerate().ok_or("D3DKMTEnumAdapters3 is missing")?;
        let adapters = adapters.map_err(|status| format!("D3DKMTEnumAdapters3: {}", Status(status)))?;
        let found = adapters.iter().find(|a| pci_id(a.hAdapter) == (VIRTIO_GPU, 0)).ok_or("no 1af4:1050 adapter")?;
        let mut create = D3DKMT_CREATEDEVICE::default();
        create.__bindgen_anon_1.hAdapter = found.hAdapter;
        // SAFETY: this call's own structure.
        ok("D3DKMTCreateDevice", unsafe { D3DKMTCreateDevice(&mut create) })?;
        Ok(Self { adapter: found.hAdapter, device: create.hDevice })
    }
    fn with_context() -> Result<Self> {
        let device = Self::open()?;
        ok("context", device.escape(&mut encode(&CONTEXT, 0)))?;
        Ok(device)
    }

    fn escape(&self, data: &mut [u8]) -> NTSTATUS {
        let args = D3DKMT_ESCAPE {
            hAdapter: self.adapter,
            hDevice: self.device,
            Type: D3DKMT_ESCAPE_DRIVERPRIVATE,
            pPrivateDriverData: data.as_mut_ptr().cast(),
            PrivateDriverDataSize: data.len() as u32,
            ..Default::default()
        };
        // SAFETY: the private data is `data`, with its real size.
        unsafe { D3DKMTEscape(&args) }
    }

    fn create(&self, resource: &[u8], allocation: &CreateAllocation) -> (Blob, CreateAllocation, NTSTATUS) {
        let (mut resource, mut data) = (resource.to_vec(), encode(allocation, 0));
        let mut info = D3DDDI_ALLOCATIONINFO2 {
            pPrivateDriverData: data.as_mut_ptr().cast(),
            PrivateDriverDataSize: data.len() as u32,
            ..Default::default()
        };
        let mut args = D3DKMT_CREATEALLOCATION {
            hDevice: self.device,
            PrivateDriverDataSize: resource.len() as u32,
            NumAllocations: 1,
            ..Default::default()
        };
        args.__bindgen_anon_1.pPrivateDriverData = resource.as_mut_ptr().cast();
        args.__bindgen_anon_2.pAllocationInfo2 = &mut info;
        args.Flags.set_CreateResource(1);
        // SAFETY: every pointer refers to a local that outlives the call.
        let status = unsafe { D3DKMTCreateAllocation(&mut args) };
        let answer = CreateAllocation::read(&mut &data[..]).expect("sized by encode");
        (Blob { resource: args.hResource, allocation: info.hAllocation }, answer, status)
    }
    fn blob(&self, size: u64) -> Result<(Blob, u32)> {
        let request = CreateAllocation { blob: wddm::Blob { size, ..BLOB.blob }, ..BLOB };
        let (blob, answer, status) = self.create(&CREATE_RESOURCE_TAG.to_le_bytes(), &request);
        ok("blob", status)?;
        if answer.resource_id == 0 || answer.blob.size != size {
            return Err(format!("blob answered with resource {} and size {}", answer.resource_id, answer.blob.size));
        }
        Ok((blob, answer.resource_id))
    }
    fn destroy(&self, blob: Blob) -> Result<()> {
        let args = D3DKMT_DESTROYALLOCATION2 { hDevice: self.device, hResource: blob.resource, ..Default::default() };
        // SAFETY: this call's own structure.
        ok("D3DKMTDestroyAllocation2", unsafe { D3DKMTDestroyAllocation2(&args) })
    }

    fn map_call(&self, handle: D3DKMT_HANDLE, flags: u32, address: u64) -> (u64, NTSTATUS) {
        let mut data = encode(&BlobMap { tag: BLOB_MAP_TAG, handle, flags, address }, 0);
        let status = self.escape(&mut data);
        (BlobMap::read(&mut &data[..]).expect("sized by encode").address, status)
    }
    fn map(&self, blob: &Blob) -> (u64, NTSTATUS) {
        self.map_call(blob.allocation, 0, 0)
    }
    fn unmap(&self, blob: &Blob, address: u64) -> NTSTATUS {
        self.map_call(blob.allocation, BLOB_MAP_UNMAP, address).1
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: these calls' own structures; the handles are not used again.
        unsafe {
            D3DKMTDestroyDevice(&D3DKMT_DESTROYDEVICE { hDevice: self.device });
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.adapter });
        }
    }
}

/// The 64-bit words of a mapping.
///
/// # Safety
/// `address` is mapped for `size` bytes for as long as the result is used.
unsafe fn words<'a>(address: u64, size: u64) -> &'a [AtomicU64] {
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(address as *const AtomicU64, size as usize / 8) }
}

fn refusals() -> Result<()> {
    let (one, two) = (Device::with_context()?, Device::with_context()?);
    let bare = Device::open()?;
    let resource = CREATE_RESOURCE_TAG.to_le_bytes();

    refused("second context on a device", one.escape(&mut encode(&CONTEXT, 0)), INVALID_DEVICE_STATE)?;
    refused(
        "context without a terminated name",
        bare.escape(&mut encode(&ContextInit { debug_name: [b'x'; 64], ..CONTEXT }, 0)),
        INVALID_PARAMETER,
    )?;
    refused(
        "context for another capset",
        bare.escape(&mut encode(&ContextInit { capset_id: 1, ..CONTEXT }, 0)),
        INVALID_PARAMETER,
    )?;
    refused("unknown escape", one.escape(&mut [0xff; 64]), INVALID_PARAMETER)?;
    refused("short escape", one.escape(&mut encode(&BLOB_MAP_TAG, 0)), INVALID_PARAMETER)?;

    let create = |device: &Device, resource: &[u8], blob| device.create(resource, &CreateAllocation { blob, ..BLOB }).2;
    let blob = BLOB.blob;
    refused("blob without a context", create(&bare, &resource, blob), INVALID_DEVICE_STATE)?;
    refused("blob with a wrong tag", create(&one, &resource, wddm::Blob { tag: 1, ..blob }), INVALID_PARAMETER)?;
    refused("blob of guest memory", create(&one, &resource, wddm::Blob { mem: 1, ..blob }), INVALID_PARAMETER)?;
    refused("blob with unknown flags", create(&one, &resource, wddm::Blob { flags: 8, ..blob }), INVALID_PARAMETER)?;
    refused("blob of no size", create(&one, &resource, wddm::Blob { size: 0, ..blob }), INVALID_PARAMETER)?;
    refused("blob of half a page", create(&one, &resource, wddm::Blob { size: 2048, ..blob }), INVALID_PARAMETER)?;
    refused("blob of 2^63 bytes", create(&one, &resource, wddm::Blob { size: 1 << 63, ..blob }), INVALID_PARAMETER)?;
    refused("resource with a wrong tag", create(&one, &[0; 8], blob), INVALID_PARAMETER)?;
    let long = CommandHeader { id: COMMAND_ID_SUBMIT, flags: COMMAND_FLAG_RING_INDEX, ring: 0, size: 4096 };
    let batch = [&resource[..], &encode(&long, 16)].concat();
    refused("batch longer than its buffer", create(&one, &batch, blob), INVALID_PARAMETER)?;

    let (mine, _) = one.blob(MIB)?;
    let (address, status) = one.map(&mine);
    ok("map", status)?;
    // SAFETY: just mapped, and unmapped at the end of this function.
    let memory = unsafe { words(address, MIB) };
    if memory.iter().any(|word| word.load(SeqCst) != 0) {
        return Err("a new blob is not empty".into());
    }
    memory.iter().zip(1..).for_each(|(word, i)| word.store(i, SeqCst));
    keeps_mapping(address)?;
    foreign_allocations(&one)?;
    refused("second mapping", one.map(&mine).1, INVALID_DEVICE_STATE)?;
    refused("mapping through another device", two.map(&mine).1, ACCESS_DENIED)?;
    refused("unmapping through another device", two.unmap(&mine, address), ACCESS_DENIED)?;
    refused("unmapping another address", one.unmap(&mine, address + 4096), ACCESS_DENIED)?;
    refused("mapping a made-up handle", one.map_call(0x4000_1234, 0, 0).1, INVALID_HANDLE)?;
    refused("mapping a device handle", one.map_call(one.device, 0, 0).1, INVALID_HANDLE)?;
    refused("mapping with unknown flags", one.map_call(mine.allocation, 2, 0).1, INVALID_PARAMETER)?;
    let child = std::env::current_exe()
        .and_then(|me| Command::new(me).args(["--steal", &mine.allocation.to_string()]).status());
    if !child.map_err(|error| error.to_string())?.success() {
        return Err("another process used our handle".into());
    }
    if memory.iter().zip(1..).any(|(word, i)| word.load(SeqCst) != i) {
        return Err("our memory changed".into());
    }
    ok("unmap", one.unmap(&mine, address))?;
    refused("second unmap", one.unmap(&mine, address), ACCESS_DENIED)?;
    let hidden = CreateAllocation { blob: wddm::Blob { flags: 0, ..blob }, ..BLOB };
    let (hidden, _, status) = one.create(&resource, &hidden);
    if status == 0 {
        refused("mapping an unmappable blob", one.map(&hidden).1, INVALID_DEVICE_STATE)?;
        one.destroy(hidden)?;
    }
    one.destroy(mine)?;
    aperture_limit(&one, &two)?;
    queue_refusals(&one)
}

/// Only the driver may remove its mapping: it does so later at that address.
fn keeps_mapping(address: u64) -> Result<()> {
    const RELEASE: u32 = 0x8000;
    const DECOMMIT: u32 = 0x4000;
    const EXECUTE_READ: u32 = 0x20;
    let (at, mut old) = (address as *mut std::ffi::c_void, 0);
    // SAFETY: if one of these works, the test ends without using the memory.
    let worked = unsafe {
        [
            ("freeing", VirtualFree(at, 0, RELEASE)),
            ("decommitting", VirtualFree(at, 4096, DECOMMIT)),
            ("unmapping", UnmapViewOfFile(at)),
            ("executing", VirtualProtect(at, 4096, EXECUTE_READ, &mut old)),
        ]
    };
    for (what, worked) in worked {
        if worked != 0 {
            return Err(format!("{what} a mapping behind the driver's back worked"));
        }
        println!("refused: {what} a mapping behind the driver's back");
    }
    Ok(())
}

/// Allocations of Windows' own graphics drivers are not ours to look into.
fn foreign_allocations(ours: &Device) -> Result<()> {
    const SIZE: usize = 1 << 16;
    let adapters = enumerate().ok_or("D3DKMTEnumAdapters3 is missing")?;
    let adapters = adapters.map_err(|status| format!("D3DKMTEnumAdapters3: {}", Status(status)))?;
    let mut tried = 0;
    for adapter in adapters.iter().filter(|a| pci_id(a.hAdapter) != (VIRTIO_GPU, 0)) {
        let mut create = D3DKMT_CREATEDEVICE::default();
        create.__bindgen_anon_1.hAdapter = adapter.hAdapter;
        // SAFETY: this call's own structure.
        ok("D3DKMTCreateDevice elsewhere", unsafe { D3DKMTCreateDevice(&mut create) })?;
        let device = Device { adapter: adapter.hAdapter, device: create.hDevice };
        let mut heap =
            D3DKMT_CREATESTANDARDALLOCATION { Type: D3DKMT_STANDARDALLOCATIONTYPE_EXISTINGHEAP, ..Default::default() };
        heap.__bindgen_anon_1.ExistingHeapData.Size = SIZE as _;
        let mut info = D3DDDI_ALLOCATIONINFO2::default();
        // SAFETY: new memory, committed and writable. Windows frees it when
        // the program ends.
        info.__bindgen_anon_1.pSystemMem = unsafe { VirtualAlloc(null_mut(), SIZE, 0x3000, 4) };
        let mut args = D3DKMT_CREATEALLOCATION { hDevice: device.device, NumAllocations: 1, ..Default::default() };
        args.__bindgen_anon_1.pStandardAllocation = &mut heap;
        args.__bindgen_anon_2.pAllocationInfo2 = &mut info;
        args.Flags.set_CreateResource(1);
        args.Flags.set_StandardAllocation(1);
        args.Flags.set_ExistingSysMem(1);
        // SAFETY: every pointer refers to a local that outlives the call.
        let status = unsafe { D3DKMTCreateAllocation(&mut args) };
        if status != 0 {
            println!("skipped: another adapter makes no allocation: {}", Status(status));
            continue;
        }
        tried += 1;
        refused("mapping another driver's allocation", ours.map_call(info.hAllocation, 0, 0).1, INVALID_HANDLE)?;
        device.destroy(Blob { resource: args.hResource, allocation: info.hAllocation })?;
    }
    if tried == 0 {
        println!("skipped: no other driver gave us an allocation to try");
    }
    Ok(())
}

/// One process cannot take the whole aperture, and gets back what it frees.
fn aperture_limit(one: &Device, two: &Device) -> Result<()> {
    const SIZE: u64 = 32 * MIB;
    let mut counts = Vec::new();
    for _ in 0..2 {
        let mut held = Vec::new();
        let status = loop {
            let device = if held.len().is_multiple_of(2) { one } else { two };
            let (blob, _) = device.blob(SIZE)?;
            let (address, status) = device.map(&blob);
            if status != 0 {
                device.destroy(blob)?;
                break status;
            }
            held.push((device, blob, address));
        };
        if status.cast_unsigned() != QUOTA_EXCEEDED {
            return Err(format!("full aperture: {}", Status(status)));
        }
        counts.push(held.len());
        for (i, (device, blob, address)) in held.into_iter().enumerate() {
            // Destroying a mapped blob must unmap it too.
            if i.is_multiple_of(2) {
                ok("unmap", device.unmap(&blob, address))?;
            }
            device.destroy(blob)?;
        }
    }
    println!("refused: mapping more than {} MiB in one process", counts[0] as u64 * SIZE / MIB);
    if counts[0] == counts[1] { Ok(()) } else { Err(format!("aperture space was lost: {counts:?}")) }
}

/// A hardware queue on a device, with its progress fence.
struct Queue {
    queue: D3DKMT_HANDLE,
    fence: D3DKMT_HANDLE,
    progress: *const AtomicU64,
}

fn queue(device: &Device) -> Result<Queue> {
    let mut context = D3DKMT_CREATECONTEXTVIRTUAL { hDevice: device.device, ..Default::default() };
    context.ClientHint = D3DKMT_CLIENTHINT_VULKAN;
    // SAFETY: the union pairs these bits with one integer; then these calls'
    // own structures.
    unsafe {
        context.Flags.__bindgen_anon_1.__bindgen_anon_1.set_HwQueueSupported(1);
        ok("D3DKMTCreateContextVirtual", D3DKMTCreateContextVirtual(&mut context))?;
        let mut create = D3DKMT_CREATEHWQUEUE { hHwContext: context.hContext, ..Default::default() };
        ok("D3DKMTCreateHwQueue", D3DKMTCreateHwQueue(&mut create))?;
        let progress = create.HwQueueProgressFenceCPUVirtualAddress.cast();
        Ok(Queue { queue: create.hHwQueue, fence: create.hHwQueueProgressFence, progress })
    }
}

fn submit(queue: &Queue, id: u64, header: CommandHeader, commands: &[u8], address: u64) -> NTSTATUS {
    let mut data = [encode(&SUBMIT_COMMAND_TAG, 0), encode(&header, 0), commands.to_vec()].concat();
    let args = D3DKMT_SUBMITCOMMANDTOHWQUEUE {
        hHwQueue: queue.queue,
        HwQueueProgressFenceId: id,
        CommandBuffer: address,
        CommandLength: header.size,
        PrivateDriverDataSize: data.len() as u32,
        pPrivateDriverData: data.as_mut_ptr().cast(),
        ..Default::default()
    };
    // SAFETY: the private data is `data`, with its real size.
    unsafe { D3DKMTSubmitCommandToHwQueue(&args) }
}

const HEADER: CommandHeader = CommandHeader { id: COMMAND_ID_SUBMIT, flags: COMMAND_FLAG_RING_INDEX, ring: 0, size: 8 };

fn queue_refusals(device: &Device) -> Result<()> {
    let with_context = queue(device)?;
    let try_one =
        |what, header, address| refused(what, submit(&with_context, 1, header, &[0; 8], address), INVALID_USER_BUFFER);
    try_one("submission on ring 64", CommandHeader { ring: 64, ..HEADER }, 0)?;
    try_one("submission longer than its data", CommandHeader { size: 12, ..HEADER }, 0)?;
    try_one("submission of an odd size", CommandHeader { size: 7, ..HEADER }, 0)?;
    try_one("submission with unknown flags", CommandHeader { flags: 3, ..HEADER }, 0)?;
    try_one("submission with a GPU address", HEADER, 0x1000)?;
    let bare = Device::open()?;
    let without = queue(&bare)?;
    refused("submission without a context", submit(&without, 1, HEADER, &[0; 8], 0), INVALID_USER_BUFFER)
}

/// Runs in a second process with a handle from the first.
fn steal(handle: D3DKMT_HANDLE) -> Result<()> {
    let device = Device::with_context()?;
    // Also try what this process's own first handles look like.
    for guess in [handle, handle + 0x40, handle.wrapping_sub(0x40)] {
        let (address, status) = device.map_call(guess, 0, 0);
        if status == 0 {
            return Err(format!("mapped {guess:#x} at {address:#x}"));
        }
    }
    println!("refused: mapping another process's handle");
    Ok(())
}

/// Threads that create, map, check, unmap and destroy blobs at the same time.
/// If two blobs ever shared memory, a pattern would be wrong.
fn races() -> Result<()> {
    const THREADS: u64 = 8;
    const ROUNDS: u64 = 150;
    let start = Instant::now();
    let devices = [Device::with_context()?, Device::with_context()?];
    let round = |thread: u64, n: u64| -> Result<()> {
        let device = &devices[thread as usize % 2];
        let size = 4096 * (1 + (n * 7 + thread) % 64);
        let (blob, resource) = device.blob(size)?;
        let (address, status) = device.map(&blob);
        ok("map", status)?;
        // SAFETY: just mapped; unmapped below, after the last use.
        let memory = unsafe { words(address, size) };
        if memory.iter().any(|word| word.load(SeqCst) != 0) {
            return Err("a new blob shows old contents".into());
        }
        let pattern = |i: usize| u64::from(resource) << 32 | i as u64;
        memory.iter().enumerate().for_each(|(i, word)| word.store(pattern(i), SeqCst));
        std::thread::yield_now();
        if memory.iter().enumerate().any(|(i, word)| word.load(SeqCst) != pattern(i)) {
            return Err("two blobs share memory".into());
        }
        if n.is_multiple_of(2) {
            ok("unmap", device.unmap(&blob, address))?;
        }
        device.destroy(blob)
    };
    std::thread::scope(|scope| {
        let threads = (0..THREADS).map(|thread| {
            let round = &round;
            scope.spawn(move || (0..ROUNDS).try_for_each(|n| round(thread, n)))
        });
        let threads: Vec<_> = threads.collect();
        threads.into_iter().try_for_each(|thread| thread.join().map_err(|_| "a thread panicked")?)
    })?;
    println!("PASS {} blobs from {THREADS} threads in {} ms", THREADS * ROUNDS, start.elapsed().as_millis());
    Ok(())
}

/// Ask for a fence on a timeline that has no Vulkan queue. The host refuses
/// and never answers, so only Windows' timeout can end the wait.
fn unanswered() -> Result<()> {
    let device = Device::with_context()?;
    let queue = queue(&device)?;
    let start = Instant::now();
    ok("submit", submit(&queue, 1, CommandHeader { ring: 5, ..HEADER }, &[0; 8], 0))?;
    // SAFETY: an unnamed auto-reset event with default security.
    let event = unsafe { CreateEventW(null_mut(), 0, 0, std::ptr::null()) };
    let value = 1;
    let wait = D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU {
        hDevice: device.device,
        ObjectCount: 1,
        ObjectHandleArray: &queue.fence,
        FenceValueArray: &value,
        hAsyncEvent: event,
        ..Default::default()
    };
    // SAFETY: everything in `wait` is a local, and Windows keeps the fence
    // mapped while the queue exists.
    let (status, result, fence) = unsafe {
        let status = D3DKMTWaitForSynchronizationObjectFromCpu(&wait);
        let result = WaitForSingleObject(event, 20_000);
        (status, result, (*queue.progress).load(SeqCst))
    };
    ok("wait", status)?;
    println!("woke after {} ms with result {result} and fence {fence:#x}", start.elapsed().as_millis());
    if result == 0 && fence == u64::MAX { Ok(()) } else { Err("expected device loss".into()) }
}
