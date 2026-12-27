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
  <a href="#try-it"><strong>Try it</strong></a> ·
  <a href="#status">Status</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#build">Build</a> ·
  <a href="#test-vm">Test VM</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="docs/design.md">Design</a>
</p>

> [!IMPORTANT]
> **Selene is an early prototype.** One command sets up a Windows VM, and the few
> DirectX 11 and 12 games tried so far run on the host's GPU. The Windows desktop
> doesn't use it yet, and it has only been tested on one computer.

<p align="center">
  <img src="docs/assets/wukong-d3d12.webp" width="800" alt="The camera gliding along a stream through a dark, mossy forest, with a counter showing about 70 frames per second">
</p>

<p align="center"><sub>The <a href="https://store.steampowered.com/app/3132990/">Black Myth: Wukong Benchmark Tool</a> (DirectX 12, Unreal Engine 5) in a Windows 11 VM, drawn by the Linux host's Radeon 8060S and recorded from a <code>selene play</code> session at real speed. The recording shows 25 frames a second. Game pictures © Game Science.</sub></p>

## What it is

Selene is a graphics driver for Windows 11 virtual machines running on Linux.
The goal is a fast Windows desktop and DirectX games in a VM, drawn by the same
GPU your Linux desktop is using.

- **The GPU stays shared.** No passthrough, no second graphics card.
- **Stock host software.** So far it needs no patches to QEMU or virglrenderer.
- **Built from Linux.** The Windows display driver is written in Rust and links with lld, with no Windows build machine.
- **Its own implementation.** Inspired by [Helios](https://github.com/winboat-org/helios), with none of its code. See [Clean room](#clean-room).

## Try it

You need a Linux PC with KVM, a Vulkan-capable GPU, about 40 GB of free disk space
(54 GB with an ISO from before May 2026) and your own Windows 11 ISO. [The setup guide](setup/README.md#what-you-need) lists
the packages.

```sh
git clone https://github.com/alimohammed1624/selene && cd selene
setup/selene install    # adds "selene" to your terminal and application menu
selene                  # opens the window, which sets up Windows with you
```

Setting up Windows took about @MINUTES@ minutes on our test PC, without downloads. The window needs GTK 4.14
and libadwaita 1.5. It is downloaded (1 MB), or you can
[build it yourself](client/README.md#build).

Without the window, `setup/selene create --iso ~/Downloads/Win11.iso` and
`setup/selene play` do the same in a terminal. [The setup guide](setup/README.md)
has all commands.

### Open Windows programs from Linux

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="client/assets/client-dark.png">
    <img src="client/assets/client-light.png" width="760" alt="The Selene window with a search field and the icons of games and programs that are installed in Windows">
  </picture>
</p>

- **Programs open in their own windows** on your Linux desktop, several at once,
  with sound and a shared clipboard. Selene starts Windows when it is off.
- **64-bit programs with DirectX 11 or 12 can use your GPU.** Right-click one and choose
  **Use Your GPU**. Selene shows whether it really does. A few programs don't work with it.
- **Games open for playing**, with your GPU and gamepad. Selene finds your Steam
  games and prepares DirectX ones after telling you.
- **Or play in [Moonlight](https://moonlight-stream.org).** One button, or `selene stream`,
  opens Windows in the Moonlight app on the same computer, already paired. See
  [the setup guide](setup/README.md#play-in-moonlight).
- **Everyday things are in it too:** settings, driver updates and a check for problems.

<p align="center">
  <img src="client/assets/windows-apps.png" width="800" alt="Notepad, Calculator and File Explorer from Windows in their own windows beside each other on a Linux desktop">
</p>

<p align="center">
  <img src="docs/assets/moonlight.webp" width="800" alt="Moonlight's window, titled Windows (Selene), with a robot in a large orange-lit space station">
</p>

<p align="center"><sub>A DirectX 12 game from the VM in the Moonlight app. <a href="https://github.com/godotengine/tps-demo">Third Person Shooter Demo</a> by Juan Linietsky, Fernando Miguel Calabró and contributors, <a href="https://creativecommons.org/licenses/by/3.0/">CC BY 3.0</a>.</sub></p>

> [!WARNING]
> Don't run untrusted programs in the VM: they can send commands straight to
> graphics code on your host.

## Status

| Piece | State |
| --- | --- |
| Sharing the GPU with a VM | ✅ A Linux guest sees the host's GPU through Venus |
| Building Windows drivers on Linux | ✅ They load in Windows 11 25H2 |
| Shared memory between Windows and the host | ✅ 12,000 checked round trips, using a separate test driver |
| Windows display driver | ✅ Accepted as a WDDM 2.9 adapter with no display outputs, and passes Vulkan work to the host |
| Sending work through Windows' GPU queues | ✅ Commands complete in order, and Windows recovers when the host stops answering |
| Vulkan in Windows | ✅ `vulkaninfo` lists the host's GPU, 1,000 compute runs give exact results, and vkcube draws in a window |
| DirectX 12 | ✅ Feature level 12_2 and shader model 6.8 through vkd3d-proton. A game ran for 15 minutes at 2560x1440 and 61 frames per second, and an Unreal Engine 5.8 game starts and plays |
| DirectX 11 | ✅ The same Unreal Engine game and a Unity 6 game draw through DXVK |
| A large commercial game | ✅ The Black Myth: Wukong benchmark, with its copy protection untouched, reaches [89% of its speed on Linux](#speed) |
| A window for opening programs | ✅ Windows programs in their own windows on KDE Plasma's window manager, and Steam games. See [what was tested](setup/README.md#known-limits) |
| Giving unused memory back | ✅ An idle 16 GB VM takes about 4 GB instead of 16, and programs get the rest back when they need it, more slowly if Linux itself is short of memory. See [the measurements](setup/README.md#memory) |
| Windows without test mode | ✅ New VMs run with Secure Boot on. [How it works and what it means](setup/README.md#windows-without-test-mode) |
| One-command setup with remote access | ✅ Remote Desktop, sound, clipboard and a virtual gamepad. See the [setup guide](setup/README.md) |
| Playing in the Moonlight app | ✅ On the same computer only, with sound, mouse and up to four gamepads. [How it compares](setup/README.md#play-in-moonlight) |
| 32-bit games, DirectX 9 | Untested |
| The Windows desktop | Planned |

Tested on one machine: an AMD Radeon 8060S with Mesa 26.3, QEMU 11.2 and
virglrenderer 1.3. NVIDIA and Intel are untested.

### Speed

Black Myth: Wukong Benchmark Tool at 1920x1080, DirectX 12, High preset, FSR at
100 with frame generation, no ray tracing. Same PC, with a power limit of about 120 W:

| | Average | Slowest 5% | Minimum |
| --- | --- | --- | --- |
| Linux, through Proton | 81 fps | 70 fps | 45 fps |
| Windows VM with Selene | 72 fps | 65 fps | 12 fps |

One run each. The VM had 8 virtual CPUs and 16 GB of memory, and froze briefly
twice. The frame rates include generated frames.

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
    <td colspan="2" align="center"><img src="docs/assets/shooter-d3d12.webp" width="800" alt="A white robot walking and looking around on a walkway in a large orange-lit space station"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub>DirectX 12 at 2560x1440, played with keyboard and mouse. <a href="https://github.com/godotengine/tps-demo">Third Person Shooter Demo</a> by Juan Linietsky, Fernando Miguel Calabró and contributors, <a href="https://creativecommons.org/licenses/by/3.0/">CC BY 3.0</a>, scaled down.</sub></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/assets/afterfall-d3d11.webp" width="800" alt="A survivor with a backpack at a camp in a meadow, with trees and houses behind"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub><a href="https://github.com/Ale-Newport/AfterFall">AFTERFALL</a> (MIT licence), DirectX 11 in the same VM on the same GPU.</sub></td>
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
               game  →  DXVK or vkd3d-proton (DirectX to Vulkan)
                                    ↓
Windows VM              Mesa Venus (Vulkan)  →  Selene display driver
                                                        │
                                                 virtio-gpu device
                                                        │
Linux host     GPU  ←  host Vulkan driver  ←  QEMU + virglrenderer
```

Windows draws the desktop itself with a basic display adapter. A program's
finished frames are copied into its window by the CPU, at most once per refresh
of the desktop.

For DirectX, [DXVK](https://github.com/doitsujin/dxvk) and
[vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton) go beside a
game's program file. `setup/selene game`, or [a small script](d3d/README.md) in
Windows, puts them there and can undo it. No Windows file is changed.

| Path | What's in it |
| --- | --- |
| `src/kmd` | The Windows display driver, in Rust |
| `src/memory` | The driver that gives memory Windows doesn't use back to Linux, in Rust |
| `src/core` | The parts of the drivers that make no Windows calls, in Rust, tested on Linux |
| `src/probe` | An older test driver that checks shared memory alone, and its test program, in C |
| `include` | The interface shared by the display driver and the Vulkan driver |
| `mesa` | [Patches](mesa/README.md) for building Mesa's Vulkan driver for Windows |
| `d3d` | The script that prepares a game for DirectX, and a [patch](d3d/README.md) for vkd3d-proton |
| `src/common` | The small C runtime the drivers use |
| `src/driver-version` | The date and version of all drivers, as Windows shows them |
| `setup` | [One-command setup](setup/README.md) of a Windows VM for everyday use |
| `client` | [The Selene window](client/README.md), in Rust with GTK 4 |
| `stream` | [The program](stream/README.md) that shows Windows in Moonlight, in Rust |
| `scripts` | Builds and Linux-side tests |
| `scripts/vm` | Creates, runs and tests the Windows VM |
| `tools` | Small Windows programs for checking the driver, in Rust |
| `tests/d3d` | DirectX 12 test programs that check their own results, in C++ |

## Build

`setup/selene` downloads ready-built drivers, so you only need this to change them.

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
| `scripts/build-memory.sh` | Builds the driver that gives unused memory back |
| `scripts/build-mesa.sh` | Downloads, patches and builds the Vulkan driver (also needs git, meson, ninja and Python with mako) |
| `scripts/build-vulkan-tools.sh` | Downloads and builds Khronos' Vulkan loader, `vulkaninfo` and vkcube for Windows, and our compute test (also needs git and CMake) |
| `scripts/build-d3d.sh` | Downloads DXVK, builds vkd3d-proton and the DirectX tests (run it after `build-vulkan-tools.sh`; also needs meson, ninja and glslang) |
| `scripts/build-probe.sh` | Builds the shared-memory test driver and its test program |
| `scripts/build-smoke.sh` | Builds a tiny driver, to check the toolchain |
| `scripts/test-unit.sh` | Runs the Linux-side unit tests |
| `scripts/clippy.sh` | Lints the Rust code |
| `client/build.sh` | Builds the Selene window (needs GTK 4 and libadwaita, but not the Windows kit) |
| `stream/build.sh` | Builds the program for Moonlight (needs FreeRDP, GStreamer and Opus, but not the Windows kit) |
| `setup/bundle.sh` | Collects the finished builds, so that `setup/selene` installs them instead of the download |

## Test VM

This separate VM is for working on the drivers. Its tests throw its contents away.
The warning [above](#try-it) applies to it too, and it runs in test mode without Secure Boot.

You need QEMU, xorriso, OVMF, access to `/dev/kvm` and your own Windows 11 ISO.
The VM uses 12 GB of memory (`MEMORY=16G` changes that), 8 virtual CPUs and up to 80 GB of disk. The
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
| `scripts/vm/test-games.sh` | Runs the DirectX tests and plays a DirectX 12 and a DirectX 11 game; needs `build-d3d.sh` and downloads 460 MB of games |
| `scripts/vm/test-recovery.sh` | Tries invalid calls, a host that stops answering, and disabling the adapter; run it after `test-vulkan.sh` |
| `scripts/vm/verifier.sh on` | Turns on Windows' Driver Verifier for both drivers, until the VM is restored |
| `scripts/vm/test-memory.sh` | Checks that unused memory goes back to Linux, that a program gets it again at once, and that the memory driver can be stopped and replaced. Needs `build-memory.sh` |
| `scripts/vm/test-hwqueue.sh` | Tests the GPU queues; run it after `test-kmd.sh` |
| `scripts/vm/test-probe.sh` | Runs the shared-memory test |
| `scripts/vm/ssh.sh 'COMMAND'` | Runs a PowerShell command in the VM |
| `scripts/vm/get-dump.sh` | Fetches and summarises the latest Windows crash dump |
| `GPU=1 scripts/vm/run.sh` | Boots the VM with the virtual GPU attached. `RESOLUTION=2560x1440` sets its screen size, and `SCRATCH=1` throws all changes away at the next start |

`test-kmd.sh`, `test-vulkan.sh`, `test-games.sh`, `test-memory.sh` and `test-probe.sh` **discard everything changed in the VM** since the `ready` snapshot.
Set `KEEP=1` to reuse the running VM instead.

## Roadmap

1. **The desktop:** a display output and accelerated Windows.
2. **More hardware and games:** NVIDIA and Intel GPUs, 32-bit games, and other Linux distributions.
3. **Moonlight on other devices**, after a security review. Today only the computer that runs the VM can connect.

The [design notes](docs/design.md) cover the tests each step must pass.

## Known limits

- **Windows can't fully control GPU work yet.** With Venus, a program can start work before Windows schedules it. That is fine for a demo, but must be solved before Selene can run the desktop.
- **Windows shows at most 64 frames a second**, and fewer in a large window, because it draws its desktop on the CPU. Games themselves can run faster.
- **Games that draw a great many objects reach a limit early.** One host thread handles all of a game's drawing commands.
- **The first start of a game can stutter or freeze for seconds**, until its shaders have been compiled once.
- **A game must be prepared once**, and again if an update replaces the files.
- **A program may hang or crash if the GPU is reset or disabled.** Windows and other programs carry on.
- **The Wukong benchmark's results chart has a white background.** It is see-through on Linux. We don't know the cause yet.
- **Windows' Task Manager shows memory that was given back as in use.** See [Memory](setup/README.md#memory).
- **Microsoft hasn't signed the drivers.** Each new VM signs them with a key of its own, so they can't be installed in any other Windows without test mode. VMs from before stay in test mode.
- **Very old drivers don't load** in new VMs. See [Windows without test mode](setup/README.md#windows-without-test-mode).
- **Memory integrity must stay off in Windows.** With it, compute results were wrong. We don't know the cause yet.
- **Games with anti-cheat may refuse to run**, because of the VM.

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
