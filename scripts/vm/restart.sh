#!/usr/bin/env bash
# Stop the test VM (politely, then by force) and boot it, passing GPU= and the
# other settings of run.sh through.
# Waits until SSH answers.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); vm=${SELENE_VM:?set SELENE_VM to the VM directory}
pid=$(cat "$vm/qemu.pid" 2>/dev/null || true)
if [[ -n $pid ]] && grep -qz selene-test "/proc/$pid/cmdline" 2>/dev/null; then
  timeout 6 "$here/ssh.sh" 'shutdown /s /f /t 0' >/dev/null 2>&1 || true
  for _ in $(seq "${GRACE:-20}"); do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
  if kill -0 "$pid" 2>/dev/null; then echo "forcing power off"; "$here/qmp.py" "$vm/qmp.sock" quit; sleep 1; fi
fi
"$here/run.sh"
SECONDS=0
while (( SECONDS < 400 )); do timeout 4 "$here/ssh.sh" 'exit 0' 2>/dev/null && { echo "VM up"; exit 0; }; sleep 1; done
echo "VM not reachable" >&2; exit 1
