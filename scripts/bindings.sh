#!/usr/bin/env bash
# Generate Rust declarations from C headers into build/bindings. Microsoft's
# headers may not be redistributed, so neither may these: never commit them.
# Usage: bindings.sh linux | windows
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); out=$root/build/bindings; mkdir -p "$out"
source "$root/scripts/rust-env.sh"
kit=$root/.toolchain/kit; ver=10.0.28000.0; wdk=$kit/microsoft.windows.wdk.x64/c; sdk=$kit/microsoft.windows.sdk.cpp/c
common=(--rust-target 1.85 --rust-edition 2024 --no-doc-comments --no-prepend-enum-name --with-derive-default)
# Builds and lints can run side by side.
exec 9> "$out/.lock"; flock 9
# Leave unchanged files alone, so Cargo does not rebuild.
update() { if cmp -s "$1.new" "$1"; then rm "$1.new"; else mv "$1.new" "$1"; fi; }

if [[ $1 == linux ]]; then
  bindgen <(echo '#include <linux/virtio_gpu.h>') "${common[@]}" --allowlist-item '(virtio|VIRTIO)_gpu_.*|VIRTIO_GPU_.*' \
    -o "$out/linux.rs.new" -- -x c
  bindgen "$root/include/selene_wddm.h" "${common[@]}" --clang-macro-fallback --clang-macro-fallback-build-dir "$out" \
    --allowlist-file '.*/selene_wddm\.h' -o "$out/wddm.rs.new"
  update "$out/linux.rs"; update "$out/wddm.rs"
  exit
fi

# The same definitions and include order as the C compiler gets below.
defines=(-D_AMD64_ -D_WIN64 -DAMD64 -DNTDDI_VERSION=0x0A00000C -D_WIN32_WINNT=0x0A00 -DDXGKDDI_INTERFACE_VERSION=0xE003)
includes=("$wdk/Include/$ver/km/crt" "$wdk/Include/$ver/km" "$wdk/Include/$ver/shared" "$sdk/Include/$ver/shared")
# _KWAIT_REASON gets its own module because its Suspended clashes with a bit field's name.
bindgen "$root/src/kmd/ddk.h" "${common[@]}" --use-core --clang-macro-fallback --clang-macro-fallback-build-dir "$out" \
  --constified-enum-module _KWAIT_REASON --allowlist-type 'DXGK.*|DRIVER_INITIALIZATION_DATA|K(TIMER|DPC)|(DRIVER|DEVICE)_OBJECT|_DPFLTR_TYPE' \
  --allowlist-function 'DxgkInitialize|DbgPrintEx|ExAllocatePool2|ExFreePoolWithTag|KeBugCheckEx|KeGetCurrentIrql|KeQueryPerformanceCounter' \
  --allowlist-function 'KeAcquireSpinLockRaiseToDpc|KeReleaseSpinLock|KeInitialize(Timer|Dpc)|Ke(Set|Cancel)Timer|KeInsertQueueDpc|KeFlushQueuedDpcs' \
  --allowlist-function 'Ke(InitializeEvent|SetEvent|WaitForSingleObject|DelayExecutionThread|EnterCriticalRegion|LeaveCriticalRegion|StackAttachProcess|UnstackDetachProcess)' \
  --allowlist-function 'Ex(Acquire|Release)PushLockExclusiveEx|IoGetCurrentProcess|PsSetCreateProcessNotifyRoutine|RtlCmDecodeMemIoResource|IoFreeMdl' \
  --allowlist-function 'Mm(GetPhysicalAddress|AllocateContiguousMemory|FreeContiguousMemory|MapIoSpaceEx|UnmapIoSpace|AllocateMdlForIoSpace|UnmapLockedPages)' \
  --allowlist-type 'DEVICE_POWER_STATE|KAPC_STATE|KEVENT|CM_.*RESOURCE_(LIST|DESCRIPTOR)' --allowlist-var 'CmResourceType(Memory|MemoryLarge|Interrupt)|CM_RESOURCE_INTERRUPT_MESSAGE' \
  --allowlist-var 'PCI_WHICHSPACE_CONFIG|STATUS_(TIMEOUT|DEVICE_.*|IO_TIMEOUT|INVALID_HANDLE|INVALID_DEVICE_STATE|QUOTA_EXCEEDED|ACCESS_DENIED|GRAPHICS_DRIVER_MISMATCH)|PAGE_(READWRITE|NOCACHE)|DISPLAY_ADAPTER_HW_ID|PowerDeviceD0|D3DDDI_ALLOCATIONPRIORITY_NORMAL' \
  --allowlist-var 'STATUS_(INSUFFICIENT_RESOURCES|NOT_SUPPORTED|INVALID_PARAMETER|BUFFER_TOO_SMALL|INVALID_USER_BUFFER)' \
  --allowlist-var 'DXGK.*|D3DKMDT_.*_PREEMPTION_.*|PAGE_SIZE|POOL_FLAG_NON_PAGED|DPFLTR_ERROR_LEVEL' \
  -o "$out/ddk.rs.new" -- --target=x86_64-pc-windows-msvc -fms-extensions -fms-compatibility -nostdinc -Wno-everything \
  "${defines[@]}" "${includes[@]/#/-isystem}"

