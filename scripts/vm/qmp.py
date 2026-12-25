#!/usr/bin/env python3
"""Small QMP client: qmp.py SOCKET key KEY... | screenshot FILE.png | status | powerdown | quit"""
import json, os, socket, sys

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
    elif action == "screenshot":
        call("screendump", filename=os.path.abspath(args[0]), format="png")
    elif action == "status": print(call("query-status")["status"])
    elif action == "powerdown": call("system_powerdown")
    elif action == "quit": call("quit")
    else: sys.exit(__doc__)
main()
