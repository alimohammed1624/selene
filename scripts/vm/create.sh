#!/usr/bin/env bash
# Prepare a disposable Windows test VM. Usage: SELENE_VM=<dir> create.sh <windows.iso>
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); vm=${SELENE_VM:?set SELENE_VM to the VM directory}; iso=$(realpath "$1")
[[ ! -e $vm/disk.qcow2 ]] || { echo "refusing to overwrite $vm/disk.qcow2" >&2; exit 1; }
umask 077; mkdir -p "$vm/answer"
ln -sfn "$iso" "$vm/windows.iso"
[[ -f $vm/id ]] || ssh-keygen -q -t ed25519 -N '' -C selene-test-vm -f "$vm/id"
[[ -f $vm/password ]] || printf 'Aa1%s\n' "$(openssl rand -hex 12)" > "$vm/password"
sed "s/@PASSWORD@/$(<"$vm/password")/g" "$here/autounattend.xml.in" > "$vm/answer/autounattend.xml"
cp "$here/selene-setup.ps1" "$vm/id.pub" "$vm/answer/"
xorriso -as mkisofs -quiet -J -r -V SELENE -o "$vm/answer.iso" "$vm/answer"
cp /usr/share/edk2/x64/OVMF_VARS.4m.fd "$vm/vars.fd"
qemu-img create -q -f qcow2 "$vm/disk.qcow2" 80G
