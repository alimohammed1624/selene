#!/usr/bin/env python3
"""GPU time used by this VM's own Venus render processes, from the kernel's
per-client DRM counters. Other users of the same GPU are not included.
Usage: gpu-time.py QEMU_PID [SECONDS]   (with SECONDS, prints the increase over that time)"""
import glob, os, re, sys, time

def children(pid):
    found = []
    for path in glob.glob(f"/proc/{pid}/task/*/children"):
        try: found += [int(p) for p in open(path).read().split()]
        except OSError: pass
    return found + [p for child in found for p in children(child)]

def engines(pid):
    """Nanoseconds per engine. Descriptors can share a client, so count each once."""
    clients = {}
    for process in children(pid):
        try:
            if os.path.basename(os.readlink(f"/proc/{process}/exe")) != "virgl_render_server": continue
            files = os.listdir(f"/proc/{process}/fdinfo")
        except OSError: continue
        for name in files:
            try: text = open(f"/proc/{process}/fdinfo/{name}").read()
            except OSError: continue
            client = re.search(r"^drm-client-id:\s*(\d+)", text, re.M)
            if client:
                clients[client[1]] = {e: int(ns) for e, ns in re.findall(r"^drm-engine-(\S+):\s*(\d+) ns", text, re.M)}
    total = {}
    for client in clients.values():
        for engine, ns in client.items(): total[engine] = total.get(engine, 0) + ns
    return len(clients), total

def main():
    pid = int(sys.argv[1])
    clients, before = engines(pid)
    if len(sys.argv) > 2:
        time.sleep(float(sys.argv[2]))
        clients, after = engines(pid)
        before = {e: after[e] - before.get(e, 0) for e in after}
    busy = {e: f"{ns / 1e6:.3f}" for e, ns in sorted(before.items()) if ns}
    print(f"clients {clients} ms " + (" ".join(f"{e}={ms}" for e, ms in busy.items()) or "none"))
main()
