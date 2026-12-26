# Selene client

The window that opens when you type `selene`. It lists the programs and games in
your Windows VM and opens them on your Linux desktop. The
[setup guide](../setup/README.md#open-programs-from-linux) explains how to use it.
This page is for people who change it.

## Build

You need the development files of GTK 4.14 and libadwaita 1.5 or newer, and the
Rust toolchain from [Fetch Rust](../README.md#build) in the main README.

```sh
client/build.sh          # build/client/selene-client
client/build.sh check    # formatting, Clippy and unit tests
setup/test-cli.sh        # install, uninstall and choosing a VM, in a temporary home
setup/selene             # opens your build
```

`setup/selene` downloads the published client for people who didn't build it, and
accepts only the checksum in `setup/client-release.json`. To publish a new one, run
`client/build.sh release v0.3.0`, commit that file and upload the program to the
GitHub release with that name. The program runs on x86_64 systems with glibc 2.34, GTK 4.14 and
libadwaita 1.5 or newer.

## How it works

```text
client (Rust, GTK 4)  →  setup/selene --json  →  SSH  →  selene-apps.exe in Windows
                                 │
                                 └→  FreeRDP, one connection for all single windows
```

The client only draws and asks. `setup/selene` is the one place that knows how to
run the VM, and the client starts it for everything. With `--json`, it prints one
object per line: `progress`, `note`, `written`, `state`, and at the end `result`
or `error`. An error can have a `code`, which tells the client what help to offer.

`setup/guest/selene-apps.cs` is a small helper without a window. Setup copies it
to the VM when it is first needed and compiles it with the C# compiler that is
part of Windows, so driver bundles don't contain it. It lists the Start menu and
Steam's games with their icons, and opens programs in the user's session.

### Two Windows sessions

Windows never shows programs of a desktop session as single windows (RemoteApp).
It makes a second session for the same user. Windows Pro shows one session at a
time, and nothing here gets around that:

- `play`, `connect` and `stream` show the desktop session.
- `open` shows ordinary programs in the other one. One FreeRDP process shows all
  of their windows, and `selene hold` starts it again if it crashes.
- When one is shown, the other is disconnected. Its programs keep running. When
  `play`, `connect` or `stream` closes, the single windows come back.

### Lessons

- **Disconnect the other session first.** Otherwise Windows asks "Another user is
  signed in" on a screen that covers everything.
- **Only the helper is on Windows' list of allowed RemoteApps.** It opens
  everything else, and their windows then appear by themselves.
- **Store apps need care.** The app is a window inside a frame. When the frame moves,
  Windows leaves the app behind (seen with KB5135000), and only the frame's colour
  shows. The helper puts the app back into its frame. It also turns animations off in
  that session, and adds a pixel to each new frame, because Remote Desktop can miss
  the last step of the opening animation. It sets the icon, which such frames lack.
- **FreeRDP hides Store apps from the taskbar.** `hold` asks the window manager to
  list them. `xprop` still shows the old state afterwards; ask the window manager.
- **Several screens need `/multimon`.** Windows on the second one are black without
  it. With it, Windows ignores `/scale-desktop`.
- **`tsdiscon` without a number hangs** in a session without a screen.
- **Windows asks about administrator rights on its secure screen.** Remote Desktop
  can only show that as a full screen.
