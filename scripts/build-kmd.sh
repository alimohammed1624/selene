#!/usr/bin/env bash
# Build the Selene display driver and tools into build/kmd.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); source "$root/scripts/rust-env.sh"
kit=$root/.toolchain/kit; ver=10.0.28000.0
wdk=$kit/microsoft.windows.wdk.x64/c; sdk=$kit/microsoft.windows.sdk.cpp/c; out=$root/build/kmd; mkdir -p "$out"
features=()
if [[ ${STALL_ONCE:-0} == 1 ]]; then features=(--features stall-once); fi
"$root/scripts/bindings.sh" windows
# Paths in panic messages must not name the machine that built them.
export RUSTFLAGS="--remap-path-prefix=$root/="
build() { cargo build --manifest-path "$root/Cargo.toml" --locked --release "$@"; }
build -p selene-kmd --target x86_64-pc-windows-msvc "${features[@]}"

for source in common/krt kmd/map_user; do
  clang-cl --target=x86_64-pc-windows-msvc /nologo /c /kernel /GS- /W4 /WX /O2 /Z7 /X /std:c11 -fno-builtin \
    /D_AMD64_ /D_WIN64 /DAMD64 /DNTDDI_VERSION=0x0A00000C /D_WIN32_WINNT=0x0A00 \
    /imsvc "$wdk/Include/$ver/km/crt" /imsvc "$wdk/Include/$ver/km" /imsvc "$wdk/Include/$ver/shared" \
    /imsvc "$sdk/Include/$ver/shared" "/Fo$out/${source#*/}.obj" -- "$root/src/$source.c"
done
# krt first: its definitions must win over those in Rust's compiler_builtins and ntoskrnl.lib.
lld-link /nologo /driver /tsaware:no /subsystem:native,10.00 /entry:DriverEntry /nodefaultlib /release /debug "/pdb:$out/selene.pdb" /pdbaltpath:selene.pdb \
  /opt:ref "/map:$out/selene.map" "/libpath:$wdk/Lib/$ver/km/x64" "$out/krt.obj" "$out/map_user.obj" "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/selene.lib" \
  displib.lib ntoskrnl.lib hal.lib "/out:$out/selene.sys"
"$root/scripts/check-image.sh" "$out/selene.sys"
for name in memcpy memset; do
  grep -qE "\s$name\s.*krt\.obj" "$out/selene.map" || { echo "$name does not come from krt.c, see its comments" >&2; exit 1; }
done
sed "s|@DRIVER_VERSION@|$(<"$root/src/driver-version")|" "$root/src/kmd/selene.inf" > "$out/selene.inf"

export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=$root/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-clang
RUSTFLAGS+=" -Ctarget-feature=+crt-static -Cstrip=symbols" build -p selene-tools --target x86_64-pc-windows-gnullvm
cp "$CARGO_TARGET_DIR"/x86_64-pc-windows-gnullvm/release/{adapters,hwqueue,misuse,memory}.exe "$out/"
ls -l "$out"/selene.sys "$out"/*.exe
