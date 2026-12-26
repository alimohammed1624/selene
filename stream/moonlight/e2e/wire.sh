#!/bin/bash
# wire.sh: Moonlight on "another computer" (10.77.0.2) with the default policy. Records every packet on
# the cable, then checks them. For comparison, "plain" records a client on the same computer.
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; export SELENE_LAB="dump=1"
rm -rf "$RUN/state"; net_up; how=${1:-other}
if [ "$how" = plain ]; then bind=127.0.0.1 near=on_host dev=lo; else bind=10.77.0.1 near=on_guest dev=cable; fi
cp -r "$STAGE/state" "$RUN/state"
start server on_host e2e/server.sh server --bind $bind; wait_for server ^ready || exit 1
start capture on_host dumpcap -q -i $dev -w /tmp/selene-wire-$$.pcapng; sleep 1
PADS='' start client $near e2e/client.sh stream $bind:$PORT Test --720 --fps 60 --bitrate 5000 --display-mode windowed
wait_for server 'audio client found' 100; sleep 1; sealed env DISPLAY="$(cat "$STAGE/display")" python3 e2e/keys.py key:h key:i move:9,9; sleep 1.5
stop client; stop capture; stop server; stop net; mv /tmp/selene-wire-$$.pcapng "$RUN/wire.pcapng"
grep -oE 'video_encrypted.*' $RUN/log/server.log | head -1
python3 -I e2e/wire.py "$RUN/wire.pcapng" "$RUN/log/server.log" $PORT
