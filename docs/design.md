# Selene design

Two designs were drafted independently and then merged. This records the
decision and what would overturn it. Items marked *unproven* are assumptions.

## Decision

A WDDM miniport on a virtio-gpu PCI device, with Mesa's Venus Vulkan driver in
user mode and stock QEMU and virglrenderer on the host. Render-only first, with
a separate basic display; then one display output and Direct3D.

Before that, a small KMDF **probe** driver tests the transport. It is a test
fixture, stays in C and will not grow a Vulkan driver.

The display driver and its tools are in Rust. The first version was in C; the
Rust one replaced it with the same behaviour and passes the same tests.

## Driver layout

| Crate | Runs on | What it holds |
|---|---|---|
| `selene-core` (`src/core`) | anywhere | PCI capabilities, virtqueue, virtio-gpu wire format, Rust view of `include/selene_wddm.h`, checks on private data, queue counting, aperture pages |
| `selene-kmd` (`src/kmd`) | Windows kernel | The callbacks, virtio device, requests to the host, hardware queues, blobs and thin wrappers for kernel services |
| `selene-tools` (`tools`) | Windows | `adapters.exe`, `hwqueue.exe`, `misuse.exe` and `vkfill.exe` |

- **`selene-core` forbids unsafe code** and makes no system calls, so its tests
  run on Linux. Put new logic there when it does not need Windows. Values from
  the device or a user program are untrusted there.
- **Unsafe code stays at the Windows boundary.** `ddi.rs` turns each callback's
  raw arguments into references. Every unsafe block states what it relies on.
- **Windows' declarations are generated** from the WDK headers into
  `build/bindings` by `scripts/bindings.sh`. They derive from Microsoft's
  headers, so they are never committed. The build compares the sizes of the
  structures we use with clang-cl. `include/selene_wddm.h` stays the source of
  truth for Mesa; a unit test compares every value and offset with it.
- **A panic is a bugcheck** with code `0x53454c4e` ("SELN"), and `get-dump.sh`
  prints the file and line. Clippy rejects unchecked arithmetic, indexing and
  unwrapping in the driver. Memory comes from `PoolBox`, which returns `None`
  when there is none left.
- **One C function** remains in the driver, `map_user.c`. Windows reports a
  failed user mapping with an exception, which Rust cannot catch.
- There are no third-party crates. `windows-drivers-rs` was not used: it builds
  on Windows with an installed WDK, and bindgen covers what we need.

## Alternatives rejected for now

| Option | Why not |
|---|---|
| Full Vulkan stack on KMDF first | Easier start, but no path to DirectX or the desktop; most of it would be discarded |
| AMD DRM native context | Fast, but needs a Windows port of AMD's user-mode stack and only serves AMD hosts |
| Remoting Direct3D calls | New protocol to design; does not provide a Windows display adapter |

## Gates

Each gate must pass before work that depends on it.

1. **Transport.** The probe binds to the device, negotiates features, reads the
   Venus capset and creates a context. **Passed 2026-12-25.**
2. **Shared memory.** A host blob is mapped into a Windows process. The host
   writes a fresh random value the process can read, and answers a Vulkan
   version query, over 1,000 cycles without stale data. **Passed 2026-12-25**
   on AMD only: 12 sessions of 1,000 cycles, and recovery after killing the
   client mid-run five times. Mapping real GPU allocations is still untested.
3. **WDDM load.** A render-only miniport starts and is enumerated, with working
   hardware queues. Startup and enumeration without a Direct3D user-mode
   driver and the hardware-queue NOP test **passed 2026-12-25** on Windows
   11 25H2.
4. **Scheduling.** See below. Still open, and accepted for the Vulkan milestone.
5. **Vulkan.** `vulkaninfo`, compute readback, then `vkcube`, with host GPU time
   attributed to the VM's render process. **Passed 2026-12-25** on AMD only.

## Known design problem: work that bypasses the scheduler

Venus commands go through a ring in shared memory that the host polls. A
process can therefore start GPU work before the guest kernel sees it, so
Windows cannot reliably schedule, preempt or account for that work.

