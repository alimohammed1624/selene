#!/usr/bin/env bash
# shellcheck disable=SC2016  # PowerShell expands the guest variables.
# Turn on Driver Verifier's standard settings for both drivers and reboot
# the test VM, or report what it has seen. Restoring "ready" turns it off.
# Usage: verifier.sh on | status
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
case ${1:-} in
  on)
    "$here/ssh.sh" 'verifier /standard /driver selene.sys selene_memory.sys | Out-Null; (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.Ticks' > /tmp/selene-boot.$$
    before=$(tr -d '\r' < /tmp/selene-boot.$$); rm /tmp/selene-boot.$$
    "$here/ssh.sh" 'Restart-Computer -Force' || true
    for _ in $(seq 60); do
      now=$(timeout 5 "$here/ssh.sh" '(Get-CimInstance Win32_OperatingSystem).LastBootUpTime.Ticks' 2>/dev/null | tr -d '\r') || true
      [[ -n $now && $now != "$before" ]] && break; now=; sleep 1
    done
    [[ -n $now ]] || { echo "the VM did not come back" >&2; exit 1; }
    # Windows is busy for a while after booting. Wait for five quick answers.
    quick=0
    for _ in $(seq 60); do
      if timeout 2 "$here/ssh.sh" 'exit 0' 2>/dev/null; then quick=$((quick + 1)); else quick=0; fi
      (( quick < 5 )) || break; sleep 1
    done ;;
  status) ;;
  *) echo "usage: verifier.sh on | status" >&2; exit 2 ;;
esac
"$here/ssh.sh" 'verifier /query | Select-String "selene|Special pool|Pool tracking|Force IRQL|Deadlock|DMA|I/O verif|Security|Miscell|DDI" | Select-Object -First 14 | ForEach-Object { $_.Line.Trim() }
  "Crash dumps: $(@(Get-ChildItem C:\Windows\Minidump\*.dmp -ErrorAction SilentlyContinue).Count)"'
