#!/usr/bin/env bash
# Build Khronos' Vulkan loader, vulkaninfo and vkcube, and our vkfill, for 64-bit
# Windows into build/vulkan/out. Khronos' sources are pinned by commit, which is
# also their checksum.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); dir=$root/build/vulkan; out=$dir/out; mkdir -p "$dir/src" "$out"
bin=$root/.toolchain/llvm-mingw/bin; triple=x86_64-w64-mingw32
fetch() { # name commit, both from vulkan-sdk-1.4.370.0
  local src=$dir/src/$1
  [[ -d $src/.git ]] || git init -q "$src"
  git -C "$src" cat-file -e "$2^{tree}" 2>/dev/null || git -C "$src" fetch -q --depth=1 "https://github.com/KhronosGroup/$1.git" "$2"
  git -C "$src" -c advice.detachedHead=false checkout -q --force --detach "$2"
}
fetch Vulkan-Headers ca4ece43971296ea761ab4d80425b2bdc142db71 & fetch Vulkan-Loader 664d675319b3b59671709f9af46563ac65a51e6b &
fetch Vulkan-Tools 3013c784b9227d953e405510c176fe6145c01da4 & wait
# vulkaninfo loads user32 only when built with MSVC, and crashes otherwise.
file=$dir/src/Vulkan-Tools/vulkaninfo/vulkaninfo.cpp
sed -i 's/^    User32Handles local_user32_handles;/#endif\n#ifdef _WIN32\n&/' "$file"
[[ $(grep -c -B1 '^    User32Handles local_user32_handles;' "$file") == 1 ]]

cat > "$dir/toolchain.cmake" <<EOF
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER $bin/$triple-clang)
set(CMAKE_CXX_COMPILER $bin/$triple-clang++)
set(CMAKE_ASM_COMPILER $bin/$triple-clang)
set(CMAKE_RC_COMPILER $bin/$triple-windres)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_EXE_LINKER_FLAGS_INIT -static)
set(CMAKE_SHARED_LINKER_FLAGS_INIT -static)
EOF
configure() { # name build-directory options
  cmake -S "$dir/src/$1" -B "$dir/$2" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_TOOLCHAIN_FILE="$dir/toolchain.cmake" \
    -DCMAKE_CXX_FLAGS="-ffile-prefix-map=$dir/src/=" \
    -DCMAKE_INSTALL_PREFIX="$dir/install" -DCMAKE_PREFIX_PATH="$dir/install" "${@:3}" > "$dir/$2.log"
}
configure Vulkan-Headers headers; cmake --install "$dir/headers" > /dev/null
configure Vulkan-Loader loader -DBUILD_TESTS=OFF -DUSE_GAS=ON -DUSE_MASM=OFF; ninja --quiet -C "$dir/loader" install > /dev/null
configure Vulkan-Tools tools -DBUILD_ICD=OFF -DBUILD_TESTS=OFF; ninja --quiet -C "$dir/tools" vulkaninfo vkcube
for file in "$dir/install/bin/vulkan-1.dll" "$dir/tools/vulkaninfo/vulkaninfo.exe" "$dir/tools/cube/vkcube.exe"; do
  "$bin/$triple-strip" -o "$out/${file##*/}" "$file"
done

source "$root/scripts/rust-env.sh"
bindgen <(echo '#include <vulkan/vulkan_core.h>') --rust-target 1.85 --rust-edition 2024 --no-doc-comments --no-prepend-enum-name \
  --no-layout-tests --allowlist-item '(vk|Vk|VK_).*' --blocklist-item 'VK_(NO_PROTOTYPES|DEFINE.*)' -o "$root/build/bindings/vulkan.rs" \
  -- -x c --target=x86_64-w64-mingw32 -isystem "$root/.toolchain/llvm-mingw/generic-w64-mingw32/include" -I"$dir/install/include"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=$bin/$triple-clang CARGO_TARGET_DIR=$root/build/cargo-vulkan
RUSTFLAGS="--remap-path-prefix=$root/= -Ctarget-feature=+crt-static -Cstrip=symbols -L$dir/install/lib -lvulkan-1" \
  cargo build --manifest-path "$root/Cargo.toml" --locked --quiet --release -p selene-tools --bin vkfill --features vulkan --target x86_64-pc-windows-gnullvm
cp "$CARGO_TARGET_DIR/x86_64-pc-windows-gnullvm/release/vkfill.exe" "$out/"
ls -l "$out"
