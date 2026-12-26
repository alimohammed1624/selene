#!/bin/bash
# memory.sh "NAME|SERVER OPTIONS|FPS|KBPS"...: how fast does Moonlight's memory grow, 40 s each, all at once?
cd "$(dirname "$0")/.." || exit
one() { IFS='|' read -r name args fps kbps <<< "$1"; ( export LANE=mem$name; . e2e/env.sh; net_up; start server on_host e2e/server.sh server $args; wait_for server ^ready
 start client on_host e2e/client.sh stream 127.0.0.1:$PORT Test --720 --fps $fps --bitrate $kbps --display-mode windowed --no-vsync; wait_for server 'control stream connected' 100; sleep 10; c=$(tree $(cat $RUN/pids/client) | head -1)
 m() { awk '/RssAnon/{print $2}' /proc/$c/status; }; a=$(m); sleep 30; b=$(m); echo "$name: $(( (b - a) / 30 )) KB/s (from $a KB)"; stop client; stop server; stop net ) 2>/dev/null; }
for v in "$@"; do one "$v" & done; wait
