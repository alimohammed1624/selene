#!/bin/bash
# facts.sh video|blocks|other: shows that Moonlight accepts the header layout used, and rejects changed ones.
# Each setting gets its own short session; eight run at a time.
cd "$(dirname "$0")/.." || exit
try() { local l=fact$1 out; out=$(LANE=$l LOSE_SOUND=$3 SELENE_LAB="$2" e2e/loss.sh $PERCENT ${LONG:-4} $ARGS </dev/null 2>&1); local c=run/lane-$l/log/client.log
  printf '%-26s frames shown %-10s dropped %-9s corrupt %-4s bad repairs %-5s unrecoverable %-4s sound given up %-4s %s\n' "${2:-(as used)}" "$(echo "$out" | sed -n 's/^Rendering frame rate: //p')" "$(echo "$out" | sed -n 's/.*network connection: *//p')" \
   "$(grep -c 'corrupt frame' $c)" "$(grep -c 'recovery returned' $c)" "$(grep -c Unrecoverable $c)" "$(grep -c 'Network dropped audio' $c)" "$(grep -oE 'Starting RTSP handshake|RTSP.*failed.*|.*andshake failed.*|Failed to decrypt RTSP.*' $c | grep -i fail | head -1)"; }
batch() { local n=0; for k in "$@"; do n=$((n+1)); try $n "$k" $LS & done; wait; }
case $1 in
video) PERCENT=3 batch "" at_index=11 at_index=13 at_data=21 at_data=23 at_percent=3 at_percent=5 at_number=7 ;;
blocks) PERCENT=2 FPS=30 KBPS=250000 LONG=7 ARGS="--noise --keys --kbps 250000"; export FPS KBPS; batch "" at_block=5 at_block=3 at_last=5 ;;
other) PERCENT=0 batch "" start0=0 kind_key=1 kind_delta=2 kind_delta=0 setup_mark=0x53 setup_mark=0x43 setup_mark=0 ;;
sound) PERCENT=0 LS=1 batch "" parity_type=0 parity_type=96 parity_type=97 parity_type=98 parity_type=126 parity_type=1 parity_type=100 ;;
esac
