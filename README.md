# Selene

GPU acceleration for Windows guests on Linux/KVM hosts, without dedicating a
GPU to the VM.

**Status: groundwork only. There is no usable driver yet.**

| Piece | State |
|---|---|
| Venus on a stock QEMU 11.2 / virglrenderer 1.3 host | Works with a Linux guest on an AMD Radeon 8060S |
| Building Windows kernel drivers from Linux | Works; drivers load in Windows 11 25H2 |
| Transport probe (test driver) | Passes in Windows: 12,000 host round trips through shared memory |
| Windows display driver | Loads and starts initialising as a WDDM 2.9 render-only adapter; Windows then rejects it ("invalid parameter") |
| Vulkan, DirectX and desktop acceleration in Windows | Not started |
| One-command setup with RDP, then Sunshine | Planned |

See [docs/design.md](docs/design.md) for the plan and known problems.

## Clean-room policy

Selene is an independent implementation, inspired by the idea behind
[Helios](https://github.com/winboat-org/helios). It contains no Helios or
WinBoat code. Contributors must not consult or copy source from Helios or
other Windows virtio-gpu drivers whose licence is missing or incompatible
with MIT. Selene may build on upstream Mesa, DXVK, vkd3d-proton, QEMU and
virglrenderer, which keep their own licences.

## Building

Needs clang, lld, llvm and the Microsoft WDK/SDK NuGet packages
(10.0.28000.3231) unpacked in `.toolchain/kit/<package name>`. Microsoft's
licence terms apply to those packages; they are not redistributed here.

    scripts/build-smoke.sh   # Windows kernel driver build check
    scripts/build-probe.sh   # transport probe and its test (also needs llvm-mingw in .toolchain/llvm-mingw)
    scripts/build-kmd.sh     # display driver and adapter listing tool
    scripts/test-unit.sh     # Linux-side unit tests

## Test VM

    export SELENE_VM=/path/to/new/vm/dir
    scripts/vm/create.sh /path/to/windows11.iso
    INSTALL=1 scripts/vm/run.sh   # press a key at the CD prompt
    scripts/vm/run.sh             # later boots; GPU=1 adds the virtual GPU
    scripts/vm/test-kmd.sh        # same, for the display driver; KEEP=1 reuses the running VM
    scripts/vm/test-probe.sh      # needs a "ready" disk snapshot; discards later VM changes

The VM enables test signing and disables Secure Boot. Use it only for testing.
Creating it accepts the Windows licence terms on your behalf.
