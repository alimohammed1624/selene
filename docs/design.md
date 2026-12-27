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
| `selene-core` (`src/core`) | anywhere | PCI capabilities, virtqueue, virtio-gpu wire format, Rust view of `include/selene_wddm.h`, checks on private data, queue counting, aperture pages, the rules for giving memory back |
| `selene-kmd` (`src/kmd`) | Windows kernel | The callbacks, virtio device, requests to the host, hardware queues, blobs and thin wrappers for kernel services |
| `selene-memory` (`src/memory`) | Windows kernel | The second driver, which gives unused memory back. It shares `transport.rs`, `os.rs`, `log.rs` and `panic.rs` with the display driver |
| `selene-tools` (`tools`) | Windows | `adapters.exe`, `hwqueue.exe`, `misuse.exe`, `memory.exe` and `vkfill.exe` |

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
6. **Direct3D.** Direct3D 12 and 11 games reach play and render correctly, one
   of them for 15 minutes. **Passed 2026-12-25** on AMD only.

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
- Windows completes a hardware queue in order, so work that waits for something
  submitted later on another Vulkan queue can look like a hang. Mesa used one
  hardware queue for each Vulkan instance until gate 6.

## Kernel interface

Selene defines its own private-data layout and carries a small Mesa patch. The
layout in Mesa's open Windows merge request comes from an AGPL-3.0 project and
has no licence notice, so it is neither copied nor consulted.

## Product goal: works out of the box from this repository

