#!/usr/bin/env bash
# Boot the test VM headless. Usage: SELENE_VM=<dir> run.sh [extra qemu args]
# SSH: 127.0.0.1:52222. Control: $SELENE_VM/qmp.sock. Set INSTALL=1 for first install,
# GPU=1 to add a virtio-gpu device with Venus beside the basic display. GPU_OPTIONS
# adds to that device, for example ,vectors=0 for line interrupts.
set -euo pipefail
vm=${SELENE_VM:?set SELENE_VM to the VM directory}
media=()
if [[ ${INSTALL:-0} = 1 ]]; then media=(
  -drive "if=none,id=win,media=cdrom,readonly=on,file=$vm/windows.iso" -device ide-cd,bus=ide.0,drive=win,bootindex=1
  -drive "if=none,id=ans,media=cdrom,readonly=on,file=$vm/answer.iso" -device ide-cd,bus=ide.1,drive=ans); fi
gpu=(); display=(-display none)
if [[ ${GPU:-0} = 1 ]]; then
  gpu=(-device "virtio-gpu-gl-pci,blob=on,venus=on,hostmem=512M${GPU_OPTIONS:-}")
  display=(-display "egl-headless,rendernode=${SELENE_RENDER_NODE:-/dev/dri/renderD128}"); fi
exec qemu-system-x86_64 -name selene-test -machine q35,accel=kvm,smm=off,memory-backend=mem \
  -object memory-backend-memfd,id=mem,size=12G,share=on \
  -cpu host,hv_relaxed,hv_vapic,hv_spinlocks=0x1fff,hv_time,hv_vpindex,hv_synic,hv_stimer \
  -smp 8,sockets=1,cores=8 -m 12G -rtc base=localtime \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd \
  -drive "if=pflash,format=raw,file=$vm/vars.fd" \
  -drive "if=none,id=sys,format=qcow2,discard=unmap,file=$vm/disk.qcow2" -device nvme,serial=selene0,drive=sys,bootindex=0 \
  -netdev user,id=net,hostfwd=tcp:127.0.0.1:52222-:22 -device e1000e,netdev=net \
  -device qemu-xhci -device usb-tablet -vga std "${display[@]}" "${gpu[@]}" \
  -qmp "unix:$vm/qmp.sock,server=on,wait=off" -serial "file:$vm/serial.log" -debugcon "file:$vm/driver.log" \
  -pidfile "$vm/qemu.pid" -daemonize "${media[@]}" "$@"
