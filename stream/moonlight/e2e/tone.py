"""tone.py FILE [WINDOW_MS]: how clean is the recorded 440 Hz tone? Prints, per window, noise in dB
below the tone, then a summary. A lost packet that isn't repaired leaves a clear trace."""
import sys, numpy as np
a = np.fromfile(sys.argv[1], np.int16).astype(float); w = int(float(sys.argv[2]) * 48) if len(sys.argv) > 2 else 24000
t = np.arange(480); base = np.stack([np.sin(2*np.pi*440*t/48000), np.cos(2*np.pi*440*t/48000), np.ones(480)], 1); pinv = np.linalg.pinv(base)
n = len(a)//480; b = a[:n*480].reshape(n, 480); c = b @ pinv.T; rest = ((b - c @ base.T)**2).mean(1); level = np.hypot(c[:,0], c[:,1])
k = w//480; m = n//k
db = [10*np.log10((level[i*k:(i+1)*k]**2/2).mean()/(rest[i*k:(i+1)*k].mean()+1e-9)+1e-9) if level[i*k:(i+1)*k].mean() > 500 else float('nan') for i in range(m)]
print(' '.join('--' if x != x else f'{x:.0f}' for x in db))
bad = ((10*np.log10(level**2/2/(rest+1e-9)+1e-9) < 25) & (level > 500)) | (level < 2000)
on = np.flatnonzero(level > 5000); inside = slice(on[0], on[-1]+1) if len(on) else slice(0, 0)
print(f"tone {len(on)/100:.1f} s, damaged 10-ms pieces inside: {int(bad[inside].sum())} of {on[-1]+1-on[0] if len(on) else 0}")
