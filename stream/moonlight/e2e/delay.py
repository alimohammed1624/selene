"""delay.py SECONDS FPS NODE: reads the frame number (steady clock in frames) from the hidden screen
and prints how old the picture is: median, 95 %, and slope. Needs a full-screen stream."""
import os, subprocess, sys, time, numpy as np
seconds, fps, node = float(sys.argv[1]), int(sys.argv[2]), sys.argv[3]; W, H, C = 1280, 720, 32
r, w = os.pipe()
p = subprocess.Popen(['gst-launch-1.0', '-q', 'pipewiresrc', f'path={node}', '!', f'video/x-raw,format=BGRx,width={W},height={H}', '!', 'fdsink', f'fd={w}', 'sync=false'], pass_fds=[w], stdout=subprocess.DEVNULL)
os.close(w); f = os.fdopen(r, 'rb', buffering=0); end = time.monotonic() + seconds; got = []; seen = set(); torn = 0
x = (W - 32 * C) // 2 + C // 2 + np.arange(32) * C; y = H // 2 + C // 2
while time.monotonic() < end:
    buf = bytearray()
    while len(buf) < W * H * 4:
        part = f.read(W * H * 4 - len(buf))
        if not part: break
        buf += part
    if len(buf) < W * H * 4: break
    now = time.monotonic(); row = np.frombuffer(buf, np.uint8).reshape(H, W, 4)[y, x, 1]
    v = int(''.join('1' if b > 128 else '0' for b in row), 2); n, s = v >> 8, v & 255
    if sum(n.to_bytes(4, 'big')) & 255 != s: torn += 1; continue
    if n in seen: continue
    seen.add(n); got.append((now, ((now * fps - n) % (1 << 24)) / fps * 1000))
p.terminate()
a = np.array(got)
if len(a) < 10: print('too few pictures', len(a), 'unreadable', torn); sys.exit(1)
print(f'{a[0,0]:.0f} pictures {len(a)} of {int((a[-1,0]-a[0,0])*fps)+1} unreadable {torn} delay ms median {np.median(a[:,1]):.1f} p95 {np.percentile(a[:,1],95):.1f} max {a[:,1].max():.1f}')
