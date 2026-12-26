"""beep.py SOURCE SECONDS: the server beeps at the start of every second of the steady clock; how late does it come out?"""
import subprocess, sys, time, numpy as np
p = subprocess.Popen(['parecord', '-d', sys.argv[1], '--format=s16le', '--rate=48000', '--channels=1', '--raw', '--latency-msec=5'], stdout=subprocess.PIPE, bufsize=0)
end = time.monotonic() + float(sys.argv[2]) + .5; parts, offs, n = [], [], 0
while time.monotonic() < end:
    d = p.stdout.read(960)
    if not d: break
    if len(d) % 2: d += p.stdout.read(1)
    n += len(d) // 2; parts.append(d); offs.append(time.monotonic() - n / 48000)
p.terminate(); a = np.frombuffer(b''.join(parts), np.int16).astype(float); start = min(offs)
k = 48; m = len(a) // k; t = np.arange(k * 4) / 48000; tone = np.exp(-2j * np.pi * 3000 * t)
e = np.array([abs(a[i*k:(i+4)*k] @ tone) / (2 * k) for i in range(m - 4)]); on = np.flatnonzero((e[1:] > 3000) & (e[:-1] <= 3000)) + 1
late = [((start + i / 1000 + .002) % 1) * 1000 for i in on]
print(f'sound delay ms {" ".join(f"{x:.0f}" for x in late)}' if late else 'no beep heard')
