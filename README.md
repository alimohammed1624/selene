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
> **Selene can't accelerate anything yet.** Windows accepts the driver as a
> graphics adapter, but it can't run GPU work. There is nothing to install for
> everyday use.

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
| Windows display driver | 🚧 Accepted as a WDDM 2.9 adapter with no display outputs; can't run GPU work |
| Sending work through Windows' GPU queues | ✅ 1,000 empty test commands complete in order, and Windows recovers from a stuck one |
| Vulkan driver for Windows | 🚧 Mesa Venus builds, and loads under wine; not run in Windows yet |
| Vulkan in Windows | 🚧 Next milestone: a spinning cube drawn by the host GPU |
| DirectX, games and the Windows desktop | Planned |
| One-command setup with remote access | Planned |

Tested on one machine: an AMD Radeon 8060S with Mesa 26.3, QEMU 11.2 and
virglrenderer 1.3. NVIDIA and Intel are untested.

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

This is the target. Today the pieces exist separately: the shared-memory code
runs in the test driver and isn't connected to the display driver yet.

DirectX is planned on top of the same path, using
[DXVK](https://github.com/doitsujin/dxvk) and
[vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton).

| Path | What's in it |
| --- | --- |
| `src/kmd` | The Windows display driver, in Rust |
| `src/core` | The parts of the driver that make no Windows calls, in Rust, tested on Linux |
| `src/probe` | The test driver that checks shared memory, and its test program, in C |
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

| Command | What it does |
| --- | --- |
| `scripts/vm/test-kmd.sh` | Installs the display driver and checks that Windows lists the adapter |
| `scripts/vm/test-hwqueue.sh` | Tests the GPU queues; run it after `test-kmd.sh` |
| `scripts/vm/test-probe.sh` | Runs the shared-memory test |
| `scripts/vm/ssh.sh 'COMMAND'` | Runs a PowerShell command in the VM |
| `scripts/vm/get-dump.sh` | Fetches and summarises the latest Windows crash dump |
| `GPU=1 scripts/vm/run.sh` | Boots the VM with the virtual GPU attached |

`test-kmd.sh` and `test-probe.sh` **discard everything changed in the VM** since the `ready` snapshot.
Set `KEEP=1` to reuse the running VM instead.

## Roadmap

1. **Vulkan:** list the host GPU in Windows, then draw the cube.
2. **DirectX and the desktop:** a display output, Direct3D and accelerated Windows.
3. **Works out of the box:** one command turns your Windows ISO into a VM with the drivers and RDP ready. [Sunshine](https://github.com/LizardByte/Sunshine) streaming comes later, as an option.

The [design notes](docs/design.md) cover the tests each step must pass.

## Known limits

- **Windows can't fully control GPU work yet.** With Venus, a program can start work before Windows schedules it. That is fine for a demo, but must be solved before Selene can run the desktop.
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
