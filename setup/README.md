# Selene setup

One command turns your Windows 11 ISO into a VM with Selene's GPU drivers,
Remote Desktop and gamepad support.

```sh
setup/selene create --iso ~/Downloads/Win11.iso
setup/selene connect      # the Windows desktop
setup/selene play         # the same for games, with your gamepad
```

<p align="center">
  <img src="assets/play.webp" width="760" alt="The Windows 11 desktop in a play session. A console names the Radeon 8060S and says that Secure Boot is on and test mode is off, and vkcube is running beside it">
</p>

> [!WARNING]
> Don't run programs you don't trust in the VM: they can send commands straight
> to graphics code on your host.

## What you need

- A 64-bit Linux PC with KVM, and a GPU with a working Vulkan driver.
- About 40 GB of free disk space, plus room for your games. With an ISO from before
  May 2026, setup needs 49 GB while it works.
- A Windows 11 ISO that contains **Pro**, version 24H2 or newer, from
  [Microsoft](https://www.microsoft.com/software-download/windows11), and your
  own licence. Setup doesn't activate Windows. A new ISO saves you
  [a download of 4.8 GB](#windows-without-test-mode).
- Python 3.9, QEMU 9.2 with its OpenGL, virtio-gpu, GTK and USB redirection
  parts, virglrenderer with Venus, OVMF with Secure Boot, OpenSSL, OpenSSH, xorriso and FreeRDP 3.

On Arch Linux:

```sh
sudo pacman -S --needed qemu-desktop edk2-ovmf virglrenderer vulkan-icd-loader openssl openssh libisoburn freerdp
```

`create` checks all of this first and lists everything that is missing. It
never uses sudo and changes nothing on your system outside the VM's directory.

## Create the VM

```sh
setup/selene create --iso ~/Downloads/Win11.iso
```

It asks once, then downloads [Selene's drivers](#drivers), installs Windows, signs and installs the drivers, sets up
remote access and checks that Windows trusts the drivers and can use your GPU. On our test PC this
took 15 to 20 minutes and 22 GB of disk, not counting the download of an update for an older ISO. A slow drive
or connection makes it longer.

If it is interrupted, run the same command again. A download continues where it stopped. An
unfinished Windows installation starts over, and if you moved the ISO, name it again with `--iso`; a finished one is kept, and setup continues with the
drivers.

| Option | Default | |
| --- | --- | --- |
| `--dir DIR` | `~/.local/share/selene/windows` | Where the VM lives. Selene remembers it for the other commands. They accept `--dir` too, so you can have several VMs |
| `--memory GB` | up to 24 | At most half of your memory. An idle VM [takes less](#memory) |
| `--cpus N` | up to 8 | At most half of your CPU threads |
| `--disk GB` | 256 | The largest size. The file only takes what Windows uses |
| `--games-dir DIR` | none | Adds drive G: for games, kept in this directory, for example on another SSD |
| `--resolution WxH` | 1920x1080 | Picture size for `play` |
| `--hostmem MB` | 16384 | GPU memory that programs can have mapped at once. It takes address space, not memory |
| `--update FILE` | none | The update KB5083631 for x64, if you have it already. It is only used for an older ISO |
| `--rdp-listen ADDRESS` | 127.0.0.1 | `0.0.0.0` lets other computers try to log in |

`selene settings` changes memory, CPUs, resolution and `--hostmem` later.

## Windows without test mode

Windows runs with **Secure Boot on and test mode off**. It loads Selene's drivers although Microsoft
didn't sign them, because they are signed with a key that belongs to your VM, and the VM's
firmware vouches for that key. Microsoft made this for companies with their own drivers and calls it
[custom kernel signers](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/app-control-for-business/design/custom-kernel-signers).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/check-dark.png">
    <img src="assets/check-light.png" width="620" alt="Check for Problems in the Selene window. It says that Windows trusts Selene's drivers, with Secure Boot on and without test mode">
  </picture>
</p>

- **Back the VM's folder up as a whole.** The keys are in `keys`. Windows can't use a copy
  of the disk with another VM's keys, and without `keys` you can't update the drivers.
- **Keep `keys` to yourself.** Setup makes the keys on your computer and never uploads them.
  To sign the drivers, Windows gets the driver key for a moment and deletes it. It never gets the other two.
- **An ISO from before May 2026 needs an update first.** Setup downloads it from Microsoft
  (4.8 GB, KB5083631), checks it, and adds it before Windows starts for the first time.
- **Other drivers work if Microsoft signed them**, as for nearly all current ones. We tried WinFsp, Dokany,
  Wintun, WireGuard and OpenVPN's two. **Drivers from before 2021 that only their maker signed don't
  load**, like the one in WinPcap 4.1.3. Take a newer version or a successor, like Npcap.
- **Leave memory integrity off** in Windows Security. With it, Windows refuses Selene's drivers, or
  programs get wrong results from your GPU. Setup switches it off, and `selene check` says so if it is on.
- **VMs that you made earlier stay in test mode** and work as before. Windows only accepts such a
  key when it is installed. To change over, make a new VM.

## Use it

**Most people need only [the Selene window](#open-programs-from-linux).** These commands
do the same in a terminal, and a few more things:

| Command | What it does |
| --- | --- |
| `open PROGRAM` | Opens a Windows program in its own window, or a game for playing |
| `apps` | Lists the programs in Windows. `--refresh` looks again |
| `add PATH`, `forget PROGRAM` | Puts a program on that list or takes it off. `--game` treats it as a game |
| `windows` | Shows the programs that are open in Windows again |
| `connect` | Opens the desktop with Remote Desktop, sound and clipboard |
| `play` | The same at the size set by `--resolution`, and with your gamepad |
| `stream` | The same in the [Moonlight](#play-in-moonlight) app. `stream PROGRAM` opens a program or game in it |
| `play --window` | Restarts Windows with its own screen in a window that captures the mouse |
| `install-steam` | Downloads Steam from Valve and installs it. You sign in yourself |
| `gpu PROGRAM` | Lets a program [use your GPU](#programs-with-your-gpu). `--status` shows whether it does, `--undo` puts its folder back |
| `game PATH` | The same for the folder of a game that isn't on the list |
| `browse FOLDER` | Lists the programs in a folder in Windows. `--running` lists those that are open |
| `check` | Looks for everything that can keep Selene from working |
| `start`, `stop`, `status` | What they say. `stop --force` cuts the power |
| `use DIR` | Makes this VM the one that all commands use without `--dir` |
| `install`, `uninstall` | Adds `selene` to `~/.local/bin` and your application menu, or removes it. It never replaces files that aren't its own |
| `update-drivers` | Installs the drivers again. After `git pull`, this installs newer ones if there are any |
| `remove` | Lists the VM's files and deletes them after asking. `--list` only lists them |

Without a desktop session, for example over SSH, `create`, `start` and `stop`
still work. For scripts, every command accepts `--json`.

`stop` first closes the open programs. If one asks about unsaved work, Windows
keeps running and `stop` names the program.

## Open programs from Linux

`selene` without a command opens [the Selene window](../client/README.md).
Search for a program and press Enter. If you made your VM before this window existed,
choose **I Already Have a VM**.

| You want to | In the window |
| --- | --- |
| Pin a program, open it on the Windows desktop, or let it use your GPU | Right-click it, or press Shift+F10 |
| Add a program that isn't listed | Menu, **Add a Program**: look through Windows' folders, pick one that is open there, or type its path |
| Start Windows, shut it down, or see how much memory it takes | The button with the moon |
| Turn the view with the mouse in a game | **Play in Moonlight**, or **Captured mouse** in the settings |
| Change memory, processors and picture size, or use the whole screen | Menu, **Settings** |
| Find out why something doesn't work | **Settings**, **Problems**, **Check** |
| Update the drivers, choose another VM, or delete this one | **Settings** |

- **The first program takes about half a minute** if Windows is off. The next ones
  open in 2 to 3 seconds.
- **Programs in their own windows and the Windows desktop don't mix.** Windows shows
  one or the other. While you play or use the desktop, your other programs keep
  running, and their windows come back when you close it. A program you open
  meanwhile appears on that desktop.
- **Closing the Selene window closes nothing in Windows.** Shut Windows down from the
  button with the moon.
- **Windows' question about administrator rights fills the screen** until you
  answer it.

### Programs with your GPU

Windows programs draw with the processor unless they are set up for your graphics card.
Right-click one and choose **Use Your GPU**, or run `selene gpu PROGRAM`. This adds
[DXVK](https://github.com/doitsujin/dxvk) and
[vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton) to the program's folder
in Windows. Choose it again to undo it.

- **It works for 64-bit programs that use DirectX 11 or 12.** Selene says so when a
  program has 32 bits, shows no sign of DirectX 11 or 12, or lies in a folder that can't be
  changed or that other programs share. It then adds nothing.
- **Programs that also draw with Direct2D may not open any more**, like Paint.NET 5.2. Selene
  warns before it adds the files, and offers to remove them when a program closes at once.
- **Windows' own programs and Store apps** don't offer it. Windows protects their folders.
- **The mark on the program tells what was measured.** A filled "GPU" means that Linux
  counted GPU time for it when it was last open. An outlined one means that it wasn't opened
  since. "GPU !" means that it didn't use the GPU, or that an update replaced the files.
- **Programs in the same folder share the files**, so they are all set up together.
- **Close the program before you undo it.** Windows doesn't let anyone delete files in use.

## Play games

```sh
setup/selene install-steam
setup/selene play
```

**Sign in to Steam** on the Windows desktop. If its window isn't open, double-click
the Steam icon. Setup never asks for that login. It stays in the VM when you stop it, start it or
update the drivers. Then install a game and open it from the Selene window, which prepares it. Without
the window, run this for a DirectX game:

```sh
setup/selene game 'C:\Program Files (x86)\Steam\steamapps\common\GAME'
```

`play` uses Remote Desktop, because it was the fastest way to see the VM:

| Way to play | Picture size | Frames per second | Key to picture | Key to sound | CPU cores used |
| --- | --- | --- | --- | --- | --- |
| **`play`** | 1920x1080 | 65 | 30 ms | 30 ms | 1.5 |
| **`play`** | 2560x1440 | 66 | 51 ms | 30 ms | 2.2 |
| `play --window` | 1920x1080 | 44 | 61 ms | 32 ms | 0.9 |
| `play --window` | 2560x1440 | 28 | 62 ms | 25 ms | 2.6 |

These are medians on a Radeon 8060S with vkcube, which is much lighter than a
game. CPU cores are for the whole VM.

**Use `stream` or `play --window` when the mouse turns the view**, as in first-person
games. `play` sends mouse positions instead of movement, which such games can't use.
The window of `play --window` captures the mouse, and Ctrl+Alt+G lets it go.

**Gamepads need no setup.** Linux doesn't let programs pass the USB device on
without administrator rights, but it does let them read the gamepad. So `play`
gives the VM a virtual Xbox 360 controller, which Windows knows, and copies your
gamepad's events to it. While you play, only the VM receives them. The virtual
controller stays plugged in until Windows shuts down, even when you close `play`
or unplug yours: Windows' own driver can freeze Windows when one is unplugged
while it vibrates.

### Play in Moonlight

```sh
setup/selene stream           # or "Play in Moonlight" in the Selene window
```

This opens Windows in the [Moonlight](https://moonlight-stream.org) app that you have
installed, as a package or as a Flatpak. It starts Windows if it is off and pairs
Moonlight by itself, so you never type a PIN. Close Moonlight, for example with
Ctrl+Alt+Shift+Q, and the stream ends. Windows keeps running.

- **Install Moonlight first**: the package `moonlight-qt`, or `com.moonlight_stream.Moonlight`
  from Flathub. The Snap doesn't work. You also need FreeRDP 3.15, GStreamer 1.24 with
  its "bad" plugins, and a GPU that encodes H.264 or H.265. `stream` names the package if
  something is missing.
- **The mouse, keyboard and up to four gamepads work**, with vibration. Games that turn the
  view with the mouse get its movement.
- **Picture size, frame rate and quality** are what you set in Moonlight. If you never
  set them, `stream` asks for the size from `--resolution` and 60 frames a second. Options
  for Moonlight can follow `--`, like `selene stream -- --fps 120 --display-mode windowed`.
- **`play` shows a picture sooner**, because Moonlight's has to be encoded first: in a DirectX 12 game at
  1920x1080 it came 58 ms after a key press, and 44 ms in `play`. Both showed about 60 frames
  a second. Sound came 50 ms after a key press on the desktop, and 114 ms in a heavy game.

**Only this computer can connect.** The part that talks to Moonlight listens on 127.0.0.1
and isn't announced in your network. There is no option for other devices yet: that
needs a security review first.

**What changes in Moonlight:** the first `stream` adds one computer named "Windows (Selene)",
which only answers while `stream` runs. Your other computers and your settings stay as they
are. If Moonlight has never been used, it also makes its own key then, as it always does.
To undo it, delete that computer in Moonlight.

`stream` downloads one more program (10 MB) from
[our releases](https://github.com/alimohammed1624/selene/releases) and accepts only the
file whose checksum is in [`stream-release.json`](stream-release.json). `stream/build.sh`
[builds it yourself](../stream/README.md).

**Other connections we tried** with an earlier driver build, at 1080p: SPICE with
remote-viewer showed 30 frames per second with visible tearing.
[Sunshine](https://github.com/LizardByte/Sunshine) can already capture this VM
and encode on the CPU, also at 30 frames per second, using 3.4 cores. `stream`
encodes on your GPU instead, outside the VM, so setup doesn't install Sunshine.

## Drivers

`create` and `update-drivers` install a **driver bundle**, a directory with a
manifest of versions, SHA-256 checksums and licences. They download it from
[our releases](https://github.com/alimohammed1624/selene/releases) and accept only
the file whose checksum is in [`release.json`](release.json).

To use your own build instead, build the drivers as the
[main README](../README.md#build) describes, then collect them. Setup prefers
`build/bundle` whenever it exists:

```sh
setup/bundle.sh
```

If you also ran `scripts/build-d3d.sh`, the bundle includes the DirectX layers
that `selene game` uses. `--component DIR` adds something else. The directory
needs `VERSION` and `LICENSE`. Setup copies it to
`C:\Program Files\Selene\components` and, if it has an `install.ps1`, runs that
as administrator. The script must be safe to run twice, and can exit with 3010
to ask for a restart.

**Signing uses only what Windows ships with.** PowerShell makes the catalog
(`New-FileCatalog`) and signs it and the driver (`Set-AuthenticodeSignature`),
so Microsoft's `signtool` and `Inf2Cat` are neither needed nor shared. The drivers get
[your VM's own certificate](#windows-without-test-mode). In an older VM, which runs in test mode,
Windows makes a new one each time.

## Memory

`--memory` is the most that the VM can take from your computer. Windows gives back
what it doesn't use, and gets it again at once when a program needs it. There is
nothing to set up. `selene status` and the button with the moon show how much the
VM takes now.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../docs/assets/memory-dark.svg">
    <img src="../docs/assets/memory-light.svg" width="760" alt="Line chart of the memory that a 16 GB VM takes over 13 minutes. Before, it rises to 16 GB in half a minute and stays there. Now it falls to 4.2 GB, rises to 16 GB while a program uses 12 GB, and falls to 4.1 GB when that program closes">
  </picture>
</p>

- **Task Manager shows memory that was given back as "In use"** and as "Committed".
  Windows has no other name for it. An idle VM showed 14.2 of 16 GB in use there, while
  it took 4.1 GB from Linux. When a program needs more than the 2 GB that show as
  available, the rest comes back by itself.
- **A program that asks how much memory is free** gets the same answer, about 2 GB. A
  game that adapts to that figure when it starts may choose smaller settings. We
  haven't seen one that does.
- **Windows keeps fewer files cached** after it was idle, so the first start of a
  program after a long break reads from the disk again. While Windows is busy, its
  file cache can grow as usual.
- **Windows is sometimes busy by itself**, for example with updates. It then takes more,
  and gives it back when it is done.
- **Setup gives Windows a page file as large as its memory**, and leaves it alone if
  you have set its size yourself. On your drive it takes no space until Windows uses it.
  After you raise `--memory`, run `selene update-drivers` to make it larger too.
- **Windows gives back no more than the size of its page file**, and nothing without one.
  A page file as large as the memory needs four times as much free space on `C:`. With less
  space it gets a quarter of that, or stays as Windows made it. `update-drivers` then says
  so. Run it again once there is more space.
- **If Linux has little memory free**, for example because it caches files, it has to
  make room first. A program that took 12 GB at once then needed 8 to 18 seconds instead of
  1 to 2. Loading a large game can take a little longer.
- **A VM from an earlier version** needs `selene update-drivers` once.

## Safety

- The VM's directory is private to your user. The generated password is in its
  `password` file and is never printed or put on a command line.
- Remote Desktop and SSH listen on this computer only. Remote Desktop asks for
  the password before it opens a session, and `connect` checks that it reached
  your VM. SSH accepts only the VM's own key.
- The VM signs in by itself when it starts, so anyone who can use your Linux
  account can use it.
- Windows Update stays on. It is set to install updates but wait for you to
  restart. Windows never sleeps.
- The SSH server comes from
  [Microsoft's releases on GitHub](https://github.com/PowerShell/Win32-OpenSSH),
  checked against a fixed checksum, because the one in Windows took up to 18
  minutes to install. Windows Update doesn't update it.
- Secure Boot is on. An [older VM](#windows-without-test-mode) runs without it.
- The VM has no TPM, so Microsoft doesn't count it as a supported PC. Yearly
  Windows versions may not be offered.

## Known limits

- **Single windows** were tested in KDE's window manager, KWin 6 on Wayland, running
  hidden with one and with two screens, and FreeRDP 3.33. Other desktops are untested.
  With several screens, Windows programs ignore the scale of your desktop. If none
  of them reaches the top left corner of the arrangement, maximizing goes wrong, so
  line up their top edges. After you change the arrangement, run `selene windows`.
  FreeRDP must be the X11 version (`xfreerdp3`), which also works on Wayland desktops.
- **Click a Windows window before you use it if several overlap.** After you switch with the
  taskbar or Alt+Tab, Windows still has the earlier program in front. Clicks and keys can go
  to that one, even on a close button. FreeRDP doesn't tell Windows about the switch.
- **Steam games** were tested with one, the Black Myth: Wukong benchmark. Steam's own
  questions, like which version to start, appear on the Windows desktop.
- **Icons in Windows' notification area** don't show with single windows.
- **If a program has trouble in its own window**, right-click it and choose
  **Open on the Windows Desktop**.
- **Tested on one computer** with an AMD Radeon 8060S, QEMU 11.2 and an English
  ISO. NVIDIA, Intel, other languages and other Linux distributions are untested.
- **The Windows desktop is drawn by the CPU.** Only Vulkan programs, and DirectX 11 and 12
  programs that you [set up for it](#programs-with-your-gpu), use your GPU.
- **`play` sends mouse positions, not movement.** Use `stream` or `play --window` for
  games that turn the view with the mouse.
- **`stream`** was tested with Moonlight 6.2.0 on an AMD GPU. Intel and NVIDIA GPUs are
  untested. If another command started Windows, its sound comes straight from
  your speakers instead of through Moonlight.
- **Gamepads** were tested with a simulated one. Buttons, sticks and triggers
  arrive in Windows as an Xbox 360 controller. Vibration was tested with
  simulated gamepads in Moonlight, not with a real one. PlayStation, Nintendo and
  Bluetooth controllers are untested. In `play`, one gamepad works at a time.
- **Few games have been tested.** The Black Myth: Wukong benchmark runs, at
  [89% of its speed on Linux](../README.md#speed). In a `play` session its counter
  showed 71 frames a second, and about 53 different ones reached the screen.
- **Games with anti-cheat may refuse to run** in a VM, and in an older VM also because of
  test mode. Setup does nothing to hide either.
- **Old drivers may not load.** See [Windows without test mode](#windows-without-test-mode).
- **If your drive fills up, Windows pauses.** Free some space and run
  `selene start`.

## Publish a release

This is for the maintainer. The drivers, the client and the program for Moonlight are
published together under one tag. You need everything to [build](../README.md#build)
them, and GitHub's `gh`, signed in. First give the drivers and the client the new version,
test, and commit. `build` stops and says where if one has the old version.

```sh
setup/release.sh build v0.3.0     # builds all three and commits their checksums
setup/release.sh upload v0.3.0    # a draft on GitHub that only you can see
setup/release.sh publish v0.3.0   # the tag, the files, then main
```

`publish` ends with a check that you can repeat with `setup/release.sh check v0.3.0`: it
makes a new clone from GitHub and downloads all three. If a step fails, run it again.

- **Don't push `main` or the tag yourself.** The files must be public before `main` names them,
  or `selene` finds nothing to download. Without the new tag, GitHub would put it on the old code.
- **Never change a published file.** Older copies of this repository accept only the old one.
  Make a release with a new number instead.
