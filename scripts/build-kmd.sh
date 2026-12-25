#!/usr/bin/env bash
# Build the Selene display driver and tools into build/kmd.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); kit=$root/.toolchain/kit; ver=10.0.28000.0
wdk=$kit/microsoft.windows.wdk.x64/c; sdk=$kit/microsoft.windows.sdk.cpp/c; out=$root/build/kmd; mkdir -p "$out"
objs=()
extra=()
if [[ ${STALL_ONCE:-0} == 1 ]]; then extra+=(/DSELENE_STALL_ONCE); fi
for src in "$root/src/common/krt.c" "$root/src/kmd/selene.c"; do # krt first: its definitions must win
  obj=$out/$(basename "$src" .c).obj; objs+=("$obj")
  clang-cl --target=x86_64-pc-windows-msvc /nologo /c /kernel /GS- /W4 /WX /O2 /Z7 /X /std:c11 -fno-builtin \
    "${extra[@]}" /D_AMD64_ /D_WIN64 /DAMD64 /DNTDDI_VERSION=0x0A00000C /D_WIN32_WINNT=0x0A00 /DDXGKDDI_INTERFACE_VERSION=0xE003 \
    /imsvc "$wdk/Include/$ver/km/crt" /imsvc "$wdk/Include/$ver/km" /imsvc "$wdk/Include/$ver/shared" \
    /imsvc "$sdk/Include/$ver/shared" "/I$root/src/common" "/Fo$obj" -- "$src"
done
lld-link /nologo /driver /tsaware:no /subsystem:native,10.00 /entry:DriverEntry /nodefaultlib /release /debug "/pdb:$out/selene.pdb" \
  "/libpath:$wdk/Lib/$ver/km/x64" "${objs[@]}" displib.lib ntoskrnl.lib hal.lib "/out:$out/selene.sys"
"$root/scripts/check-image.sh" "$out/selene.sys"
"$root/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-clang" -O2 -Wall -Wextra -Werror -Wno-cast-function-type -static -o "$out/adapters.exe" "$root/tools/adapters.c"
cp "$root/src/kmd/selene.inf" "$out/"
"$root/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-clang" -O2 -Wall -Wextra -Werror -static \
  -fms-extensions -idirafter "$sdk/Include/$ver/shared" -o "$out/hwqueue.exe" "$root/tools/hwqueue.c" \
  "$kit/microsoft.windows.sdk.cpp.x64/c/um/x64/Gdi32.Lib"
ls -l "$out"/selene.sys "$out"/adapters.exe "$out"/hwqueue.exe
