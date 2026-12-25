# Selene design

Two designs were drafted independently and then merged. This records the
decision and what would overturn it. Items marked *unproven* are assumptions.

## Decision

A WDDM miniport on a virtio-gpu PCI device, with Mesa's Venus Vulkan driver in
user mode and stock QEMU and virglrenderer on the host. Render-only first, with
a separate basic display; then one display output and Direct3D.

Before that, a small KMDF **probe** driver tests the transport. It is a test
fixture and will not grow a Vulkan driver. It shares `src/common` with the
real driver.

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
   driver passed on Windows 11 25H2. *Unproven: hardware queues.*
4. **Scheduling.** See below.
5. **Vulkan.** `vulkaninfo`, compute readback, then `vkcube`, with host GPU time
   attributed to the VM's render process.

## Known design problem: work that bypasses the scheduler

Venus commands go through a ring in shared memory that the host polls. A
process can therefore start GPU work before the guest kernel sees it, so
Windows cannot reliably schedule, preempt or account for that work.

Acceptable for the first milestone; **not** for desktop use. Options to test
at gate 4: the kernel driver publishes the ring tail only when Windows
schedules the work, or an upstream-suitable admission check on the host.
Selene must never report a fence as complete to hide a timeout.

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

## Gate 3 status: WDDM load (in progress)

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
- The scheduler creates one system process, two system devices and a paging
  context on node 0 (flags `SystemContext | VirtualAddressing`). Declining
  that context alone reproduces "Paging context 0 creation failed". Windows
  then polls node and adapter performance data (queries 24 and 25).

Only system objects have driver handles. Hardware queues, GPU work and fence
completion remain unimplemented, so Gate 3 is still open.

## Building Windows drivers with lld: lessons

Each of these cost a failed load. `scripts/check-image.sh` catches the first two.

- lld marks images terminal-server-aware by default. Windows then refuses the
  driver with `STATUS_CONFLICTING_ADDRESSES`. Pass `/tsaware:no`.
- The 28000 WDK libraries contain "function override" objects. lld turns them
  into sections with no access flags, which can bugcheck Windows during load
  (0x1A, subtype 0x101b). `src/common/krt.c` replaces them.
- clang lowers `__stosb` to `memset`, so a `memset` built on it calls itself.
- KMDF rejects a security descriptor on an unnamed device.
