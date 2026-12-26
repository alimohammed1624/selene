#!/usr/bin/env bash
# Build the driver that gives unused memory back to Linux into build/memory.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); source "$root/scripts/rust-env.sh"
kit=$root/.toolchain/kit; ver=10.0.28000.0; kmdf=1.31
wdk=$kit/microsoft.windows.wdk.x64/c; sdk=$kit/microsoft.windows.sdk.cpp/c; out=$root/build/memory; mkdir -p "$out"
"$root/scripts/bindings.sh" windows
# Paths in panic messages must not name the machine that built them.
export RUSTFLAGS="--remap-path-prefix=$root/="
# Its own directory, so that this can run beside build-kmd.sh.
export CARGO_TARGET_DIR=$root/build/cargo-memory
cargo build --manifest-path "$root/Cargo.toml" --locked --release -p selene-memory --target x86_64-pc-windows-msvc
clang-cl --target=x86_64-pc-windows-msvc /nologo /c /kernel /GS- /W4 /WX /O2 /Z7 /X /std:c11 -fno-builtin \
  /D_AMD64_ /D_WIN64 /DAMD64 /DNTDDI_VERSION=0x0A00000C /D_WIN32_WINNT=0x0A00 \
  /imsvc "$wdk/Include/$ver/km/crt" /imsvc "$wdk/Include/$ver/km" /imsvc "$wdk/Include/$ver/shared" \
  /imsvc "$sdk/Include/$ver/shared" "/Fo$out/krt.obj" -- "$root/src/common/krt.c"
# krt first: its definitions must win over those in Rust's compiler_builtins and ntoskrnl.lib.
lld-link /nologo /driver /tsaware:no /subsystem:native,10.00 /entry:FxDriverEntry /nodefaultlib /release /debug "/pdb:$out/selene_memory.pdb" /pdbaltpath:selene_memory.pdb \
  /opt:ref "/map:$out/selene_memory.map" "/libpath:$wdk/Lib/$ver/km/x64" "/libpath:$wdk/Lib/wdf/kmdf/x64/$kmdf" "$out/krt.obj" \
  "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/selene_memory.lib" ntoskrnl.lib hal.lib wdfdriverentry.lib wdfldr.lib "/out:$out/selene_memory.sys"
"$root/scripts/check-image.sh" "$out/selene_memory.sys"
for name in memcpy memset; do
  grep -qE "\s$name\s.*krt\.obj" "$out/selene_memory.map" || { echo "$name does not come from krt.c, see its comments" >&2; exit 1; }
done
sed "s|@DRIVER_VERSION@|$(<"$root/src/driver-version")|" "$root/src/memory/selene_memory.inf" > "$out/selene_memory.inf"
ls -l "$out/selene_memory.sys"
