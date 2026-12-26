# Direct3D

Windows programs reach Selene's Vulkan driver through two translation layers:

| Layer | Version | For | How it gets here |
|---|---|---|---|
| [DXVK](https://github.com/doitsujin/dxvk) | 3.2.1 | Direct3D 8 to 11, and DXGI for both | Official release, checked against its checksum |
| [vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton) | 3.2 | Direct3D 12 | Built from the release's commit plus the patch here |

`scripts/build-d3d.sh` puts them, the Vulkan loader and the helper below into
`build/d3d/out`.

## Using them for a game

Copy `build/d3d/out` to the VM and run, in PowerShell:

    powershell -ExecutionPolicy Bypass -File selene-d3d.ps1 'D:\Games\Some Game'

It finds the game's program, which for Unreal Engine is the one in
`<Project>\Binaries\Win64`, and puts the DLLs beside it. Windows looks there
before its own folder, so no system file changes. If the game had files with
those names, they are kept and come back with `-Remove`.

- Only 64-bit programs work. For 32-bit ones Selene would need a 32-bit build
  of Mesa and the loader, and a kernel driver test for 32-bit callers.
- Many games need Microsoft's
  [Visual C++ runtime](https://aka.ms/vs/17/release/vc_redist.x64.exe), which a
  fresh Windows does not have. Without it an Unreal Engine game ends at once,
  without a message.

## The patch

| Patch | Why |
|---|---|
| 0001 | vkd3d-proton releases a lock twice once a game has more than a sixteenth of video memory in upload heaps. Windows' locks break when that happens, and the next allocation waits forever. |

DXVK has the zlib licence and vkd3d-proton the LGPL 2.1. This repository contains
neither. The drivers in our releases include both with their licences, and
vkd3d-proton's source is in the same release.
