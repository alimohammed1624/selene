#!/bin/bash
# padtest.sh: which gamepads does SDL see inside the sandbox?
. "$(dirname "$0")/env.sh"; cd "$LIB" || exit; sleep 20 5<>run/pads/event90 6<>run/pads/event91 & hold=$!
timeout 10 bwrap "${SEAL[@]}" --bind "$RUN/pads" /dev/input --setenv LD_PRELOAD "$LIB/e2e/pad.so" --setenv PAD_DIR "$RUN/pads" --setenv SDL_JOYSTICK_DEVICE "/dev/input/event90:/dev/input/event91" python3 -c '
import ctypes
s=ctypes.CDLL("libSDL3.so.0"); s.SDL_Init(0x200|0x2000); n=ctypes.c_int(); s.SDL_GetJoysticks.restype=ctypes.POINTER(ctypes.c_uint32)
p=s.SDL_GetJoysticks(ctypes.byref(n)); s.SDL_GetJoystickNameForID.restype=ctypes.c_char_p; s.SDL_GetJoystickPathForID.restype=ctypes.c_char_p
for i in range(n.value): print(p[i], s.SDL_GetJoystickNameForID(p[i]), s.SDL_GetJoystickPathForID(p[i]), "gamepad" if s.SDL_IsGamepad(p[i])&1 else "-")'
kill $hold
