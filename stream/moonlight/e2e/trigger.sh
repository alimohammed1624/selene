#!/bin/bash
# trigger.sh: half and full presses of both triggers of the second gamepad.
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; net_up; [ -p "$RUN/pads/event90" ] || mkfifo "$RUN/pads/event90" "$RUN/pads/event91"
sleep 60 5<>$RUN/pads/event90 6<>$RUN/pads/event91 & hold=$!
start server on_host e2e/server.sh server; wait_for server ^ready
PADS=1 start client on_host e2e/client.sh stream 127.0.0.1:$PORT Test --720 --display-mode windowed --multi-controller --background-gamepad; wait_for server 'control stream connected' 100; sleep 1.5
for v in 60 128 200 255 0; do python3 e2e/pads.py 1 rt:$v lt:$((255-v)) wait:.1; done; sleep .3
stop client; stop server; stop net; kill $hold
grep 'Gamepad(' $RUN/log/server.log | grep -oE 'index: [0-9]|_trigger: [0-9]+' | paste - - - 
