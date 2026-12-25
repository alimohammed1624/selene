#!/usr/bin/env bash
# shellcheck disable=SC2016  # PowerShell expands the guest variables.
# Run after test-kmd.sh on the test VM. For TDR, build with STALL_ONCE=1
# and pass --stall-once here before the first user submission.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
log=${SELENE_VM:?set SELENE_VM to the VM directory}/driver.log
[[ $# == 0 || ( $# == 1 && $1 == --stall-once ) ]] || exit 2
"$here/ssh.sh" --put "$here/../../build/kmd/hwqueue.exe" "$here/kill-hwqueue.ps1"

# Use byte offsets because QEMU keeps the same log open across reinstalls.
offset=$(stat -c %s "$log")
recent() { tail -c +$((offset+1)) "$log"; }
if [[ ${1:-} == --stall-once ]]; then
  # Both invocations use the same SSH session. A reboot breaks the test.
  timeout 60 "$here/ssh.sh" '
    $output = C:\selene\hwqueue.exe --single
    $rc = $LASTEXITCODE
    "Stalled client (expected device loss): $output"
    if ($rc -ne 1 -or !($output -match "wait=0 target=1 mapped=18446744073709551615")) { exit 1 }
    C:\selene\hwqueue.exe; exit $LASTEXITCODE'
  recent
  for message in 'deliberately stalled at 0' 'ResetHwEngine 0' 'InvalidateHwContext 0' 'submitted 1 completed 0'; do
    recent | grep -F "$message" >/dev/null
  done
else
  timeout 90 "$here/ssh.sh" 'C:\selene\hwqueue.exe; exit $LASTEXITCODE'
  recent
fi
recent | grep -E 'submitted 1000 completed 1000 peak [3-8]$' >/dev/null
timeout 60 "$here/ssh.sh" 'C:\selene\hwqueue.exe --reject; exit $LASTEXITCODE'
offset=$(stat -c %s "$log")
timeout 180 "$here/ssh.sh" 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\selene\kill-hwqueue.ps1; exit $LASTEXITCODE'
recent | grep -E 'DestroyHwQueue|live process'
[[ $(recent | grep -c 'live process/device/context/queue 1/2/1/1$') == 10 ]]
[[ $(recent | grep -c 'DestroyHwQueue: submitted [1-9]') == 10 ]]
timeout 90 "$here/ssh.sh" 'C:\selene\hwqueue.exe; exit $LASTEXITCODE'
echo 'PASS: queue progress, monitored signals, invalid payload and ten forced exits'
