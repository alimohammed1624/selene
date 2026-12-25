<h1 align="center">Selene</h1>

<p align="center">Your Linux GPU inside a Windows VM, without giving the GPU away.</p>

<p align="center">
  <img alt="Status: early prototype" src="https://img.shields.io/badge/status-early%20prototype-orange?style=flat-square">
  <img alt="Host: Linux with KVM" src="https://img.shields.io/badge/host-Linux%20%2F%20KVM-informational?style=flat-square">
  <img alt="Guest: Windows 11" src="https://img.shields.io/badge/guest-Windows%2011-0078d4?style=flat-square">
  <img alt="Driver written in Rust" src="https://img.shields.io/badge/driver-Rust-b7410e?style=flat-square">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-green?style=flat-square"></a>
</p>

<p align="center">
  <a href="#status"><strong>Status</strong></a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#build">Build</a> ·
  <a href="#test-vm">Test VM</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="docs/design.md">Design</a>
</p>

> [!IMPORTANT]
> **Selene isn't ready for everyday use.** Small Vulkan programs run on the
> host's GPU. DirectX, games and the Windows desktop don't use it yet, and there
> is no installer.

<p align="center">
  <img src="docs/assets/vkcube-in-windows.webp" width="500" alt="The vkcube demo in a window on the Windows desktop, a grey cube with LunarG logos turning quickly">
</p>

<p align="center"><sub>vkcube in a Windows 11 VM, drawn by the Linux host's Radeon 8060S. Real speed: it draws thousands of frames a second, and the recording catches about 43 of them, so the motion looks jumpy.</sub></p>

## What it is

Selene is a graphics driver for Windows 11 virtual machines running on Linux.
The goal is a fast Windows desktop and DirectX games in a VM, drawn by the same
GPU your Linux desktop is using.

