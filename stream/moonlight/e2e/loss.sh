#!/bin/bash
# loss.sh PERCENT SECONDS [server options]: a stream through the relay that loses packets.
# Prints what the relay lost and what Moonlight says it missed. LANE, SEED, FPS, KBPS, CODEC, MOON (options).
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; percent=$1 seconds=$2; shift 2; net_up; sink
start server on_host e2e/server.sh server --bind 127.0.0.2 "$@"; wait_for server ^ready || exit 1
start relay on_host crate/target/release/examples/lossy_relay 127.0.0.1 127.0.0.2 $PORT $percent ${SEED:-1}; wait_for relay ^ready || exit 1
start client on_host e2e/client.sh stream 127.0.0.1:$PORT Test --720 --fps ${FPS:-60} --bitrate ${KBPS:-10000} --video-codec ${CODEC:-H.264} --display-mode windowed --performance-overlay --no-vsync --no-mute-on-focus-loss $MOON
wait_for server 'audio client found' 100
[ -n "$RECORD" ] && own_sound; [ -n "$RECORD" ] && start record sealed parecord -d "client$LANE.monitor" --format=s16le --rate=48000 --channels=1 --raw "$RECORD"
sleep "$seconds"; [ -n "$RECORD" ] && stop record
stop client; tail -1 $RUN/log/relay.log; stop relay; stop server; stop net
echo "server: frames $(awk '/stats/{n+=$4*5} END{print n}' $RUN/log/server.log), key frame requests $(grep -c keyframe $RUN/log/server.log)"
sed -n '/[Gg]lobal video stats/,$p' $RUN/log/client.log | grep -v FFmpeg | head -14
