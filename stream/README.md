# Selene in Moonlight

The program that shows the Windows VM in the [Moonlight](https://moonlight-stream.org)
app. `selene stream` starts it. The
[setup guide](../setup/README.md#play-in-moonlight) explains how to use it. This page is
for people who change it.

## Build

You need the development files of FreeRDP 3.15, GStreamer 1.24 and Opus, clang, and the
Rust toolchain from [Fetch Rust](../README.md#build) in the main README.

```sh
stream/build.sh          # build/stream/selene-stream, which "selene stream" then uses
stream/build.sh check    # formatting, Clippy, licences and unit tests
setup/test-cli.sh        # also tests setup/moonlight.py, without a VM
```

`setup/selene` downloads the published program for people who didn't build it, and
accepts only the checksum in `setup/stream-release.json`. A new one is
[published together with the drivers and the client](../setup/README.md#publish-a-release).
Building it for that also needs Perl.

The program runs on x86_64 systems with glibc 2.39, FreeRDP 3.15 and GStreamer 1.24 or
newer. It starts on Ubuntu 24.04, Debian 13, Fedora 45 and Arch Linux, and was used on Arch
Linux only. It brings its own OpenSSL, because distributions have different versions.

## How it works

```text
Moonlight  ←→  selene-stream  ←→  Remote Desktop (FreeRDP)   picture, mouse and keys
                     ↑         ←   QEMU's D-Bus connection    sound
                     │         →   mouse.sock in the VM's directory   movement for selene-mouse.cs
                     │         ←→  gamepad.py --hold          gamepads and vibration, as in "play"
             setup/moonlight.py
```

- **`setup/moonlight.py` decides, this program works.** They exchange one JSON object per line.
  Python starts Windows, follows the rules for its sessions, pairs, opens Moonlight, and says
  what to do when Windows closes the session.
- **[`moonlight`](moonlight/README.md) is a library of its own** that speaks Moonlight's protocol.
  [Its notice](moonlight/crate/NOTICE.md) says which files come from elsewhere.
- **The picture** arrives in main memory, because Windows draws its desktop with the CPU. GStreamer
  encodes it on the GPU.

| File | What's in it |
| --- | --- |
| `src/main.rs` | The options, the main loop and the start and end of a stream |
| `src/rdp.rs` | The Remote Desktop session, the mouse and the keyboard |
| `src/encode.rs` | The choice of the encoder, and the picture's way through it |
| `src/qemu.rs`, `src/sound.rs` | The VM's sound, for Moonlight or for this computer's speakers |
| `src/pads.rs` | Gamepads and their vibration |
| `src/guard.rs` | A second process that protects the VM from this one |
| `LICENSES.txt` | The licences of all parts, made by `licenses.py`. `selene-stream --licenses` prints it |

## Lessons

- **QEMU waits for us.** While it accepts a listener for its sound, the whole VM stands still until
  our side has answered. A program that is stopped at that moment freezes Windows. So a second
  process holds the same sockets and cuts them after 3 seconds, or when this program has been
  silent for 2.
- **Never unplug a virtual gamepad while Windows runs.** Windows' driver can freeze Windows if it
  vibrates. `gamepad.py --hold` keeps it plugged in until the VM stops.
- **Remote Desktop does send mouse movement.** It marks it with a flag that games made with
  Godot don't accept. So a helper in Windows moves the mouse from inside when a game has hidden
  the cursor. It has administrator rights, because Windows drops movement from a program without
  them while a program with them is in front. A cursor that shows is moved to a position, which
  also works in Windows' question about administrator rights.
- **Windows takes a gamepad's state every 4 ms.** QEMU queues what comes faster, for example from a
  gamepad with 1000 reports a second, and Windows then lags behind by seconds. So
  `gamepad.py --hold` sends only the newest position and every change of a button, one every 5 ms.
  At 4 ms, Windows would need 10 seconds of movement to catch up after half a second of standstill.
- **Keep no SSH connection open.** The SSH server in Windows (10.4 preview) can sleep through new
  connections until an old one ends. The mouse first went through a tunnel, and Windows then
  seemed dead for minutes, while its picture moved. QEMU now passes the address 10.0.2.100 in
  Windows on to a socket here.
- **Moonlight can't use about 1 in 16 pairing keys**, those with a zero byte, and then calls the PIN
  wrong. The server sees the key and has Python start again.
- **FreeRDP's client structure has another size in each version.** Ask for more than you need.
- **Only 127.0.0.1.** Other devices need a security review first.
