"""pads.py PAD STEP...: moves a test gamepad. A step is NAME:VALUE or wait:SECONDS."""
import os, struct, sys, time
D = os.environ["RUN"] + "/pads"
KEYS = dict(a=0x130, b=0x131, x=0x133, y=0x134, lb=0x136, rb=0x137, back=0x13a, start=0x13b, home=0x13c, l3=0x13d, r3=0x13e)
AXES = dict(lx=0, ly=1, lt=2, rx=3, ry=4, rt=5, dx=16, dy=17)
fd = os.open(f"{D}/event{90 + int(sys.argv[1])}", os.O_RDWR)
for step in sys.argv[2:]:
    name, value = step.split(":")
    if name == "wait": time.sleep(float(value)); continue
    kind, code = (1, KEYS[name]) if name in KEYS else (3, AXES[name])
    os.write(fd, struct.pack("qqHHi", 0, 0, kind, code, int(value)) + struct.pack("qqHHi", 0, 0, 0, 0, 0))