Acceptable for the first milestone; **not** for desktop use. Options to test
at gate 4: the kernel driver publishes the ring tail only when Windows
schedules the work, or an upstream-suitable admission check on the host.
Selene must never report a fence as complete to hide a timeout.

What gate 5 showed about it:

- Windows sees fences, not drawing. vkcube made 6,023 submissions for 1,000
  frames, and each only asks the host to signal once earlier ring commands are
  done.
- A lost queue does not stop the ring. After a timeout the host keeps running
  what is in shared memory until the program's context is destroyed.
- Mesa uses one hardware queue for each Vulkan instance, and Windows completes
  a queue in order. The host has a timeline for each Vulkan queue, so work that
  waits for something submitted later on another queue can look like a hang.

## Kernel interface

Selene defines its own private-data layout and carries a small Mesa patch. The
layout in Mesa's open Windows merge request comes from an AGPL-3.0 project and
has no licence notice, so it is neither copied nor consulted.

## Product goal: works out of the box from this repository

One setup command takes a Windows ISO supplied by the user and produces a VM
with Selene's drivers and remote access already working. Nothing below is
built yet except the unattended install used by the test VM.

1. **RDP first.** Built into Windows Pro, so it needs configuration only. It
   works without Selene; GPU rendering inside a session needs the WDDM driver.
2. **Sunshine second, optional.** Needs a Selene display output and Direct3D 11
   for capture. *Unproven: hardware video encoding inside the guest.* Compare
   software encoding in the guest with capturing and encoding on the host.
   Sunshine is a separate GPL-3.0 program: install it, do not merge its code.

Constraints: Windows images cannot be redistributed, so users bring their own.
Until the drivers are signed through Microsoft, setup must turn on test signing
and turn off Secure Boot, and must say so. Remote access gets a generated
password and listens on localhost unless the user chooses otherwise.

## Security limits

Guest processes can send arbitrary Venus commands to the host decoder. Treat
that decoder as a security boundary, and do not run untrusted guests.

- The driver bounds what one process holds: 64 contexts, 64 queues, 8,192
  blobs, 64 GiB of blobs and three quarters of the aperture. It cannot bound
  host GPU memory, which Venus commands allocate through the ring.
- The host handles one control command at a time. A program that makes it wait
  delays every other program in the VM.
- When a Venus process on the host dies, for example after invalid commands,
  virglrenderer returns its outstanding fences. The driver cannot tell those
  from finished work.

## Gate 3 status: WDDM load and hardware queues (passed)

**Startup and enumeration passed 2026-12-25** on Windows 11 25H2 (26200).
Two consecutive runs of `scripts/vm/test-kmd.sh` restored `ready` and passed.
After each of five disable/enable cycles, the device returned from problem 22
to problem 0 and `adapters.exe` passed again. Unfiltered `D3DKMTEnumAdapters3`
and the PCI ID query found `1af4:1050`, WDDM 2.9, zero outputs, with
`ComputeOnly` clear.

The INF still registers `UserModeDriverName` with
`<>` placeholders and `InstalledDisplayDrivers` with `selene`. Omitting these
values previously caused "Object Name not found".

The Admin event log gave only `StartAdapter_AddAdapterFailed`. ETW event 494
from `Microsoft-Windows-DxgKrnl` (all keywords, verbose) identified the checks
behind code 43. Distinct builds isolated the following requirements.

- Clearing only `FlipCaps.FlipOnVSyncMmIo` reproduces "Invalid parameter" after
  query 47. Dxgkrnl requires this bit for WDDM 2.0 and later even with zero
  VidPN sources. Queries 35 and 47 can both be declined. For unknown query
  types, `STATUS_INVALID_PARAMETER` avoids the "invalid NTSTATUS" ETW warnings
  seen with `STATUS_NOT_SUPPORTED`.
- Windows then queries GPU MMU caps, three page-table levels and node metadata.
  Leaving `DxgkPhysicalAdapterHandle` null caused a bugcheck in
  `DpiGetPnpRegistryKeyName`. Return the `DeviceHandle` from StartDevice.
- After two segment queries and a history buffer precision query, Windows
  checks for both `CalibrateGpuClock` and `SetStablePowerState`. The latter
  is a void callback and the virtual device has no clock controls.