One setup command takes a Windows ISO supplied by the user and produces a VM
with Selene's drivers and remote access already working. The first step is built,
see [below](#setup-and-a-commercial-game-2026-12-25).

1. **RDP first. Done.** Built into Windows Pro, so it needs configuration only. It
   works without Selene; GPU rendering inside a session needs the WDDM driver.
2. **Moonlight second, optional. Done for the same computer.** A server of our own
   encodes on the host's GPU. See [below](#moonlight-2026-12-26). Sunshine in the VM
   would encode on the CPU, and beside a hidden desktop on the host it was slower.

Constraints: Windows images cannot be redistributed, so users bring their own.
The drivers aren't signed by Microsoft. New VMs trust a key of their own instead, see
[below](#windows-without-test-mode-2026-12-28). Remote access gets a generated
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

- vkcube never ends after losing its device. The driver reports the loss, but
  vkcube ignores it and asks for the next image again. It can be killed, and
  nothing is left behind.
- Disabling the adapter removes mappings that a program may still be using, so
  that program can crash.
- Presentation copies each frame through GDI. FIFO did not wait for the display
  until gate 6.
- Line interrupts passed only a short test, with `GPU_OPTIONS=,vectors=0`. The
  full device restart worked in a test build that forced it between programs. It
  has not been seen after ResetFromTimeout or a call that gets no answer. Sleep
  is untested. Shared allocations are refused.
- The aperture, set by `hostmem` in `run.sh`, limits how much memory programs
  can have mapped at once.

## Gate 6 status: Direct3D (passed)

Direct3D programs run through DXVK 3.2.1 and vkd3d-proton 3.2 on the Vulkan
driver. `scripts/vm/test-games.sh` reproduces the core of this section from the
`ready` snapshot.

### What vkd3d-proton and DXVK need, and what the guest offers

Both projects publish their requirements as Vulkan profiles. Compared with
`vulkaninfo` in the VM on stock virglrenderer 1.3:

- **Nothing required is missing**, for Direct3D 11 up to feature level 12_1 and
  for Direct3D 12 up to 12_2. Memory types, queues and limits are the host's own.
- Programs see feature level 12_2, shader model 6.8, resource binding tier 3,
  tiled resources tier 4, mesh shaders and ray tracing tier 1.1.

These optional extensions are lost:

| Extension | Lost in | Effect |
|---|---|---|
| `descriptor_buffer`, `descriptor_heap` | virglrenderer 1.3: its decoder does not know them | Every descriptor copy crosses to the host, see below |
| `maintenance8`, `9`, `10`, `11`, `shader_module_identifier`, `memory_priority`, `pageable_device_local_memory`, `unified_image_layouts`, `device_generated_commands`, `external_memory_host`, `zero_initialize_device_memory`, `AMD_buffer_marker` | same | Slower paths, or less debugging information |
| `memory_budget` | Mesa's Venus, which hides it unless `VN_DEBUG=mem_budget` | Programs see the heap size as their budget |
| `external_memory_win32` | Our port: shared allocations are refused | No sharing between devices, for example video in some games |
| `present_id`, `present_wait` | Mesa's Windows window code | Fixed by patch 0010 |

Only a newer virglrenderer can bring back the first two rows. No game needed them so far.

### Results on 2026-12-25

Host: Radeon 8060S. VM: 8 virtual CPUs, 12 GB of memory, 2560x1440.

| Program | Result |
|---|---|
| `d3d12.exe`, our small test | Vsync on: 63.6 frames per second. Off: 1,919. No wrong pixel |
| `sm66.exe`, our test of what Unreal Engine 5 relies on | 64-bit atomics from mesh shaders and from async compute, bindless heaps, `ExecuteIndirect`, inline ray tracing: 21 million points and 4,096 rays compared with the CPU, none wrong |
| `stress12.exe`, our imitation of a large game | 8 GiB of upload heaps mapped, 12 GiB of video memory, 2.9 GB/s read from disk into them, copied on one queue and checked on another: 56 GiB, no wrong word. 800 pipelines compiled in 2.2 s while drawing |
| Godot's third-person shooter demo, Direct3D 12 | 15 minutes of play with keyboard and mouse at 1440p: 60.8 frames per second on average, with vsync. No crash, no visible corruption. Memory did not grow: 502 MB in the game, 2.4 GiB of GPU memory, 129 MiB in the host's render process after the first 4 minutes |
| Bomber, Unreal Engine 5.8, Direct3D 12 | Menus and the start of a match at 1440p, with async compute |
| The same game, Direct3D 11 | Menu at about 91 frames per second at 1440p |
| AFTERFALL, Unity 6, Direct3D 11 | Play in its world at 64 frames per second with vsync at 1920x1080, with the GPU about 60% busy |

The pictures were checked by eye, not against reference images. The shooter's 1% low was 17 frames per second over the whole run. That includes
compiling on the host at the same time, and screenshots, for which QEMU stops the
VM for a third of a second. In minutes without compiling it was about 30. The GPU
is 80 to 97% busy in this scene, so it is the limit.

Under Driver Verifier's standard settings the test programs, both games of
`test-games.sh` and `test-recovery.sh` passed without a crash dump. With empty
shader caches the shooter froze for up to 6 s while loading and once shortly after.

After killing the shooter or the Unreal Engine game while drawing, all driver counts
returned to their starting values, and the next start worked.

### What was wrong

- **Every Direct3D program lost its device within a few frames.** Venus presents
  on a thread that lets go of the queue while it waits, then submits again if
  the present has a fence. The program could be submitting at that moment, and
  the two overwrote each other's fence values, which Windows refused. vkcube
  uses no such fence. Fixed by patches 0009 and 0010.
- **Presentation ignored the display.** A thread now waits for the GPU and
  copies at most one frame per desktop refresh. Vsync holds the desktop's 64 Hz.
  Without vsync a program runs as fast as it can and the desktop shows the
  newest frame. At 1440p one frame costs 1 ms of CPU time. Letting GDI convert
  RGBA took 41 ms, so the driver does that itself.
- **Descriptor copies went to the host one by one**, each through one lock.
  Eight threads recording 3,200 draws with four copies each reached 85 frames
  per second with six guest CPUs busy. In batches they reach 314.
- **One hardware queue served all Vulkan queues.** Windows completes a queue in
  order, so finished copies and compute work were reported late. Each Vulkan
  queue now has its own. Commands that carry the ring's sequence numbers stay on
  one queue, because the host waits forever if they arrive out of order. For the
  same reason the driver accepts 1,024 commands per queue instead of 64: an
  Unreal Engine game had 52 in flight.
- **Pipelines compiled on the ring that carries all drawing.** They now compile
  on the calling thread's own ring. This does not shorten loading, but the
  longest freeze during a first load fell from 4.1 to 2.0 s (one run each).
- **vkd3d-proton 3.2 hangs** once upload heaps exceed a sixteenth of video
  memory, 5 GiB here. That is a bug of its own, see `d3d/README.md`.

### Limits checked for large games

- **Aperture:** 512 MB cannot hold what large games keep mapped. `hostmem` is now
  16 GiB, and 8 GiB of it were mapped at once in the stress test. It is address
  space, not memory. One process may map three quarters of it.
- **A signal given 5 s after the work that waits for it** does not look like a
  hang. vkd3d-proton holds such work back. A native Vulkan program that submits
  it at once would still run into Windows' timeout after 2 s.
- **Commands are decoded by one host thread for each program.** It handles about
  2 million draws or 4 million descriptor copies a second. This is the ceiling
  for games that are limited by the CPU.

### Lessons

- `Sleep(1)` in Windows takes up to 16 ms, so Mesa's `os_time_sleep` is not good
  for anything shorter. Use a high-resolution waitable timer.
- To see what a hung program waits for, compare the rings' head and tail (QEMU's
  `xp` reads them through the PCI window) before suspecting the driver.
- Virglrenderer's error messages go to `$SELENE_VM/qemu.log`.
- Loading the shooter demo sometimes stops: 2 of 30 times with Godot 4.7.2, about one in
  six with 4.8. Threads of Godot's resource loader wait for each other, with no
  driver code on their stacks. With 4.7.2 the loading screen goes on at 64
  frames per second meanwhile. Godot has open reports of such deadlocks, one from
  Linux without a VM
  ([126500](https://github.com/godotengine/godot/issues/126500)). On our host
  57 loads without a VM did not stop. `test-games.sh` uses 4.7.2, says so when
  it happens and starts the game again.
- Do not trust Windows' CPU time for a program that waits for the display. It is
  counted in ticks of 15.625 ms, and the desktop refreshes at the same 64 Hz.
  vkcube was charged between 0 and 66% of a CPU while it really used 7 to 10%.
  `QueryProcessCycleTime` gives the real figure.
- Windows can take a minute to check a program that it has not seen before. Do
  not take that for a hang of the driver.

## Setup and a commercial game, 2026-12-25

`setup/selene` does the product goal's first step: one command, a finished VM
with Remote Desktop. `setup/README.md` describes it. What we learned:

- **A black Remote Desktop session.** Windows chose Selene to draw the session.
  Selene has no Direct3D driver, so the compositor crashed again and again. The
  policy `bEnumerateHWBeforeSW=0` keeps the session on the CPU.
- **Remote Desktop was the fastest way to see games.** The setup guide has the
  measurements. FreeRDP's window sends mouse positions, so `play --window` exists. Remote
  Desktop itself can send movement, see [below](#moonlight-2026-12-26).
- **Sunshine** already captures this VM and encodes on the CPU at 30 frames per
  second. A display output is not what it lacks. It needs a video encoder.
- **The PC and the user must not have the same name.** Windows then does not make
  that user an administrator, and SSH with the administrators' key fails.
- **Windows' own OpenSSH component** took 10 to 18 minutes to install. Microsoft's
  signed installer takes under a minute.

### Black Myth: Wukong Benchmark Tool

Steam app 3132990, version 1.0.3.14649, Unreal Engine 5 with Denuvo. Denuvo ran
in the VM without any change to it. Nothing was done to hide the VM.

| 1920x1080, High, FSR 100 with frame generation, about 120 W | Average | Low 5% | Minimum |
|---|---|---|---|
| Linux, through Proton | 81 | 70 | 45 |
| VM, on its own screen, nothing else recorded | 72 | 65 | 12 |
| VM, in a `selene play` session, while a video was encoded on the host | 64 | 45 | 35 |

- One run each. The `play` session delivered 639 different pictures in 12 s, with
  a median gap of 17 ms and 34 ms at the 99th percentile. Sound arrived too.
- At the Cinematic preset and about 55 W the GPU was 100% busy and the game used
  2.5 virtual CPUs, so power was the limit. **On this chip the CPU and the GPU share one
  power budget. Compare scores only at the same limit, with other VMs off.**
- QEMU stops the VM for each screenshot, which shows up as a dip in the chart.
- **Open:** two short freezes in the clean run; a white background behind the
  results chart, which an embedded browser draws; and a display resolution of
  "0" in the results.

## Giving memory back, 2026-12-26

A VM's memory is a file in the host's memory. Every page that Windows has touched
stays in it, and Windows fills all its free memory with zeros soon after it starts.
So before this, an idle 16 GB VM took 16 GB, half a minute after it was switched on.

`selene_memory.sys` drives QEMU's virtio balloon device. It takes free memory from
Windows, reports it to the host, which discards what is behind it, and **holds it**.
Reporting alone isn't enough: Windows would write to the pages again. To give memory
back to Windows the driver frees it. The host isn't asked and supplies new pages when
they are touched.

### Decisions

- **Free page reporting, not the inflate queue.** Inflating takes 4 KB pages, 4
  million for 16 GB. A report takes ranges of any size. The driver uses blocks of
  2 MB, 32 MB at a time, for which QEMU stops for 0.1 to 0.6 ms.
- **The guest decides alone.** There is no host program, and nothing to configure. The rules are in
  `src/core/balloon.rs` and are tested on Linux against a model of Windows.
- **An eighth of the memory stays available**, between 1 and 2 GB. When half of that is
  used, the driver frees as much again, then twice as much, and so on. It then takes
  nothing for 10 s.
- **A busy Windows keeps new free memory for 30 s.** A game that changes levels frees
  gigabytes and needs them again a second later. The driver used to take them in between,
  so each level had to fetch its memory from Linux again. An idle Windows doesn't wait.
- **It looks often enough.** Programs were seen touching 36 GB of new memory a second.
  The driver works out when the reserve could be used up at 48 GB/s and looks again before.
  Windows' own low-memory event is too late for this, and serves as a second alarm.
- **Cached files are taken only while Windows is idle.** That means that all processors
  together did less than a quarter of one processor's work, for ten seconds. The first
  version asked for 90% idle time, which a light game leaves on eight processors, so
  it took memory during play. Making blocks from cached files costs 12 to 39 ms for 32 MB,
  against 0.5 ms for free memory, and a running game may need the files.
- **When Windows drops cached files to make room, the driver frees memory.** The first
  version only watched what was available, which includes the cache. A program that read a
  6 GB file twice then got it from the disk both times. Now the second time comes from
  the cache.
- **No interrupts.** The driver looks for answers when it wakes up. It turns the line
  interrupt off, because nobody would answer it.
- **KMDF**, for its handling of device states. The driver calls it from Rust through
  the framework's function table.

### What we learned

- **Held memory counts as committed.** With 12 GB held in a 16 GB VM and Windows' own
  page file of 3 GB, `VirtualAlloc` of 12 GB failed. So the driver never holds more
  than the page file makes up for: programs can still commit all memory that isn't
  promised. Setup makes the page file as large as the memory. In the thin disk image
  this takes no space.
- **A fixed page file can be smaller than Windows' own.** The first version always took a
  quarter of the free space on `C:`, and twice that at most. With 3 GB free, that made
  768 MB of 1.9 GB, and a program that could commit 11 GB before got only 7.9. Now
  the size only changes if it doesn't shrink, and the limit is at least Windows' own.
- **QEMU's own memory file never got huge pages.** It maps a `memory-backend-memfd` 4 KB
  beside a 2 MB boundary. `selene` now makes the file itself and passes it as
  `memory-backend-file` with `align=2M`. One thread touching 12 GB of memory that had
  been given back needs 1.6 s with huge pages and 8 to 11 s without. This needs
  `shmem_enabled` to be `advise` or `always` in
  `/sys/kernel/mm/transparent_hugepage`. Without it, everything works, but slower.
- **The virtual GPU doesn't get in the way.** QEMU's virtio-gpu code never forbids
  discards. The GPU's buffers are the host's own memory, not the VM's. Pages that the
  driver holds belong to it alone, so nothing else can be using them.
- **Leave scattered memory alone while Windows works.** One version also searched for
  free memory in small pieces when Windows was busy. It was taken out again: searching
  holds up a processor for up to 40 ms, and a little more memory isn't worth that risk
  in a game.
- **Freed too early, memory would be lost data.** The driver keeps a chunk until the
  host has answered, and when it stops, until the device has confirmed a reset.

### Measured

A 16 GB VM with 8 virtual CPUs on a PC in normal use. Memory is what the VM's
memory file holds (`scripts/vm/memory-used.py`), which is exact and doesn't depend
on which program has used a page. QEMU itself needs about 0.1 GB more.

| Memory taken from Linux | Before | Now |
|---|---|---|
| 1 minute after switching it on | 16.0 GB | 4.2 GB |
| 20 s after a program used 12 GB and closed | 16.0 GB | 5.4 GB |
| 10 minutes later | 16.0 GB | 4.1 GB |

| A program commits 12 GB at once and touches all of it | Driver off | On, Linux has memory free | On, Linux has little free |
|---|---|---|---|
| 1 thread | 1.4 s | 1.6 s | 7.5 and 17.8 s |
| 8 threads | 0.35 s | 0.65 s | 11.0 s |

The first two columns are medians of three. For the last one, Linux' file cache was filled first, see below.

| The shooter demo at 1080p, 8 runs of 20 s each | Driver off, 16 GB | Driver on, 4.4 GB |
|---|---|---|
| Average, 1% low (medians) | 64.0, 49 fps | 64.0, 48 fps |
| Loading a level (median) | 1.8 s | 1.9 s |
| Runs with a frame over 100 ms | 1 | 0 |

The frame rates were measured with a slightly earlier build of the driver.

- With these rules no allocation failed and no page was wrong in any run. The least that
  Windows had available, as far as the driver logged it, was 884 MB.
- **Memory taken and given back during play:** other programs took 12 GB and closed, and the
  driver took 8 GB back while the demo ran. In three runs of a minute it held 64 frames
  per second, and the longest frame was 59 ms.
- **An idle VM** used 15.5% of one processor with the driver and without it. The
  driver's thread wakes up 42 times a second and needs 0.15% of one.
- **Rare frames of 0.5 s and more** happen in this demo with the driver off, too. When other
  programs keep the PC's drive busy, they last for seconds, on or off. The test
  VM waits for the drive then, so compare games with `SCRATCH=1`.
- **When the game's files were no longer cached** after an idle time, a level took 3 s to load instead of 1.7.
- **Driver Verifier's** standard settings were on for both drivers during the memory,
  Vulkan and recovery tests and an hour of mixed load on memory, files and the GPU, with
  the memory driver stopped and started 5 times in every fourth round. No violation, no crash dump.

### Not solved

- **When Linux has little memory free, getting it back is much slower**: 0.7 to 1.7 GB a
  second instead of 8 to 20. Linux uses free memory for its file cache, so this is common on
  a PC that has been on for long. It then has to drop cached files and put 2 MB
  pages together while the virtual CPU waits, mostly for 1 to 2 ms, at worst for 0.5 s, and once for 2.5 s under Driver Verifier. Pages of
  4 KB have shorter waits, but one thread needs 11 to 13 s with them in any case. A game
  that needs many GB can take some seconds longer to load. Freeing everything before a
  game starts might hide that. It isn't built.
- Task Manager and programs count held memory as in use.
- Only an idle Windows gives up cached files and fragmented memory. While it installs
  updates, for example, the VM can take all of its memory.
- The figures come from `ZwQuerySystemInformation`. Microsoft doesn't document the fields used.
  The driver checks that they make sense and otherwise frees everything.
- Windows Update could offer another vendor's driver for this device. Ours names the exact
  device and ranks itself higher, but this is untested.

The idea of holding reported pages comes from the description of a
[proposal for virtio-win](https://github.com/virtio-win/kvm-guest-drivers-windows/pull/1657).
No code was taken from it.

## Moonlight, 2026-12-26

`selene stream` shows the VM in the stock Moonlight app. [stream/README.md](../stream/README.md)
explains the parts. Two designs were built and measured in the same Windows:

| | What it is | Outcome |
|---|---|---|
| Chosen | A server of ours: FreeRDP as a library, GStreamer on the host's GPU, QEMU's D-Bus for sound | 55 fps, 70 ms from key to picture |
| Rejected | Stock Sunshine beside a hidden KWin desktop that shows only the VM | 51 fps, 92 ms, and a second desktop to run |

The finished server against `play`, at 1920x1080 on a hidden screen with 240 Hz. Medians of three
runs of 15 s, taken in turn, at a power limit of about 50 W:

| | `selene stream` | `selene play` |
|---|---|---|
| Third-person shooter demo, Direct3D 12 | 58.4 fps, 58 ms from key to picture | 62.3 fps, 44 ms |
| AFTERFALL, Direct3D 11 | 57.7 fps, 66 ms | 58.7 fps, 51 ms |
| Windows desktop | 59.7 fps, 38 ms | 65.2 fps, 18 ms |

`stream` never shows more than the 60 pictures a second that Moonlight asked for. These runs used
H.264. Moonlight takes H.265 by itself if it can, and that was as fast: in turn on a busy PC, 45 fps
and 81 ms against 45 fps and 77 ms.

- **The same session as `play`.** The stream follows the rules for the two Windows sessions, and
  holds the same lock. Python decides, and the server only works.
- **Local only.** The server binds 127.0.0.1, doesn't announce itself, and accepts a PIN only
  while `selene stream` pairs its own Moonlight. Other users of the PC could see that PIN in
  the list of processes for a moment. So each PIN works once, and a client that isn't the user's
  Moonlight is removed. Before other devices may connect, somebody has to review the
  library's handling of what strangers send, encryption, and how a device is approved.
- **Sound needs a choice when Windows starts.** QEMU can't change where a sound card plays. `stream`
  starts the VM so that QEMU hands the sound to a listener. `play` and single windows then run
  `selene-stream --speakers` to hear it. If Windows was started in the usual way, QEMU plays
  the sound itself, and the stream is silent.
- **QEMU's sound connection can freeze the VM.** QEMU's main thread waits, without a limit, for our
  side of a new listener. `stream/src/guard.rs` limits that from a second process. Stopped (SIGSTOP) at the worst
  moment, our program held QEMU up for 2 s. Without the guard, QEMU stood still until the program was killed.
- **SSH into Windows can go silent.** With a connection open for longer, sshd 10.4 (preview) sometimes
  slept through every new one, in `w32_select` of its main process, for 17 minutes in one case. It
  woke up the moment the old connection was closed. So nothing keeps one open now.
- **Remote Desktop can send mouse movement.** Windows gave it to programs as raw input with the flag
  `MOUSE_VIRTUAL_DESKTOP` set as well. Godot accepts only movement without other flags.

## Windows without test mode, 2026-12-28

New VMs run with Secure Boot on and test signing off. Windows 11 24H2 and later can load drivers signed
with a private key since build 26100.8328 or 26200.8328, April 2026. Microsoft calls this
[custom kernel signers](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/app-control-for-business/design/custom-kernel-signers).

```text
KEK, in the VM's firmware  →  signs the policy, on the EFI partition  →  names the driver certificate  →  signs selene.sys
```

### How setup does it

1. `setup/signing.py` makes three RSA keys for the VM on Linux: PK, KEK and the driver's. It writes the
   firmware's variables itself: our PK and KEK beside Microsoft's KEKs, db and dbx. QEMU runs the
   firmware in SMM with `cfi.pflash01.secure=on`, so Windows can't replace those keys.
2. It takes the prepared policy, `setup/signing/policy.bin`, replaces two hashes and signs it with the KEK.
   So no Windows is needed to make a VM's policy.
3. The first start is Windows PE. `setup/guest/windows-pe.cmd` applies the image, adds KB5083631 if the ISO is older,
   copies the policy to `EFI\Microsoft\Boot\CiPolicies\Active`, switches memory integrity off and turns the VM off.
4. Windows then starts for the first time and finds the policy.
5. `install-drivers.ps1` signs the drivers with the VM's own certificate. `selene update-drivers` does the same later,
   and Windows needs no reset, because the certificate stays the same.

The field `signing` in `config.json` is `own` for such a VM. Without it, a VM is an older one in test mode,
and nothing changes for it: neither its QEMU options nor how its drivers are signed.

### Decisions

- **Windows PE applies the image, not Windows Setup.** The update and the policy have to be on the disk before the first
  start, and Setup has no step for the policy.
- **The policy covers the kernel only.** It is the kernel part of Windows' `DefaultWindows_Enforced.xml`, without the roots for
  Insider builds and Microsoft's 2010 test root. Programs aren't restricted.
- **The driver key goes to Windows for a moment.** Making catalogs needs Windows, and signing there uses only what Windows
  ships with. It travels locked with a password that is used once, and Windows deletes it after signing.
- **Existing VMs aren't converted.** Windows only turns this on when it is installed. A policy added later did nothing.

### What we learned

- **A small USB disk tells what Windows PE does.** Windows PE has no driver for the serial port. It writes to a
  FAT disk of 8 MB, and the host looks for text in that file while Windows PE runs. DISM's percentages arrive too.
- **Drivers with Microsoft's attestation signature load.** They carry the same basic usage in their certificate as
  certified ones. Tested: WinFsp 2.2, Dokany 2.3.1, tap-windows6 9.27 and ovpn-dco 2.8.15 (attested), and Wintun 0.14.1
  and WireGuardNT 1.1 ("extended verification").
- **Old cross-signed drivers are refused**, like WinPcap 4.1.3. Windows' own driver policy refuses it too. To allow one, add a rule
  with its certificate or its hash to `policy.xml`, raise `VersionEx`, sign the policy with that VM's KEK and install it with
  `CiTool --update-policy`. We don't: each such rule also lets that driver's known holes in.
- **Memory integrity must be off.** With it on, Windows refused both drivers in most tries. In one they loaded, and the
  compute test then read wrong data from shared memory. The cause of either is open. Setup switches it off, and
  `selene check` reports it.
- **A name lookup failed for some minutes** after one first start. `first-logon.ps1` now waits for it.

### Not solved

- A policy with another version or other rules for VMs that exist already. It would need `CiTool`, and the KEK that is in their folder.
- **Reading a file from the disk straight into GPU memory fails** in every VM that setup makes, also older ones.
  `stress12.exe` shows it: QEMU says "aio failed: Bad address". Setup opens the disk with `cache=none`, and Linux can't
  read past its cache into memory that belongs to a GPU. With QEMU's default cache, as in `scripts/vm/run.sh`, the test passes.
- What Windows does when the certificates expire, in 20 years.
- A later yearly version of Windows (25H2 to 26H2) in such a VM is untested.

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
