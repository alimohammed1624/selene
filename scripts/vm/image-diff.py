#!/usr/bin/env python3
"""Count the pixels that differ between two PNG screenshots from QEMU."""
import struct, sys, zlib

def pixels(path):
    data = open(path, "rb").read()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    at, packed = 8, b""
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        if kind == b"IHDR": width, height, depth, colour, _, _, interlaced = struct.unpack_from(">IIBBBBB", data, at + 8)
        if kind == b"IDAT": packed += data[at + 8:at + 8 + size]
        at += size + 12
    assert depth == 8 and colour in (2, 6) and not interlaced, "unexpected PNG format"
    step = 3 if colour == 2 else 4
    raw, stride, rows, last = zlib.decompress(packed), width * step, [], bytes(width * step)
    for y in range(height):
        kind, row = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for x in range(stride) if kind else ():
            left = row[x - step] if x >= step else 0
            corner = last[x - step] if x >= step else 0
            if kind == 1: guess = left
            elif kind == 2: guess = last[x]
            elif kind == 3: guess = (left + last[x]) // 2
            else: guess = min((left, last[x], corner), key=lambda v: abs(left + last[x] - corner - v))
            row[x] = (row[x] + guess) & 255
        rows.append(bytes(row)); last = row
    return width, height, step, b"".join(rows)

a, b = pixels(sys.argv[1]), pixels(sys.argv[2])
assert a[:3] == b[:3], "different sizes"
step = a[2]
print(sum(a[3][i:i + step] != b[3][i:i + step] for i in range(0, len(a[3]), step)))