- With hardware scheduling disabled, Windows created one system process,
  two system devices and a paging context on node 0 (flags
  `SystemContext | VirtualAddressing`). Declining
  that context alone reproduces "Paging context 0 creation failed". Windows
  then polls node and adapter performance data (queries 24 and 25).

### Hardware queues on Windows 11 25H2

**Hardware queues work on this render-only WDDM 2.9 adapter.** The global
setting and the effective per-adapter feature are distinct. At StartDevice
call `DxgkCbQueryFeatureSupport(DXGK_FEATURE_HWSCH)`. Selene has no software
submission path, so it requires `DXGK_FEATURE_SUPPORT_ALWAYS_ON`. It checks
the returned `Enabled` bit before advertising `ContextSchedulingSupported`
on node 0. There is no registry change in the driver or INF.

After each change to `GraphicsDrivers\HwSchMode` we rebooted the guest,
logged the callback result and checked `KMTQAITYPE_WDDM_2_9_CAPS` on
adapters that started.

| Driver support | Off (1) | On (2) |
|---|---|---|
| ALWAYS_ON (3) | Enabled, 1,000 passed | Enabled, 1,000 passed |
| STABLE (2) | OS refused enablement, driver declined startup | Enabled, 1,000 passed |
| EXPERIMENTAL (1) | Disabled, virtual context failed | Disabled, virtual context failed |

