#!/bin/bash
# snap.sh FILE.png: save what the hidden screen shows.
. "$(dirname "$0")/env.sh"
node=$("$LIB/e2e/node.sh")
sealed timeout 8 gst-launch-1.0 -q pipewiresrc path="$node" num-buffers=2 ! video/x-raw,format=BGRx ! videoconvert ! pngenc snapshot=false ! multifilesink location="$1" >/dev/null 2>&1