# bindgen checks its layouts against libclang. Check the ones we use against the
# driver's real C compiler too: a common symbol's value is its size.
clang-cl --target=x86_64-pc-windows-msvc /nologo /c /kernel /GS- /X /std:c11 /clang:-fcommon -Wno-everything \
  "${defines[@]}" "${includes[@]/#//imsvc}" "/Fo$out/sizes.obj" -- "$root/src/kmd/sizes.c"
llvm-nm "$out/sizes.obj" | awk '$2 == "C" { sub("size_of_", "", $3)
  printf "const _: () = assert!(size_of::<%s>() == 0x%s, \"%s differs from the C compiler\");\n", $3, $1, $3 }' > "$out/ddk_sizes.rs.new"
[[ $(grep -c assert "$out/ddk_sizes.rs.new") == $(grep -c '^SIZE' "$root/src/kmd/sizes.c") ]] || { echo "sizes.c: missing symbols" >&2; exit 1; }

mingw=$root/.toolchain/llvm-mingw
bindgen "$root/tools/d3dkmt.h" "${common[@]}" \
  --allowlist-type 'D3DKMT_(ENUMADAPTERS3|QUERY_DEVICE_IDS|QUERYADAPTERINFO|CLOSEADAPTER|WDDM_2_9_CAPS|DRIVERVERSION)' \
  --allowlist-type 'D3DKMT_(CREATE(DEVICE|CONTEXTVIRTUAL|HWQUEUE|PAGINGQUEUE|SYNCHRONIZATIONOBJECT2)|DESTROY(DEVICE|CONTEXT|HWQUEUE|SYNCHRONIZATIONOBJECT))' \
  --allowlist-type 'D3DKMT_(SUBMITCOMMANDTOHWQUEUE|SUBMITSIGNALSYNCOBJECTSTOHWQUEUE|WAITFORSYNCHRONIZATIONOBJECTFROMCPU)|D3DDDI_DESTROYPAGINGQUEUE' \
  --allowlist-type 'D3DKMT_(ESCAPE|CREATEALLOCATION|DESTROYALLOCATION2)|D3DDDI_ALLOCATIONINFO2' \
  -o "$out/d3dkmt.rs.new" -- --target=x86_64-w64-mingw32 -fms-extensions -isystem "$mingw/generic-w64-mingw32/include" \
  -idirafter "$sdk/Include/$ver/shared" -Wno-everything
for name in ddk ddk_sizes d3dkmt; do update "$out/$name.rs"; done
