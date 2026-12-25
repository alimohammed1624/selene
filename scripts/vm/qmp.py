#!/usr/bin/env python3
"""Small QMP client: qmp.py SOCKET key KEY... | hold SECONDS KEY... | click X Y [WIDTHxHEIGHT]
| look DX DY SECONDS | press left|right SECONDS | screenshot FILE.png | hmp COMMAND | status | powerdown | quit
X and Y are pixels on the console, 1280x800 unless given. look moves the mouse by that much in all."""
import json, os, socket, sys, time

def main():
    path, action, *args = sys.argv[1:]
    sock = socket.socket(socket.AF_UNIX); sock.settimeout(20); sock.connect(path)
    stream = sock.makefile("rw")
    json.loads(stream.readline())
    def call(command, **arguments):
        stream.write(json.dumps({"execute": command, "arguments": arguments}) + "\n"); stream.flush()
        while True:
            reply = json.loads(stream.readline())
            if "error" in reply: sys.exit(reply["error"]["desc"])
            if "return" in reply: return reply["return"]
    call("qmp_capabilities")
    if action == "key":
        call("send-key", keys=[{"type": "qcode", "data": k} for k in args])
    elif action == "hold":
        for down in (True, False):
            call("input-send-event", events=[{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": k}}} for k in args[1:]])
            if down: time.sleep(float(args[0]))
    elif action == "look":
        steps = max(1, round(float(args[2]) * 60)); done = [0, 0]
        for step in range(1, steps + 1):
            move = [int(v) * step // steps - d for v, d in zip(args, done)]
            done = [d + m for d, m in zip(done, move)]
            call("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in zip("xy", move)])
            time.sleep(1 / 60)
    elif action == "press":
        for down in (True, False):
            call("input-send-event", events=[{"type": "btn", "data": {"button": args[0], "down": down}}])
            if down: time.sleep(float(args[1]))
    elif action == "click":
        size = args[2].split("x") if len(args) > 2 else (1280, 800)
        x, y = (int(v) * 32767 // int(size) for v, size in zip(args, size))
        call("input-send-event", events=[{"type": "abs", "data": {"axis": a, "value": v}} for a, v in (("x", x), ("y", y))])
        for down in (True, False):
            call("input-send-event", events=[{"type": "btn", "data": {"button": "left", "down": down}}])
            time.sleep(0.1)
    elif action == "screenshot":
        call("screendump", filename=os.path.abspath(args[0]), format="png")
    elif action == "hmp": print(call("human-monitor-command", **{"command-line": " ".join(args)}))
    elif action == "status": print(call("query-status")["status"])
    elif action == "powerdown": call("system_powerdown")
    elif action == "quit": call("quit")
    else: sys.exit(__doc__)
main()
