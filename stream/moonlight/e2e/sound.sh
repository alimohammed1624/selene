#!/bin/bash
# sound.sh: loses one sound packet of every four and records what Moonlight plays.
# "sweep" also tries all 128 packet types for the parity packets, half a second each.
cd "$(dirname "$0")/.." || exit
one() { local l=snd$1; LOSE_SOUND=$2 LANE=$l SELENE_LAB="$3" RECORD=$PWD/run/$l.raw KBPS=2000 e2e/loss.sh 0 $4 </dev/null >run/$l.txt 2>&1
  echo "$1 [$3]: $(python3 -I e2e/tone.py run/$l.raw 500 | tail -${5:-1} | tr '\n' ' ')"; }
if [ "$1" = sweep ]; then for b in 0 32 64 96; do one sweep$b 1 "parity_type=-1;parity_base=$b" 17 2 & done
else one whole 9 "" 7 & one new 1 "" 7 & one old 1 "old_matrix=1" 7 & one none 1 "parity_type=5" 7 & fi; wait
