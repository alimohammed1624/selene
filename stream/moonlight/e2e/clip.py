"""clip.py TEXT: owns the clipboard of the hidden screen until it is ended."""
import sys
from Xlib import X, Xatom, display
from Xlib.protocol import event
d = display.Display(); w = d.screen().root.create_window(0, 0, 1, 1, 0, 0)
clip, utf8, targets = map(d.intern_atom, ("CLIPBOARD", "UTF8_STRING", "TARGETS"))
w.set_selection_owner(clip, X.CurrentTime); d.sync()
while True:
    e = d.next_event()
    if e.type != X.SelectionRequest: continue
    prop = e.property or e.target
    if e.target == targets: e.requestor.change_property(prop, Xatom.ATOM, 32, [targets, utf8])
    elif e.target == utf8: e.requestor.change_property(prop, utf8, 8, sys.argv[1].encode())
    else: prop = X.NONE
    e.requestor.send_event(event.SelectionNotify(time=e.time, requestor=e.requestor, selection=e.selection, target=e.target, property=prop)); d.flush()
