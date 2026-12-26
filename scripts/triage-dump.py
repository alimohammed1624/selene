#!/usr/bin/env python3
"""Summarise a Windows kernel minidump: bugcheck, and stack words that point into drivers.
The stack list is a raw scan, so some entries are stale and not real callers."""
import struct, sys

d = open(sys.argv[1], "rb").read()
u32 = lambda o: struct.unpack_from("<I", d, o)[0]
u64 = lambda o: struct.unpack_from("<Q", d, o)[0]
assert d[:8] == b"PAGEDU64", "not a 64-bit kernel dump"
print("bugcheck %#x (%s)" % (u32(0x38), ", ".join("%#x" % u64(0x40 + 8 * i) for i in range(4))))
if u32(0x38) == 0x53454c4e:  # "SELN", see src/kmd/panic.rs
    print("  Rust panic at ...%s:%d:%d" % (struct.pack(">QQ", u64(0x50), u64(0x58)).lstrip(b"\0").decode(), u64(0x40), u64(0x48)))
T = 0x2000
stack, size, drivers, count, top = u32(T + 0x28), u32(T + 0x2c), u32(T + 0x30), u32(T + 0x34), u64(T + 0x48)
def modules(stride):
    out = []
    for i in range(count):
        e = drivers + i * stride
        name = u32(e)
        n = u32(name)
        if not 0 < n < 260: return None
        out.append((u64(e + 8 + 0x30), u32(e + 8 + 0x40), d[name + 4:name + 4 + 2 * n].decode("utf-16-le", "replace")))
    return out
for stride in range(0x80, 0x100, 8):
    try: mods = modules(stride)
    except Exception: continue
    if mods and all(b >> 47 == 0x1ffff and s < 1 << 28 for b, s, _ in mods): break
else: sys.exit("could not read the driver list")
def where(a):
    for b, s, n in mods:
        if b <= a < b + s: return "%s+%#x" % (n, a - b)
for i in range(4):
    if where(u64(0x40 + 8 * i)): print("  parameter %d is %s" % (i + 1, where(u64(0x40 + 8 * i))))
for b, s, n in mods:
    if "selene" in n.lower(): print("  %s at %#x, size %#x" % (n, b, s))
print("  last loaded:", ", ".join(n for _, _, n in mods[-3:]))
for o in range(stack, stack + size - 7, 8):
    w = where(u64(o))
    if w: print("  %#x  %s" % (top + o - stack, w))
