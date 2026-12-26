#!/bin/bash
# ending.sh "KNOBS"...: what Moonlight says when the server ends the stream.
cd "$(dirname "$0")/.." || exit; n=0
for k in "$@"; do n=$((n+1)); ( export LANE=end$n SELENE_LAB="$k"; . e2e/env.sh; net_up; start server on_host e2e/server.sh server; wait_for server ^ready
 start client on_host e2e/client.sh stream 127.0.0.1:$PORT Test --720 --display-mode windowed; wait_for server 'control stream connected' 100; sleep 1.5; echo disconnect > $RUN/server.in; sleep 1.5
 echo "[$k] $(grep -vE 'FFmpeg|libva' $RUN/log/client.log | grep -iE 'terminat|Error code|reason' | sed 's/.*- //' | tr '\n' ' ')$(kill -0 $(cat $RUN/pids/client) 2>/dev/null && echo '(window still open)' || echo '(client closed by itself)')"; stop client; echo quit > $RUN/server.in; sleep .7; grep 'threads left' $RUN/log/server.log; stop server; stop net ) 2>/dev/null & done; wait
