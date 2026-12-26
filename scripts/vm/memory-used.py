#!/usr/bin/env python3
"""How much memory of this computer a VM takes, in GB. Counts the pages that exist
in the VM's memory file, so it doesn't matter which programs use them.
Usage: memory-used.py PID [SECONDS]   (with SECONDS: "time GB CPU-seconds" every 2 s)"""
import os, sys, time

pid = int(sys.argv[1])


def used():
    for name in os.listdir(f"/proc/{pid}/fd"):
        file = f"/proc/{pid}/fd/{name}"
        # The second name is QEMU's own, for VMs from before Selene made the file.
        if os.readlink(file).startswith(("/memfd:selene-memory ", "/memfd:memory-backend-memfd ")):
            return os.stat(file).st_blocks * 512 / (1 << 30)
    sys.exit("this process has no VM memory")


def processor_time():
    fields = open(f"/proc/{pid}/stat").read().rpartition(")")[2].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


if len(sys.argv) == 2:
    print(f"{used():.2f}")
else:
    begin = time.monotonic()
    while (now := time.monotonic() - begin) < float(sys.argv[2]):
        print(f"{now:.1f} {used():.3f} {processor_time():.2f}", flush=True)
        time.sleep(2)