- **The GPU stays shared.** No passthrough, no second graphics card.
- **Stock host software.** So far it needs no patches to QEMU or virglrenderer.
- **Built from Linux.** The Windows display driver is written in Rust and links with lld, with no Windows build machine.
- **Its own implementation.** Inspired by [Helios](https://github.com/winboat-org/helios), with none of its code. See [Clean room](#clean-room).

## Status

| Piece | State |
| --- | --- |
| Sharing the GPU with a VM | ✅ A Linux guest sees the host's GPU through Venus |
| Building Windows drivers on Linux | ✅ They load in Windows 11 25H2 |
| Shared memory between Windows and the host | ✅ 12,000 checked round trips, using a separate test driver |
| Windows display driver | ✅ Accepted as a WDDM 2.9 adapter with no display outputs, and passes Vulkan work to the host |
| Sending work through Windows' GPU queues | ✅ Commands complete in order, and Windows recovers when the host stops answering |
| Vulkan in Windows | ✅ `vulkaninfo` lists the host's GPU, 1,000 compute runs give exact results, and vkcube draws in a window |
| Larger Vulkan programs | Untested |
| DirectX, games and the Windows desktop | Planned |
| One-command setup with remote access | Planned |

Tested on one machine: an AMD Radeon 8060S with Mesa 26.3, QEMU 11.2 and
virglrenderer 1.3. NVIDIA and Intel are untested.

<table>
  <tr>
    <td width="66%"><img src="docs/assets/vulkaninfo-in-windows.png" alt="A Windows console showing vulkaninfo with the device name Virtio-GPU Venus (AMD Radeon 8060S Graphics (RADV STRIX_HALO))"></td>
    <td><img src="docs/assets/windows-device-status.png" alt="The Windows properties dialog of Selene Virtual GPU, saying that this device is working properly"></td>
  </tr>
  <tr>
    <td><sub><code>vulkaninfo</code> in the VM names the host's Radeon 8060S.</sub></td>
    <td><sub>Windows 11 with Selene's driver on the virtual GPU.</sub></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/assets/vkcube-in-windows.png" width="560" alt="One frame of vkcube in a window on the Windows 11 desktop"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub>One frame of vkcube on the Windows desktop, drawn by the same Radeon 8060S.</sub></td>
  </tr>
</table>

## How it works

Programs in the VM talk to a Vulkan driver, which sends their commands to the
host instead of to a real graphics card. The host runs them on its own GPU.

```text
Windows VM     app  →  Mesa Venus (Vulkan)  →  Selene display driver
                                                        │
                                                 virtio-gpu device
                                                        │
Linux host     GPU  ←  host Vulkan driver  ←  QEMU + virglrenderer
```

Windows draws the desktop itself with a basic display adapter. A Vulkan
program's finished frames are copied into its window by the CPU.

DirectX is planned on top of the same path, using
[DXVK](https://github.com/doitsujin/dxvk) and
[vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton).

| Path | What's in it |
| --- | --- |
| `src/kmd` | The Windows display driver, in Rust |
| `src/core` | The parts of the driver that make no Windows calls, in Rust, tested on Linux |
| `src/probe` | An older test driver that checks shared memory alone, and its test program, in C |
| `include` | The interface shared by the display driver and the Vulkan driver |
| `mesa` | [Patches](mesa/README.md) for building Mesa's Vulkan driver for Windows |
| `src/common` | The small C runtime both drivers use |
| `scripts` | Builds and Linux-side tests |
| `scripts/vm` | Creates, runs and tests the Windows VM |
| `tools` | Small Windows programs for checking the driver, in Rust |

## Build

You need x86_64 Linux with clang, lld, llvm, curl, 7-Zip and
[rustup](https://rustup.rs). Everything else goes into `.toolchain` and `build`,
which Git ignores.

```sh
git clone https://github.com/alimohammed1624/selene && cd selene
```

<details>
<summary><strong>Fetch the Windows driver kit and compiler</strong></summary>

<br>

This downloads Microsoft's WDK and SDK from NuGet, and
[llvm-mingw](https://github.com/mstorsjo/llvm-mingw) for the test programs.
Microsoft's licence terms apply to the kit, and it isn't redistributed here.

```sh
v=10.0.28000.3231
mkdir -p .toolchain/pkg .toolchain/llvm-mingw
for p in microsoft.windows.wdk.x64 microsoft.windows.sdk.cpp microsoft.windows.sdk.cpp.x64; do
  curl -fL -o ".toolchain/pkg/$p.nupkg" "https://api.nuget.org/v3-flatcontainer/$p/$v/$p.$v.nupkg"
  7z x -y -o".toolchain/kit/$p" ".toolchain/pkg/$p.nupkg"
done
curl -fL https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz |
  tar -xJ -C .toolchain/llvm-mingw --strip-components=1
```

</details>

<details>
<summary><strong>Fetch Rust</strong></summary>

<br>

This installs a pinned Rust and
[bindgen](https://github.com/rust-lang/rust-bindgen) for this project only. Your
own Rust setup isn't used or changed.

```sh
export RUSTUP_HOME=$PWD/.toolchain/rustup CARGO_HOME=$PWD/.toolchain/cargo
rustup toolchain install 1.99.1 --no-self-update --profile minimal --component clippy,rustfmt \
  --target x86_64-pc-windows-msvc,x86_64-pc-windows-gnullvm
rustup run 1.99.1 cargo install bindgen-cli --version 0.73.2 --locked --root .toolchain/bindgen
unset RUSTUP_HOME CARGO_HOME
```

</details>

| Command | What it does |
| --- | --- |
| `scripts/build-kmd.sh` | Builds the display driver and its tools |
| `scripts/build-mesa.sh` | Downloads, patches and builds the Vulkan driver (also needs git, meson, ninja and Python with mako) |
| `scripts/build-vulkan-tools.sh` | Downloads and builds Khronos' Vulkan loader, `vulkaninfo` and vkcube for Windows, and our compute test (also needs git and CMake) |
| `scripts/build-probe.sh` | Builds the shared-memory test driver and its test program |
| `scripts/build-smoke.sh` | Builds a tiny driver, to check the toolchain |
| `scripts/test-unit.sh` | Runs the Linux-side unit tests |
| `scripts/clippy.sh` | Lints the Rust code |

## Test VM

> [!WARNING]
> The VM allows test-signed drivers and runs without Secure Boot. Use it only
> for testing, and don't run untrusted programs in it: they can send commands
> straight to graphics code on your host.

You need QEMU, xorriso, OVMF, access to `/dev/kvm` and your own Windows 11 ISO.
The VM uses 12 GB of memory, 8 virtual CPUs and up to 80 GB of disk. The
scripts expect OVMF where Arch Linux puts it, in `/usr/share/edk2/x64`.

```sh
export SELENE_VM=/path/to/new/vm
scripts/vm/create.sh /path/to/windows11.iso
INSTALL=1 scripts/vm/run.sh
scripts/vm/qmp.py "$SELENE_VM/qmp.sock" key ret   # repeat at the "press any key" prompt
```

Windows then installs by itself, accepting its licence terms for you, and sets
up SSH on `127.0.0.1:52222`.

<details>
<summary><strong>Save the snapshot the tests start from</strong></summary>

<br>

The driver tests restore a disk snapshot named `ready`, so a crash can't break
the VM. Create it once SSH works:

```sh
kit=.toolchain/kit
scripts/vm/ssh.sh 'bcdedit /set "{current}" recoveryenabled No; mkdir -Force C:\selene'
scripts/vm/ssh.sh --put \
  $kit/microsoft.windows.wdk.x64/c/bin/10.0.28000.0/x86/{Inf2Cat.exe,*.dll,*.xml} \
  $kit/microsoft.windows.sdk.cpp/c/bin/10.0.28000.0/x64/signtool.exe
scripts/vm/ssh.sh 'Stop-Computer -Force'
# wait for the VM to shut down, then:
qemu-img snapshot -c ready "$SELENE_VM/disk.qcow2"
```

</details>

The driver package includes the Vulkan driver, so run both `build-kmd.sh` and
`build-mesa.sh` before these tests, and `build-vulkan-tools.sh` for the Vulkan ones.

| Command | What it does |
| --- | --- |
| `scripts/vm/test-kmd.sh` | Installs the display driver and checks that Windows lists the adapter |
| `scripts/vm/test-vulkan.sh` | Runs `vulkaninfo`, the compute test and vkcube, checks the host's GPU time, and kills programs in the middle of their work |
| `scripts/vm/test-recovery.sh` | Tries invalid calls, a host that stops answering, and disabling the adapter; run it after `test-vulkan.sh` |
| `scripts/vm/verifier.sh on` | Turns on Windows' Driver Verifier for the driver, until the VM is restored |
| `scripts/vm/test-hwqueue.sh` | Tests the GPU queues; run it after `test-kmd.sh` |
| `scripts/vm/test-probe.sh` | Runs the shared-memory test |
| `scripts/vm/ssh.sh 'COMMAND'` | Runs a PowerShell command in the VM |
| `scripts/vm/get-dump.sh` | Fetches and summarises the latest Windows crash dump |
| `GPU=1 scripts/vm/run.sh` | Boots the VM with the virtual GPU attached |

`test-kmd.sh`, `test-vulkan.sh` and `test-probe.sh` **discard everything changed in the VM** since the `ready` snapshot.
Set `KEEP=1` to reuse the running VM instead.

## Roadmap

1. **DirectX and the desktop:** a display output, Direct3D and accelerated Windows.
2. **Works out of the box:** one command turns your Windows ISO into a VM with the drivers and RDP ready. [Sunshine](https://github.com/LizardByte/Sunshine) streaming comes later, as an option.

The [design notes](docs/design.md) cover the tests each step must pass.

## Known limits

- **Windows can't fully control GPU work yet.** With Venus, a program can start work before Windows schedules it. That is fine for a demo, but must be solved before Selene can run the desktop.
- **Showing frames costs CPU time.** Each one is copied into its window, and nothing waits for the display's refresh.
- **A program may hang or crash if the GPU is reset or disabled.** Windows and other programs carry on.
- **Drivers are test-signed.** Until Microsoft signs them, Windows needs test mode on and Secure Boot off.
- **Games with anti-cheat may refuse to run**, because of the VM or test mode.

## Clean room

Selene contains no Helios or WinBoat code. If you contribute, don't read or copy
source from Helios, or from other Windows virtio-gpu drivers whose licence is
missing or incompatible with MIT. Upstream Mesa, DXVK, vkd3d-proton, QEMU and
virglrenderer are fine to use, and keep their own licences.

## Docs

| Doc | What's in it |
| --- | --- |
| [docs/design.md](docs/design.md) | Decisions, how the driver is laid out, test results, open problems, and lessons from building Windows drivers with lld |

## License

[MIT](LICENSE)
