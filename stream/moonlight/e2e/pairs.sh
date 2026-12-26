#!/bin/bash
# pairs.sh N: pairs N fresh Moonlights with N fresh servers.
cd "$(dirname "$0")/.." || exit
one() { ( export LANE=pair$1; . e2e/env.sh; rm -rf "$RUN/state"; rm -rf "$XDG_CONFIG_HOME/Moonlight Game Streaming Project"; net_up; start server on_host e2e/server.sh server; wait_for server ^ready
  on_host timeout 4 e2e/client.sh pair --pin 1234 127.0.0.1:$PORT > $RUN/log/pair.log 2>&1; echo "$1: $(grep -c 'phase 4 succeeded' $RUN/log/server.log) paired; $(grep -oE 'Critical.*' $RUN/log/pair.log | head -2 | tr '\n' ' ') $(grep -i warn $RUN/log/server.log | cut -c30-200 | head -2)"; stop server; stop net ) }
for n in $(seq $1); do one $n & done; wait
