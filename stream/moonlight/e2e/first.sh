#!/bin/bash
# first.sh SECONDS [client options]: pair if needed, stream, and stop. Logs are in run/log.
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit
HOST=${HOST:-127.0.0.1}; NEAR=${NEAR:-on_host}
seconds=$1; shift; net_up
start server on_host e2e/server.sh server $SERVER
for _ in $(seq 30); do grep -q '^ready' run/log/server.log && break; sleep .1; done
grep -q '^ready' run/log/server.log || { echo "server not ready"; tail -5 run/log/server.log; stop server; exit 1; }
[ -f run/state/paired_clients.toml ] || { $NEAR timeout 8 e2e/client.sh pair --pin 1234 $HOST:$PORT > run/log/pair.log 2>&1; echo "pair: exit $?"; }
start client $NEAR e2e/client.sh stream $HOST:$PORT Test --720 --fps 60 --bitrate 10000 --video-codec H.264 --display-mode borderless --performance-overlay --no-vsync "$@"
sleep "$seconds"; [ -n "$SNAP" ] && e2e/snap.sh "$SNAP"
stop client; stop server
