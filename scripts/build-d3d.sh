#!/usr/bin/env bash
# Get the Direct3D layers for 64-bit Windows programs into build/d3d/out: DXVK
# (Direct3D 8 to 11) as released upstream, and vkd3d-proton (Direct3D 12) built
# from its release tag plus d3d/*.patch. Also builds the test programs in
# tests/d3d. Run build-vulkan-tools.sh first, for the Vulkan loader. Needs git,
# meson, ninja and glslang. JOBS limits parallelism.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); dir=$root/build/d3d; out=$dir/out; mkdir -p "$out/x64"
bin=$root/.toolchain/llvm-mingw/bin; triple=x86_64-w64-mingw32

dxvk=3.2.1; dxvk_sha256=18798917339c189a6b310f7f72a52fb85bbffc3b2c947b7934b5d271e522405c
if [[ ! -f $dir/dxvk-$dxvk/x64/d3d11.dll ]]; then
  curl -fL --no-progress-meter -o "$dir/dxvk.tar.gz" "https://github.com/doitsujin/dxvk/releases/download/v$dxvk/dxvk-$dxvk.tar.gz"
  echo "$dxvk_sha256  $dir/dxvk.tar.gz" | sha256sum --quiet -c
  tar -xzf "$dir/dxvk.tar.gz" -C "$dir"
fi

# The commit that the release tag v3.2 names, which is also the source's checksum.
commit=16ff748bd71a8662ac993fdf66f79370357608c4; src=$dir/vkd3d-proton
stamp=$(cat <(echo "$commit") "$root"/d3d/*.patch | sha256sum | cut -d' ' -f1)
if [[ $(cat "$dir/stamp" 2>/dev/null) != "$stamp" ]]; then
  rm -f "$dir/stamp"
  [[ -d $src/.git ]] || git init -q "$src"
  [[ ! -d $src/.git/rebase-apply ]] || git -C "$src" am --abort
  git -C "$src" cat-file -e "$commit^{tree}" 2>/dev/null || git -C "$src" fetch -q --depth=1 https://github.com/HansKristian-Work/vkd3d-proton.git "$commit"
  git -C "$src" -c advice.detachedHead=false checkout -q --force --detach "$commit"
  git -C "$src" submodule --quiet update --init --recursive --depth=1
  git -C "$src" -c user.name=selene -c user.email=selene@example.invalid -c commit.gpgsign=false am -q --committer-date-is-author-date "$root"/d3d/*.patch
  echo "$stamp" > "$dir/stamp"
fi
cat > "$dir/cross.ini" <<EOF
[binaries]
c = '$bin/$triple-clang'
cpp = '$bin/$triple-clang++'
ar = '$bin/$triple-ar'
strip = '$bin/$triple-strip'
widl = '$bin/$triple-widl'
windres = '$bin/$triple-windres'
[properties]
needs_exe_wrapper = true
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
EOF
[[ -f $dir/obj/build.ninja ]] || meson setup "$dir/obj" "$src" --cross-file "$dir/cross.ini" --buildtype=release \
  -Denable_tests=false -Denable_extras=false -Dcpp_link_args=-static -Dc_link_args=-static > "$dir/setup.log"
ninja -C "$dir/obj" -j "${JOBS:-16}" --quiet

cp "$dir/dxvk-$dxvk"/x64/{d3d8,d3d9,d3d10core,d3d11,dxgi}.dll "$out/x64/"
cp "$root/build/vulkan/out/vulkan-1.dll" "$out/x64/"
cp "$root/d3d/selene-d3d.ps1" "$out/"
while read -r dll; do "$bin/$triple-strip" -o "$out/x64/${dll##*/}" "$dll"; done < <(find "$dir/obj" -name 'd3d12*.dll')

# Shader model 6 needs Microsoft's compiler, which runs on Linux too.
dxc=v1.10.2611/linux_dxc_2026_11_25.x86_x64.tar.gz; dxc_sha256=71ee050836a94a9086dd8dfae37c7aa82e7bec55743f4601c3c38d6fb648f005
if [[ ! -x $dir/dxc/bin/dxc ]]; then
  curl -fL --no-progress-meter -o "$dir/dxc.tar.gz" "https://github.com/microsoft/DirectXShaderCompiler/releases/download/$dxc"
  echo "$dxc_sha256  $dir/dxc.tar.gz" | sha256sum --quiet -c
  mkdir -p "$dir/dxc" "$dir/shaders"; tar -xzf "$dir/dxc.tar.gz" -C "$dir/dxc"
fi
for shader in raster_cs raster_ms raster_ps trace_cs; do
  LD_LIBRARY_PATH=$dir/dxc/lib "$dir/dxc/bin/dxc" -nologo -T "${shader#*_}_6_6" -E "$shader" -Vn "${shader}_code" \
    -Fh "$dir/shaders/$shader.h" "$root/tests/d3d/sm66.hlsl" > /dev/null
done
for name in d3d12 stress12 sm66; do
  "$bin/$triple-clang++" -std=c++17 -O2 -Wall -Werror -I"$dir/shaders" -static -o "$out/$name.exe" "$root/tests/d3d/$name.cpp" \
    -ld3d12 -ldxgi -ld3dcompiler -luser32
done
ls -l "$out" "$out/x64"
