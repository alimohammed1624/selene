#!/bin/bash
# input.sh: keyboard, mouse, two gamepads with vibration, and text, through the real Moonlight.
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; net_up
rm -f run/pads/rumble.log; : > run/pads/rumble.log
xt() { sealed env DISPLAY="$(cat "$STAGE/display")" python3 "$@"; }
start server on_host e2e/server.sh server $SERVER
for _ in $(seq 30); do grep -q '^ready' run/log/server.log && break; sleep .1; done
sleep 600 5<>run/pads/event90 6<>run/pads/event91 & hold=$!
play() { PADS=1 start client on_host e2e/client.sh stream 127.0.0.1:$PORT Test --720 --fps 60 --bitrate 10000 --display-mode borderless --multi-controller --background-gamepad "$@"
  for _ in $(seq 60); do grep -q 'control stream connected' run/log/server.log && break; sleep .1; done; sleep 2; }
mark() { echo "== $*" >> run/log/server.log; }
play --no-absolute-mouse
mark relative mouse; xt e2e/keys.py move:15,-7 wait:.1 click:1 click:3 click:4 click:5 click:6 click:8
mark keys; xt e2e/keys.py key:a down:Shift_L key:b up:Shift_L key:F5 key:Left key:eacute
mark text; start clip sealed env DISPLAY="$(cat "$STAGE/display")" python3 e2e/clip.py 'Grüße 漢 😀'; sleep .4
xt e2e/keys.py down:Control_L down:Alt_L down:Shift_L key:v up:Shift_L up:Alt_L up:Control_L wait:.3; stop clip
mark pads; python3 e2e/pads.py 0 a:1 lx:20000 ly:-9000 lt:255 wait:.1; python3 e2e/pads.py 1 b:1 rx:-12345 rt:128 dx:1 wait:.1
echo "rumble 0 50000 1000" > run/server.in; echo "rumble 1 300 65535" > run/server.in; sleep .3
echo "rumble 0 0 0" > run/server.in; echo "rumble 1 0 0" > run/server.in; sleep .3
python3 e2e/pads.py 0 a:0 lx:0 ly:0 lt:0; python3 e2e/pads.py 1 b:0 rx:0 rt:0 dx:0 wait:.1
stop client; sleep .5; cp run/log/server.log run/log/server-relative.log; stop server
start server on_host e2e/server.sh server $SERVER; sleep 1
mark absolute mouse; play --absolute-mouse; xt e2e/keys.py at:320,180 wait:.1 at:1279,719 wait:.1 at:0,0 wait:.1; stop client; sleep .3
stop server; kill $hold
echo "=== relative run"; cat run/log/server-relative.log; echo "=== absolute run"; cat run/log/server.log; echo "=== vibration at the client"; cat run/pads/rumble.log
