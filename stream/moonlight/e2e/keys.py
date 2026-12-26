"""keys.py STEP...: mouse and keys on the hidden screen (XTEST).
Steps: move:DX,DY  at:X,Y  click:BUTTON  down:KEY  up:KEY  key:KEY  wait:SECONDS"""
import sys, time
from Xlib import X, XK, display
from Xlib.ext import xtest
d = display.Display()
code = lambda name: d.keysym_to_keycode(XK.string_to_keysym(name))
for step in sys.argv[1:]:
    what, value = step.split(":")
    if what == "wait": time.sleep(float(value))
    elif what == "move": x, y = map(int, value.split(",")); xtest.fake_input(d, X.MotionNotify, True, x=x, y=y)
    elif what == "at": x, y = map(int, value.split(",")); xtest.fake_input(d, X.MotionNotify, False, x=x, y=y)
    elif what == "click": xtest.fake_input(d, X.ButtonPress, int(value)); d.sync(); time.sleep(.03); xtest.fake_input(d, X.ButtonRelease, int(value))
    elif what in ("down", "key"): xtest.fake_input(d, X.KeyPress, code(value))
    if what == "key": d.sync(); time.sleep(.03)
    if what in ("up", "key"): xtest.fake_input(d, X.KeyRelease, code(value))
    d.sync(); time.sleep(.02)
