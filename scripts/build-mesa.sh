#!/usr/bin/env bash
# Build Mesa's Venus Vulkan driver for 64-bit Windows into $SELENE_MESA_DIR/out.
# SELENE_MESA_DIR (default build/mesa) is owned by this script: local edits to
# its src directory are discarded when mesa/ changes. JOBS limits parallelism.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); dir=${SELENE_MESA_DIR:-$root/build/mesa}; mkdir -p "$dir"; dir=$(cd "$dir" && pwd)
url=https://gitlab.freedesktop.org/mesa/mesa.git; base=$(<"$root/mesa/BASE")
bin=$root/.toolchain/llvm-mingw/bin; triple=x86_64-w64-mingw32; src=$dir/src; out=$dir/out
shared=$root/.toolchain/kit/microsoft.windows.sdk.cpp/c/Include/10.0.28000.0/shared

# Source: the pinned upstream commit plus mesa/*.patch.
stamp=$(cat "$root/mesa/BASE" "$root"/mesa/*.patch | sha256sum | cut -d' ' -f1)
if [[ $(cat "$dir/stamp" 2>/dev/null) != "$stamp" ]]; then
  rm -f "$dir/stamp"
  [[ -d $src/.git ]] || git init -q "$src"
  [[ ! -d $src/.git/rebase-apply ]] || git -C "$src" am --abort
  git -C "$src" cat-file -e "$base^{tree}" 2>/dev/null || git -C "$src" fetch -q --depth=1 "$url" "$base"
  git -C "$src" -c advice.detachedHead=false checkout -q --force --detach "$base"
  git -C "$src" -c user.name=selene -c user.email=selene@example.invalid -c commit.gpgsign=false am -q --whitespace=nowarn \
    --committer-date-is-author-date "$root"/mesa/*.patch
  echo "$stamp" > "$dir/stamp"
fi

# Headers Mesa cannot ship: Microsoft's from the kit, and Selene's own.
for header in d3dkmthk.h d3dkmdt.h d3dukmdt.h; do install -C -m644 "$shared/$header" "$src/include/winddk/$header"; done
install -C -m644 "$root/include/selene_wddm.h" "$src/src/virtio/virtio-gpu/selene_wddm.h"

cat > "$dir/cross.ini" <<EOF
[binaries]
c = '$bin/$triple-clang'
cpp = '$bin/$triple-clang++'
ar = '$bin/$triple-ar'
strip = '$bin/$triple-strip'
windres = '$bin/$triple-windres'
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
EOF
[[ -f $dir/obj/build.ninja ]] || meson setup "$dir/obj" "$src" --cross-file "$dir/cross.ini" --buildtype=release -Db_ndebug=true \
  -Dcpp_link_args=-Wl,--no-insert-timestamp \
  -Dvulkan-drivers=virtio -Dgallium-drivers= -Dplatforms=windows -Dvulkan-layers= -Dtools= -Dvideo-codecs= -Dbuild-tests=false \
  -Dopengl=false -Dgles1=disabled -Dgles2=disabled -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dzlib=disabled -Dzstd=disabled -Dexpat=disabled -Dxmlconfig=disabled -Dshader-cache=disabled
ninja -C "$dir/obj" -j "${JOBS:-16}" src/virtio/vulkan/vulkan_virtio.dll

# The manifest names a DLL in its own directory, so the pair can be moved.
mkdir -p "$out"
"$bin/$triple-strip" -o "$out/vulkan_virtio.dll" "$dir/obj/src/virtio/vulkan/vulkan_virtio.dll"
python3 "$src/src/vulkan/util/vk_icd_gen.py" --api-version 1.4 --xml "$src/src/vulkan/registry/vk.xml" --sizeof-pointer 8 \
  --icd-lib-path . --icd-filename vulkan_virtio.dll --use-backslash --out "$out/virtio_icd.x86_64.json"

# Fail on a missing entry point, or a DLL that stock Windows 11 lacks.
exports=$("$bin/llvm-readobj" --coff-exports "$out/vulkan_virtio.dll" | sed -n 's/^ *Name: //p')
for name in vk_icdGetInstanceProcAddr vk_icdGetPhysicalDeviceProcAddr vk_icdNegotiateLoaderICDInterfaceVersion; do
  grep -qx "$name" <<<"$exports" || { echo "missing export: $name" >&2; exit 1; }
done
imports=$("$bin/llvm-readobj" --coff-imports "$out/vulkan_virtio.dll" | sed -n 's/^ *Name: //p' | sort -fu)
if extra=$(grep -viE '^(kernel32|user32|gdi32|api-ms-win-(core|crt)-[a-z0-9-]+)\.dll$' <<<"$imports"); then echo "unexpected imports: $extra" >&2; exit 1; fi
echo "$imports"
ls -l "$out"
