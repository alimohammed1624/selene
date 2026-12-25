#!/usr/bin/env bash
# Run the probe in a VM restored from the "ready" snapshot. DISCARDS changes
# made inside the VM since then, unless KEEP=1 reuses the running VM.
# Usage: test-probe.sh [sessions] [cycles]
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..; vm=${SELENE_VM:?set SELENE_VM to the VM directory}
if [[ ${KEEP:-0} != 1 ]]; then
pid=$(cat "$vm/qemu.pid" 2>/dev/null || true)
if [[ -n $pid ]] && grep -qz selene-test "/proc/$pid/cmdline" 2>/dev/null; then
  "$here/qmp.py" "$vm/qmp.sock" quit; while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done; fi
qemu-img snapshot -a ready "$vm/disk.qcow2" || exit 1
GPU=1 "$here/restart.sh" || exit 1
fi
: > "$vm/driver.log"
"$here/ssh.sh" --put "$root"/build/probe/selene_probe.{sys,inf} "$root/build/probe/probe_test.exe" "$here/install-driver.ps1"
timeout 30 "$here/ssh.sh" 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\selene\install-driver.ps1 -Name selene_probe' 2>&1 | tail -3
grep -qE 'ready, aperture' "$vm/driver.log" || { echo "-- device did not start; driver log:"; cat "$vm/driver.log"; exit 1; }
timeout 60 "$here/ssh.sh" "C:\\selene\\probe_test.exe ${1:-3} ${2:-1000}; exit \$LASTEXITCODE"; rc=$?
echo "-- driver log"; tail -n 40 "$vm/driver.log"
exit $rc
