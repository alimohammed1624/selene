#!/bin/bash
# life.sh: ends the stream from both sides, kills the client, and reconnects each time.
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; net_up; log=$RUN/log/server.log
now() { cut -d' ' -f1 /proc/uptime; }
play() { start client on_host e2e/client.sh stream 127.0.0.1:$PORT Test --720 --fps 60 --bitrate 5000 --display-mode windowed; for _ in $(seq 100); do [ "$(grep -c 'control stream connected' $log)" -ge $1 ] && break; sleep .1; done; sleep 2; echo "session $1: $(grep -c 'control stream connected' $log) connected, frames: $(grep -c 'video client found' $log)"; }
start server on_host e2e/server.sh server; wait_for server ^ready
play 1; echo "-- the server disconnects"; echo disconnect > $RUN/server.in; sleep 1.5; grep -vE 'FFmpeg|libva' $RUN/log/client.log | grep -iE 'terminat|disconnect|error|connection' | tail -4 | cut -c1-140; kill -0 $(cat $RUN/pids/client) 2>/dev/null && echo "client still open"; stop client
play 2; echo "-- the client is killed without a goodbye"; p=$(tree $(cat $RUN/pids/client) | head -1); echo "$(readlink /proc/$p/exe)"; t=$(now); kill -9 $p; for _ in $(seq 150); do [ $(grep -c '^[0-9.]* ended' $log) -ge 2 ] && break; sleep .1; done; echo "session freed after $(echo "$(now) - $t" | bc) s: $(grep ' ended' $log | tail -1)"
play 3; echo "-- the client quits normally"; stop client; sleep .5; grep ' ended\|stop app' $log | tail -2
grep -E 'accepted' $log | grep -oE 'is_resume=.*'; echo quit > $RUN/server.in; sleep 1.5; tail -1 $log; stop server; stop net
