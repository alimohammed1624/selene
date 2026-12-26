#!/usr/bin/env bash
# shellcheck disable=SC2016  # PowerShell expands the guest variables.
# The driver that gives unused memory back to Linux, in a VM restored to "ready":
# memory goes back, programs get it again at once, and the driver can be stopped,
# started and replaced. DISCARDS VM changes unless KEEP=1. Needs build-kmd.sh and
# build-memory.sh. MEMORY sets the VM's size (default 16G).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..; vm=${SELENE_VM:?set SELENE_VM to the VM directory}
export MEMORY=${MEMORY:-16G}; size=${MEMORY%G}
fail() { echo "FAIL: $*"; tr -d '\000' < "$vm/driver.log" | tail -n 20; exit 1; }
guest() { timeout "$1" "$here/ssh.sh" "$2; exit \$LASTEXITCODE" | tr -d '\r'; }
used() { "$here/memory-used.py" "$(<"$vm/qemu.pid")"; }
install() { guest 120 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\selene\install-driver.ps1 -Name selene_memory' | grep '^Selene Memory' || fail "installing the driver"; }
# An idle Windows ends at about 4 of 16 GB. After its first start it is busy for a
# long time and keeps files cached, so this only asks for 60%. Without the driver
# it is 100% within a minute.
settle() { for _ in $(seq 120); do now=$(used); awk "BEGIN { exit !($now < $size * 0.6) }" && return; sleep 1; done; fail "Windows still takes $now GB"; }

if [[ ${KEEP:-0} != 1 ]]; then
  if [[ -S $vm/qmp.sock ]]; then "$here/qmp.py" "$vm/qmp.sock" quit > /dev/null 2>&1 || true; sleep 1; fi
  qemu-img snapshot -a ready "$vm/disk.qcow2"
  "$here/restart.sh"
  # As setup/guest/install-drivers.ps1 does, see there.
  guest 60 '$computer = Get-CimInstance Win32_ComputerSystem; $size = [uint32][math]::Ceiling($computer.TotalPhysicalMemory / 1MB)
    Set-CimInstance -InputObject $computer -Property @{ AutomaticManagedPagefile = $false }
    $file = Get-CimInstance Win32_PageFileSetting | Select-Object -First 1
    if (-not $file) { $file = New-CimInstance Win32_PageFileSetting -Property @{ Name = "C:\pagefile.sys" } }
    Set-CimInstance -InputObject $file -Property @{ InitialSize = $size; MaximumSize = 2 * $size }'
  GRACE=90 "$here/restart.sh"
fi
"$here/ssh.sh" --put "$root"/build/memory/selene_memory.{sys,inf} "$root/build/kmd/memory.exe" "$here"/{install-driver,cycle-memory}.ps1

echo "== Memory goes back to Linux"
echo "before: $(used) GB"; install; settle; echo "after: $(used) GB"

echo "== A program wants three quarters of the memory at once"
for threads in 8 1 8; do
  settle; echo "$threads threads, from $(used) GB:"
  guest 90 "C:\\selene\\memory.exe $((size * 3 / 4)) $threads" || fail "the program did not get its memory"
done

echo "== Disable and enable"
guest 300 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\selene\cycle-memory.ps1' || fail "device cycles"
echo "== Replace the driver while it holds memory"
settle; install; settle; echo "after: $(used) GB"
[[ $("$here/ssh.sh" '@(Get-ChildItem C:\Windows\Minidump\*.dmp -ErrorAction SilentlyContinue).Count' | tr -d '\r') == 0 ]] || fail "Windows crashed"
echo "PASS: memory goes back, returns at once, and survives device cycles and an update"
