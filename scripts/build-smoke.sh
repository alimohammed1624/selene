#!/usr/bin/env bash
# Cross-compile the toolchain smoke driver with clang-cl and lld-link.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
kit=$root/.toolchain/kit; ver=10.0.28000.0
wdk=$kit/microsoft.windows.wdk.x64/c; sdk=$kit/microsoft.windows.sdk.cpp/c
out=$root/build/smoke; mkdir -p "$out"
clang-cl --target=x86_64-pc-windows-msvc /nologo /c /kernel /GS- /W4 /O2 /Z7 /X \
  /D_AMD64_ /D_WIN64 /DAMD64 /DNTDDI_VERSION=0x0A00000C /D_WIN32_WINNT=0x0A00 \
  /imsvc "$wdk/Include/$ver/km/crt" /imsvc "$wdk/Include/$ver/km" \
  /imsvc "$wdk/Include/$ver/shared" /imsvc "$sdk/Include/$ver/shared" \
  "/Fo$out/smoke.obj" -- "$root/tests/toolchain/smoke.c"
lld-link /nologo /driver /tsaware:no /subsystem:native,10.00 /entry:DriverEntry /nodefaultlib /release \
  /debug "/pdb:$out/smoke.pdb" "/libpath:$wdk/Lib/$ver/km/x64" ntoskrnl.lib hal.lib \
  "/out:$out/smoke.sys" "$out/smoke.obj"
llvm-readobj --file-headers --coff-imports "$out/smoke.sys" | grep -E 'Machine|Subsystem|Symbol'
"$root/scripts/check-image.sh" "$out/smoke.sys"
