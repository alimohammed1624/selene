#!/usr/bin/env python3
"""Small QMP client: qmp.py SOCKET key KEY... | click X Y | screenshot FILE.png | hmp COMMAND | status | powerdown | quit"""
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
    elif action == "click":             # pixel position on the 1280x800 console
        x, y = (int(v) * 32767 // size for v, size in zip(args, (1280, 800)))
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
