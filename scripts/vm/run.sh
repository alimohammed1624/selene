#!/usr/bin/env bash
# Boot the test VM headless. Usage: SELENE_VM=<dir> run.sh [extra qemu args]
# SSH: 127.0.0.1:52222. Control: $SELENE_VM/qmp.sock. Errors from QEMU and the
# host's Vulkan side: $SELENE_VM/qemu.log. Set INSTALL=1 for first install,
# GPU=1 to add a virtio-gpu device with Venus beside the basic display. GPU_OPTIONS
# adds to that device, for example ,vectors=0 for line interrupts. HOSTMEM is the
# size of its window for host memory, a power of two (default 16G). It takes address
# space, not memory, and must hold all that games keep mapped. RESOLUTION=2560x1440 changes
# the console from 1280x800.
# SCRATCH=1 leaves the disk alone and puts all changes into a new file that is
# thrown away at the next start. It is also much faster beside other disk users,
# because it never waits for data to be on the disk.
set -euo pipefail
vm=${SELENE_VM:?set SELENE_VM to the VM directory}
media=()
if [[ ${INSTALL:-0} = 1 ]]; then media=(
  -drive "if=none,id=win,media=cdrom,readonly=on,file=$vm/windows.iso" -device ide-cd,bus=ide.0,drive=win,bootindex=1
  -drive "if=none,id=ans,media=cdrom,readonly=on,file=$vm/answer.iso" -device ide-cd,bus=ide.1,drive=ans); fi
gpu=(); display=(-display none); vga=(-vga std)
if [[ -n ${RESOLUTION:-} ]]; then vga=(-device "VGA,vgamem_mb=64,edid=on,xres=${RESOLUTION%x*},yres=${RESOLUTION#*x}"); fi
if [[ ${GPU:-0} = 1 ]]; then
  gpu=(-device "virtio-gpu-gl-pci,blob=on,venus=on,hostmem=${HOSTMEM:-16G}${GPU_OPTIONS:-}")
  display=(-display "egl-headless,rendernode=${SELENE_RENDER_NODE:-/dev/dri/renderD128}"); fi
disk=$vm/disk.qcow2,cache=writeback
if [[ ${SCRATCH:-0} = 1 ]]; then
  qemu-img create -q -f qcow2 -b "$vm/disk.qcow2" -F qcow2 "$vm/scratch.qcow2"; disk=$vm/scratch.qcow2,cache=unsafe; fi
exec qemu-system-x86_64 -name selene-test -machine q35,accel=kvm,smm=off,memory-backend=mem \
  -object memory-backend-memfd,id=mem,size=12G,share=on \
  -cpu host,hv_relaxed,hv_vapic,hv_spinlocks=0x1fff,hv_time,hv_vpindex,hv_synic,hv_stimer \
  -smp 8,sockets=1,cores=8 -m 12G -rtc base=localtime \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd \
  -drive "if=pflash,format=raw,file=$vm/vars.fd" \
  -drive "if=none,id=sys,format=qcow2,discard=unmap,file=$disk" -device nvme,serial=selene0,drive=sys,bootindex=0 \
  -netdev user,id=net,hostfwd=tcp:127.0.0.1:52222-:22 -device e1000e,netdev=net \
  -device qemu-xhci -device usb-tablet "${vga[@]}" "${display[@]}" "${gpu[@]}" \
  -qmp "unix:$vm/qmp.sock,server=on,wait=off" -serial "file:$vm/serial.log" -debugcon "file:$vm/driver.log" \
  -D "$vm/qemu.log" -pidfile "$vm/qemu.pid" -daemonize "${media[@]}" "$@"
