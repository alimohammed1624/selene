#!/bin/bash
# lab.sh PERCENT SECONDS "KNOBS"...: one loss test per setting, all at once; one line for each.
cd "$(dirname "$0")/.." || exit; percent=$1 seconds=$2; shift 2; n=0
for knobs in "$@"; do n=$((n+1)); ( out=$(LANE=lab$n SELENE_LAB="$knobs" e2e/loss.sh $percent $seconds $SERVER < /dev/null 2>&1)
  echo "[$knobs] $(echo "$out" | grep -oE 'hit [0-9]+ repairable [0-9]+ hopeless [0-9]+' | head -1); client dropped $(echo "$out" | grep -oE 'network connection: .*' | cut -d: -f2), $(echo "$out" | grep -oE 'key frame requests [0-9]+'); $(echo "$out" | grep -E "no '|rror" | head -2)" ) & done; wait
