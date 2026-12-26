#!/bin/bash
# long.sh SECONDS: one long stream, 1280x720, 60 pictures a second, everything encrypted, from "another
# computer". Every 45 s it measures for 10 s: delay of the picture, delay of the sound, memory of both programs.
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; net_up; sink; total=$1; out=$RUN/long.txt; : > $out
start server on_host e2e/server.sh server --bind 10.77.0.1 --beep; wait_for server ^ready || exit 1
start client on_guest e2e/client.sh stream 10.77.0.1:$PORT Test --720 --fps 60 --bitrate 10000 --display-mode borderless --no-vsync --no-frame-pacing --no-mute-on-focus-loss
wait_for server 'audio client found' 100; sleep 4; own_sound; node=$(e2e/node.sh); begin=$(date +%s)
rss() { awk '/VmRSS/{print $2}' /proc/$1/status; }
c=$(tree $(cat $RUN/pids/client) | head -1); s=$(tree $(cat $RUN/pids/server) | head -1)
while [ $(($(date +%s) - begin)) -lt $total ]; do t=$(($(date +%s) - begin))
  ( flock 9; echo "t=$t $(sealed python3 -I e2e/delay.py 8 60 $node 2>&1 | tail -1) | $(sealed python3 -I e2e/beep.py "client$LANE.monitor" 4 2>&1 | tail -1) | rss KB server $(rss $s) client $(rss $c)" >> $out ) 9>/tmp/selene-measure.lock
  [ $(($(date +%s) - begin)) -lt $total ] && sleep 32; done
stop client; stop server; stop net; echo 'done' >> $out
sed -n '/[Gg]lobal video stats/,$p' $RUN/log/client.log | grep -v FFmpeg | sed -n '3,12p' >> $out; grep -c Unrecoverable $RUN/log/client.log >> $out
