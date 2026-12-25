#!/usr/bin/env bash
# shellcheck disable=SC2016  # PowerShell expands the guest variables.
# Vulkan in Windows, from a VM restored to "ready": the host GPU is listed, a
# compute shader's results are right, vkcube draws on the host GPU, and killed
# programs leave nothing behind. DISCARDS VM changes unless KEEP=1.
# Needs build-kmd.sh, build-mesa.sh and build-vulkan-tools.sh. RUNS sets the
# number of compute runs. Screenshots go to build/vulkan-test.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..; vm=${SELENE_VM:?set SELENE_VM to the VM directory}
log=$vm/driver.log; out=$root/build/vulkan-test; mkdir -p "$out"
guest() { timeout "$1" "$here/ssh.sh" "$2; exit \$LASTEXITCODE"; }
script() { guest "$1" "powershell -NoProfile -ExecutionPolicy Bypass -File C:\\selene\\$2"; }
desktop() { script "$1" "run-desktop.ps1 -Command '$2' ${3:-}"; }
fail() { echo "FAIL: $*"; tail -n 20 "$log"; exit 1; }
recent() { tail -c +$((offset + 1)) "$log"; }
screenshot() { "$here/qmp.py" "$vm/qmp.sock" screenshot "$out/$1.png"; }
gpu() { "$here/gpu-time.py" "$(<"$vm/qemu.pid")" "$1"; }

"$here/test-kmd.sh" > "$out/test-kmd.log" || { cat "$out/test-kmd.log"; fail "the driver did not start"; }
"$here/ssh.sh" --put "$root"/build/vulkan/out/* "$here"/{run-desktop,kill-vulkan,suspend}.ps1

echo "== A: vulkaninfo"
guest 60 'C:\selene\vulkaninfo.exe --summary 2>$null' | tr -d '\r' > "$out/vulkaninfo.txt"
grep -E 'deviceName|driverName|apiVersion|driverInfo' "$out/vulkaninfo.txt"
grep -q 'deviceName *= Virtio-GPU Venus (' "$out/vulkaninfo.txt" || fail "no Venus device"
! grep -qi llvmpipe "$out/vulkaninfo.txt" || fail "the host renders in software"

echo "== B: compute"
guest 180 "C:\\selene\\vkfill.exe ${RUNS:-1000}" | tee "$out/vkfill.txt"
grep -q '^PASS' "$out/vkfill.txt" || fail "compute"

echo "== C: vkcube"
desktop 60 'C:\selene\vkcube.exe' -Detach
for _ in $(seq 60); do drawing=$(gpu 0.2); [[ $drawing == *gfx=* ]] && break; done
sleep 0.5; screenshot cube-1; drawing=$(gpu 2); screenshot cube-2
echo "drawing for 2 s:   $drawing"
script 30 'suspend.ps1 -Name vkcube'; sleep 0.5
idle=$(gpu 2); echo "suspended for 2 s: $idle"
script 30 'suspend.ps1 -Name vkcube -Resume'; sleep 0.5
again=$(gpu 2); echo "drawing again:     $again"
guest 20 'Stop-Process -Name vkcube -Force' || fail "vkcube was gone"
[[ $drawing == "clients 1 ms gfx="* && $again == "clients 1 ms gfx="* ]] || fail "no GPU time while drawing"
[[ $idle == "clients 1 ms none" ]] || fail "GPU time while suspended"
different=$(python3 -I "$here/image-diff.py" "$out/cube-1.png" "$out/cube-2.png")
echo "$different pixels differ between the screenshots"; (( different > 5000 )) || fail "the picture did not change"
SECONDS=0; desktop 240 'C:\selene\vkcube.exe --c 1000' || fail "vkcube --c 1000"
echo "vkcube --c 1000 finished cleanly"

echo "== Ten programs killed in the middle"
offset=$(stat -c %s "$log")
script 400 kill-vulkan.ps1 || fail "kill test"
sleep 4 # A context waits up to 3 s for its work.
clean=$(recent | grep -A1 'live process/device/context/queue 1/2/1/1$' | grep -c 'live host context/blob/mapping/aperture page 0/0/0/0$') || true
recent | grep -vE 'QueryAdapterInfo|CreateContext|Validate|SetRootPageTable|SubmitCommand' | sort | uniq -c | sort -rn | head -n 12
[[ $clean -ge 10 ]] || fail "only $clean of 10 kills left nothing behind"
guest 60 'C:\selene\vkfill.exe 30' | tail -n 1
desktop 60 'C:\selene\vkcube.exe --c 200' > /dev/null || fail "vkcube after the kills"
recent | grep 'live' | tail -n 2
echo "PASS: vulkaninfo, compute, vkcube and ten kills"
