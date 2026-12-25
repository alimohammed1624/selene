#!/usr/bin/env bash
# shellcheck disable=SC2016  # PowerShell expands the guest variables.
# Run after test-vulkan.sh or test-kmd.sh on the test VM: invalid calls are
# refused, Windows recovers from a host that stops answering, and the adapter
# can be disabled while programs use it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..; vm=${SELENE_VM:?set SELENE_VM to the VM directory}
log=$vm/driver.log; out=$root/build/vulkan-test; mkdir -p "$out"
guest() { timeout "$1" "$here/ssh.sh" "$2; exit \$LASTEXITCODE"; }
fail() { echo "FAIL: $*"; tail -n 20 "$log"; exit 1; }
"$here/ssh.sh" --put "$root"/build/kmd/misuse.exe "$root"/build/vulkan/out/* "$here"/{run-desktop,cycle-device}.ps1

echo "== Invalid calls"
guest 90 'C:\selene\misuse.exe' | tee "$out/misuse.txt" | grep -v '^refused' || true
grep -q '^PASS' "$out/misuse.txt" || fail "misuse"
echo "$(grep -c '^refused' "$out/misuse.txt") kinds refused"

echo "== The host stops answering"
# Freeze the VM's own render process for one program's context.
server=$(pgrep -P "$(<"$vm/qemu.pid")" -x virgl_render_se)
offset=$(stat -c %s "$log")
guest 60 'C:\selene\vkfill.exe --loop' > "$out/frozen.txt" & client=$!
for _ in $(seq 100); do context=$(pgrep -P "$server" | head -n 1) && [[ -n $context ]] && break; sleep 0.1; done
for _ in $(seq 100); do grep -q 'First run' "$out/frozen.txt" && break; sleep 0.1; done
kill -STOP "$context"; SECONDS=0
wait "$client" && fail "the program did not notice"
tail -n 1 "$out/frozen.txt"; echo "it ended after $SECONDS s"
grep -q 'vkWaitForFences: -4' "$out/frozen.txt" || fail "expected VK_ERROR_DEVICE_LOST"
! kill -0 "$context" 2>/dev/null || fail "the host context is still there"
tail -c +$((offset + 1)) "$log" | grep -aE 'ResetHwEngine|InvalidateHwContext|unanswered|live'
tail -c +$((offset + 1)) "$log" | grep -aq 'live host context/blob/mapping/aperture page 0/0/0/0' || fail "something was left behind"
guest 60 'C:\selene\vkfill.exe 30' | tail -n 1

echo "== Disable and enable"
guest 120 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\selene\cycle-device.ps1' || fail "device cycles"
echo "PASS: invalid calls, a silent host and five device cycles"
