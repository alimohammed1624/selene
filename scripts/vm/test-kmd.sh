#!/usr/bin/env bash
# Install the display driver in a VM restored from the "ready" snapshot and check
# that Windows lists the adapter. DISCARDS VM changes unless KEEP=1. Needs
# build-kmd.sh and build-mesa.sh.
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
"$here/ssh.sh" --put "$root"/build/kmd/selene.{sys,inf} "$root"/build/mesa/out/v* "$root/build/kmd/adapters.exe" "$here/install-driver.ps1"
timeout 180 "$here/ssh.sh" 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\selene\install-driver.ps1 -Name selene' 2>&1 | tail -3
# Windows can take a minute to check a program that it has not seen before.
timeout 150 "$here/ssh.sh" 'C:\selene\adapters.exe; exit $LASTEXITCODE'; rc=$?
timeout 60 "$here/ssh.sh" 'Get-WinEvent -LogName Microsoft-Windows-DxgKrnl-Admin -MaxEvents 3 -ErrorAction SilentlyContinue | ForEach-Object { "windows: {0:HH:mm:ss} {1}" -f $_.TimeCreated, $_.Message }'
echo "-- driver log"; tr -d '\000' < "$vm/driver.log" | uniq -c | head -n 80
exit $rc
