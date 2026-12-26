#!/bin/bash
# client.sh moonlight-arguments...: the installed Moonlight inside the sandbox.
# PADS=1 gives it two test gamepads that exist only inside the sandbox. INNER is an optional command prefix.
. "$(dirname "$0")/env.sh"
input=(--tmpfs /dev/input)
[ -n "$PADS" ] && input=(--bind "$RUN/pads" /dev/input --setenv LD_PRELOAD "$LIB/e2e/pad.so" --setenv PAD_DIR "$RUN/pads" --setenv SDL_JOYSTICK_DEVICE "/dev/input/event90:/dev/input/event91")
exec $INNER bwrap "${SEAL[@]}" "${input[@]}" env SDL_AUDIODRIVER=pulseaudio PULSE_SINK="client$LANE" QT_QPA_PLATFORM=xcb SDL_VIDEODRIVER=x11 DISPLAY="$(cat "$STAGE/display")" /usr/bin/moonlight "$@"