With the setting absent in `ready`, ALWAYS_ON also worked. ETW 494 identified
both checks. Advertising node context scheduling without OS permission
caused code 43. With the bit clear, Windows failed `CreateContextVirtual`
with 0xc0000001 before entering the KMD ("Context passes HwQueueSupported
flag set, but GPU node doesn't support context scheduling").

**Observed callback path.** Windows used `CreateContext` for both the paging
context (flags 0x15) and the Vulkan client (0x14), then `CreateHwQueue`.
The system queue exists before the first client. The process, device,
context and queue each have a KMD handle and matching destroy callback.
Startup needed paging process VA initialization. Declining
`BuildPagingBuffer` caused 0x10e/0xb with STATUS_NOT_SUPPORTED in an early
build. For this CPU-only engine, page table updates (11), TLB flushes (12)
and `SetRootPageTable` require no hardware action. No command can use a GPU VA.

The context must reserve private bytes in `DmaBufferPrivateDataSize`.
ETW 494 reported that 8 bytes exceeded the original limit of 0.
`ValidateSubmitCommand` ran at PASSIVE_LEVEL before queueing. Returning
an error only from
`SubmitCommandToHwQueue` let the thunk return success even though the driver
accepted zero commands. With validation, flipping one bit returned
STATUS_INVALID_USER_BUFFER (0xc00000e8). Both callbacks check the exact
eight-byte test NOP, command length and zero GPU VA. No private buffer
pointer survives submission.

**Completion.** Selene sets `RingBufferFenceRelease` and advertises a limit of
64 in-flight buffers. The test submits eight at a time. Submission ran at
DISPATCH_LEVEL (IRQL 2). Every accepted command is identical and the IDs
are consecutive from one, so the pending range represents the entire FIFO.
A timer DPC at IRQL 2 retires each NOP in order with `InterlockedExchange64`
on the **submit** callback's `HwQueueProgressFenceCpuVa`. The creation-time
CPU mapping is documented as read-only. See Microsoft's
[submit arguments](https://learn.microsoft.com/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkarg_submitcommandtohwqueue).

After publishing the values, use `DxgkCbSynchronizeExecution` to call
`DxgkCbNotifyInterrupt(DXGK_INTERRUPT_MONITORED_FENCE_SIGNALED)` for node
and engine 0 and `DxgkCbQueueDpc` at DIRQL (observed 5 and 9 across boots).
The miniport DPC calls `DxgkCbNotifyDpc` at IRQL 2. A control build without
the interrupt and DPC notifications timed out after 500 ms waiting for 1,
even with 1 visible in the CPU mapping. The eight-command control likewise
timed out with 8 visible. Dxgkrnl handled the queued NoGPUAccess monitored
fence signal. The passing build left `SignalMonitoredFence`, the separate
HwContext create/destroy pair, switch/update, priority, scheduling log,
suspend/resume context and present-to-queue callbacks NULL. This is evidence
for this path only.

**Recovery and repeatability.** To reproduce on the disposable VM, set
`SELENE_VM` as for the other VM tests. Each `test-kmd.sh` below restores
`ready` and discards subsequent guest changes.

```sh
STALL_ONCE=1 scripts/build-kmd.sh
scripts/vm/test-kmd.sh
scripts/vm/test-hwqueue.sh --stall-once
scripts/build-kmd.sh
scripts/vm/test-kmd.sh
scripts/vm/test-hwqueue.sh
```

The fault build withholds the first batch once, with no extra command and
no timeout policy change. With a single NOP Windows called
`QueryDependentEngineGroup`, `CollectDbgInfo` (declined), `ResetHwEngine`
(IRQL 0) and `ResumeHwEngine`. During reset `DxgkCbInvalidateHwContext`
accepted the original OS context handle. Windows woke the waiter with
UINT64_MAX (device loss). Driver counters showed one submitted and zero
completed. A fresh process in the same SSH session completed 1,000 with
eight outstanding, without a bugcheck.

On 2026-12-25 both builds passed `test-kmd.sh` from separate restores of
`ready`, first with the C driver and then with the Rust one. The normal build
passed 1,000 ordered progress waits and 125 queued monitored fence waits with a
peak of eight pending in both the client and driver. After each of ten forced
exits the live counts returned to one process, two devices, one context and one
queue. Another 1,000 passed after the kills.

The Rust driver also passed with 32 clients, eight at a time, killed in random
order. The queue test, five disable/enable cycles and those 32 clients then
passed under Driver Verifier's standard settings with no violation.

**Slow starts, solved.** The first version of the test client sometimes took
seconds to report its first batch. The cause was in the client, not in the
driver or in Windows' queues. It turned off output buffering, so it wrote its
log one character at a time, about 80 file writes before the first batch was
visible. Each write is slow while Windows is busy. Two builds of that client,
differing only in buffering, ran against the same driver:

| Windows is | One write per character | Buffered |
|---|---|---|
| idle | 121 to 152 ms | 35 to 38 ms |
| running a Defender scan | 1,201 to 2,063 ms | 50 to 85 ms |
| also running 12 busy loops | 1,552 to 3,204 ms | 111 to 243 ms |

The idle row leaves out each program's first run. The Rust client writes whole
lines, three before the first batch, and took 47 to 75 ms when idle. The worst
case seen earlier, 19.5 s, did not recur in these runs. Separately, Windows
takes about half a second to start a program it has never run before.

This section describes the driver before it had a host backend. Since gate 5 the
test NOP is a real virtio command: a queue's fence is written only after the
host has answered, and there is no timer.

## Gate 5 status: Vulkan (passed)

`scripts/vm/test-vulkan.sh` reproduces everything below from the `ready`
snapshot, and `scripts/vm/test-recovery.sh` the failure cases after it.

| Check | Result on 2026-12-25 |
|---|---|
| `vulkaninfo --summary` | Lists the Radeon 8060S through Venus |
| Compute | 1,000 runs of 262,144 words, new values each run, every word correct. The runs rotate over two write-combined memory types and a cached one |
| vkcube on the desktop | Frames change; `--c 1000` exits cleanly |
| Host GPU time of this VM's render process | 939 ms in 2 s of drawing, 0 in 2 s with vkcube suspended, 900 ms in the next 2 s of drawing |
| Ten programs killed while working | All driver counts back at their starting values each time, and the next run works |
| Driver Verifier, standard settings | All of the checks above and all failure cases below pass, without a violation or crash dump |

GPU time is the per-client counter in the render process's DRM `fdinfo`, so the
host desktop, which uses the same GPU, is not in it.

### How it works

- **Contexts.** A D3DKMT device gets one virtio-gpu context, from the
  ContextInit escape until DestroyDevice.
- **Blobs.** CreateAllocation does not say which device is asking, so it only
  checks and stores the request. OpenAllocation follows in the same call, names
  the device and creates the blob: attached commands, blob, attach. Windows
  copies the private data it writes back to the program.
- **Memory accounting.** The contents are host memory. Windows would set aside
  as much guest memory for them, so each allocation claims one page. Paging
  operations for it have nothing to do, and any that would move contents is
  declined.
- **Mapping.** The BlobMap escape takes pages of the aperture, asks the host to
  map the blob there and maps them into the program with the cache type the
  host names. Pages are reused only after the host confirms the unmap. If it
  does not, they stay unused until the adapter stops.
- **Process exit.** A process callback removes a program's mappings while its
  address space still exists. Destroying the allocations can come later and
  from another process, and only then does the host unmap them. The callback
  runs for every program in Windows, so it never waits for the host.
- **Handles.** A program can name any allocation handle it owns, including one
  of another graphics driver. The driver looks the answer up in its own list of
  blobs before using it.
- **Completion.** Each submission carries a virtio fence. The interrupt's DPC
  checks the returned fence ID and publishes a queue's value once every earlier
  command has finished as well. An error answer loses the queue instead.
- **Recovery.** ResetHwEngine does not say which queue is stuck, so it drops
  the queues whose oldest command is more than 1.5 s old, or all busy ones if
  there is none. If the host stops answering calls for 15 s, the next new
  context resets the device.

### Lessons

- `DxgkCbGetHandleData` fails for WDDM 2 drivers. ETW 494 says "WDDM2 driver
  calls WDDM1.x DDI!". Use `DxgkCbAcquireHandleData` and its release.
- In ValidateSubmitCommand, `Context[0]` is the **hardware queue's** handle when
  the flag `HardwareQueueSubmission` is set.
- Stock virglrenderer forgets a destroyed context's fences, and QEMU then never
  answers those commands. The driver lets a closed program's work finish for up
  to 3 s before it destroys the context.
- Windows wakes waiters of a lost device with the fence value `UINT64_MAX`. Mesa
  took that for success; patch 0008 reports `VK_ERROR_DEVICE_LOST`.
- `KeDelayExecutionThread(1 ms)` sleeps for up to 15.6 ms. Measure timeouts with
  a clock, not by counting sleeps.

### Failure cases tested

- 35 kinds of invalid call are refused, including mapping another device's,
  another process's or another graphics driver's memory. 1,200 blobs created and
  mapped from eight threads never shared memory or showed old contents.
- With the host's render process frozen, Windows reset the queue after about two
  seconds, the program got `VK_ERROR_DEVICE_LOST`, and the next one worked.
- The adapter was disabled while a compute program and vkcube were using it, and
  went through five disable and enable cycles with Vulkan working after each.

### Known gaps

- vkcube waits forever inside the Vulkan driver's window code after losing its
  device. It can be killed, and nothing is left behind.
- Disabling the adapter removes mappings that a program may still be using, so
  that program can crash.
- Presentation copies each frame through GDI. FIFO does not wait for the
  display, so vkcube ran at 3,100 to 5,900 frames per second.
- Line interrupts passed only a short test, with `GPU_OPTIONS=,vectors=0`. The
  full device restart worked in a test build that forced it between programs. It
  has not been seen after ResetFromTimeout or a call that gets no answer. Sleep
  is untested. Shared allocations are refused.
- The aperture is 512 MB, set by `hostmem` in `run.sh`. It limits how much
  memory programs can have mapped at once.

## Building Windows drivers with lld: lessons

Each of these cost a failed load. `scripts/check-image.sh` catches the first two.

- lld marks images terminal-server-aware by default. Windows then refuses the
  driver with `STATUS_CONFLICTING_ADDRESSES`. Pass `/tsaware:no`.
- The 28000 WDK libraries contain "function override" objects. lld turns them
  into sections with no access flags, which can bugcheck Windows during load
  (0x1A, subtype 0x101b). `src/common/krt.c` replaces them.
- clang lowers `__stosb` to `memset`, so a `memset` built on it calls itself.
  Rust's `compiler_builtins` also defines `memcpy` and `memset`. `krt.c` is
  linked first so that its versions win, and `build-kmd.sh` checks the map.
- KMDF rejects a security descriptor on an unnamed device.
