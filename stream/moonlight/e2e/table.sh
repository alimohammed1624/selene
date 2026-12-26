#!/bin/bash
# table.sh PERCENT [SECONDS]: the same losses with the right matrix and with the old crate's, for picture and sound.
cd "$(dirname "$0")/.." || exit; percent=$1 seconds=${2:-20}
one() { local l=$1$percent d=run/lane-$1$percent/log out
  out=$(LANE=$l SELENE_LAB="$2" SEED=7 e2e/loss.sh $percent $seconds </dev/null 2>&1)
  echo "$percent% $1 | $(echo "$out" | grep -m1 'video packets' | sed 's/ | / /') | client: dropped$(echo "$out" | sed -n 's/.*network connection://p'), video rejected-repairs $(grep -c 'recovery returned corrupt' $d/client.log), video unrecoverable $(grep -c Unrecoverable $d/client.log), sound gaps $(grep -c 'Network dropped audio' $d/client.log), key requests $(grep -c keyframe $d/server.log)"; }
one new "" & one old "old_matrix=1" & wait
