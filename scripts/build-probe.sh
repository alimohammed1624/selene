#!/usr/bin/env bash
# Build the transport probe driver and its test program into build/probe.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); kit=$root/.toolchain/kit; ver=10.0.28000.0; kmdf=1.31
wdk=$kit/microsoft.windows.wdk.x64/c; sdk=$kit/microsoft.windows.sdk.cpp/c; out=$root/build/probe; mkdir -p "$out"
# The kit's headers are lowercase but include each other in mixed case.
case_dir=$root/build/case-kmdf-$kmdf; mkdir -p "$case_dir"
grep -hoiE '#include +[<"][a-z0-9_]+\.h' "$wdk/Include/wdf/kmdf/$kmdf"/*.h | sed -E 's/.*[<"]//' | sort -u | while read -r name; do
  target=$wdk/Include/wdf/kmdf/$kmdf/${name,,}
  [[ $name = "${name,,}" || ! -f $target ]] || ln -sfn "$target" "$case_dir/$name"
done
for src in "$root/src/probe/probe.c" "$root/src/probe/virtqueue.c" "$root/src/common/krt.c"; do
  clang-cl --target=x86_64-pc-windows-msvc /nologo /c /kernel /GS- /W4 /WX /O2 /Z7 /X /std:c11 -Wno-unused-parameter -fno-builtin \
    /D_AMD64_ /D_WIN64 /DAMD64 /DNTDDI_VERSION=0x0A00000C /D_WIN32_WINNT=0x0A00 /DKMDF_VERSION_MAJOR=1 /DKMDF_VERSION_MINOR=31 \
    /imsvc "$wdk/Include/wdf/kmdf/$kmdf" /imsvc "$case_dir" /imsvc "$wdk/Include/$ver/km/crt" /imsvc "$wdk/Include/$ver/km" \
    /imsvc "$wdk/Include/$ver/shared" /imsvc "$sdk/Include/$ver/shared" "/I$root/src/probe" \
    "/Fo$out/$(basename "$src" .c).obj" -- "$src"
done
lld-link /nologo /driver /tsaware:no /subsystem:native,10.00 /entry:FxDriverEntry /nodefaultlib /release /debug "/pdb:$out/selene_probe.pdb" \
  "/libpath:$wdk/Lib/$ver/km/x64" "/libpath:$wdk/Lib/wdf/kmdf/x64/$kmdf" \
  "$out/krt.obj" "$out/probe.obj" "$out/virtqueue.obj" ntoskrnl.lib hal.lib wdfdriverentry.lib wdfldr.lib "/out:$out/selene_probe.sys"
"$root/scripts/check-image.sh" "$out/selene_probe.sys"
"$root/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-clang" -std=gnu11 -O2 -Wall -Wextra -Werror -I"$root/src/probe" \
  -o "$out/probe_test.exe" "$root/src/probe/probe_test.c" -lcfgmgr32 -static
sed "s|@DRIVER_VERSION@|$(<"$root/src/driver-version")|" "$root/src/probe/selene_probe.inf" > "$out/selene_probe.inf"
ls -l "$out"/selene_probe.sys "$out"/probe_test.exe
