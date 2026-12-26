#!/bin/bash
# big.sh: frames of several blocks (150 Mbit/s) with loss: H.264, HEVC, and everything encrypted.
cd "$(dirname "$0")/.." || exit; export FPS=30 KBPS=150000
one() { l=$1; LANE=$l e2e/loss.sh $2 ${SECONDS_EACH:-7} --noise --keys --kbps $KBPS $3 $4 </dev/null 2>&1 | grep -E 'hit|connection:' | cut -c1-120 | sed "s/^/$l: /"; echo "$l: corrupt $(grep -c 'corrupt frame' run/lane-$l/log/client.log), recovery corrupt $(grep -c 'recovery returned' run/lane-$l/log/client.log), unrecoverable $(grep -c 'Unrecoverable' run/lane-$l/log/client.log)"; }
(one big5 5) & (CODEC=HEVC one bighevc 3) & (one bigenc 3 --encryption always) & wait
