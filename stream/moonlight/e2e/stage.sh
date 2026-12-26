#!/bin/bash
# stage.sh: private PipeWire and a hidden screen (gamescope without output). Runs until ended.
. "$(dirname "$0")/env.sh"
trap 'for n in gamescope pulse wireplumber pipewire; do stop $n; done; rm -f "$RUN/display"' EXIT; trap exit TERM INT
rm -f "$RUN/display"
start pipewire sealed pipewire; sleep .5
start wireplumber sealed dbus-run-session wireplumber -p policy
start pulse sealed pipewire-pulse; sleep .7
sealed pactl load-module module-null-sink sink_name=client rate=48000 channels=2 >/dev/null
start gamescope sealed gamescope --backend headless -W "${W:-1280}" -H "${H:-720}" -w "${W:-1280}" -h "${H:-720}" -r 120 -- sh -c "echo \$DISPLAY > $RUN/display; exec sleep infinity"
wait
