#!/usr/bin/env bash
# Run a PowerShell command in the test VM, or copy: ssh.sh --put FILE... (to C:\selene)
set -euo pipefail
vm=${SELENE_VM:?set SELENE_VM to the VM directory}
opts=(-i "$vm/id" -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=$vm/known_hosts" -o LogLevel=ERROR)
if [[ ${1:-} = --put ]]; then shift; exec scp -q -P 52222 "${opts[@]}" "$@" 'selene@127.0.0.1:C:/selene/'; fi
exec ssh -p 52222 "${opts[@]}" selene@127.0.0.1 "$@"
