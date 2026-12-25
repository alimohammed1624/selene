#!/usr/bin/env bash
# Copy the newest crash dump from the test VM and summarise it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..; vm=${SELENE_VM:?set SELENE_VM to the VM directory}
mkdir -p "$root/build/dump"
SECONDS=0
while (( SECONDS < 40 )); do
  name=$(timeout 6 "$here/ssh.sh" '(Get-ChildItem C:\Windows\Minidump\*.dmp -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 1).Name' 2>/dev/null | tr -d '\r\n') && [[ -n $name ]] && break; sleep 2; done
[[ -n ${name:-} ]] || { echo "no crash dump"; exit 1; }
scp -q -P 52222 -i "$vm/id" -o BatchMode=yes -o LogLevel=ERROR -o "UserKnownHostsFile=$vm/known_hosts" "selene@127.0.0.1:C:/Windows/Minidump/$name" "$root/build/dump/crash.dmp"
python3 -I "$root/scripts/triage-dump.py" "$root/build/dump/crash.dmp"
