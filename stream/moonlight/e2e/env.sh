# shellcheck shell=bash
# Private environment for every program the end-to-end tests start. Source it.
# Nothing started through "sealed" can reach the user's session, settings, input devices or sound.
[ -n "$BASH_VERSION" ] || { echo "source this from bash" >&2; return 1; }
LIB=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd); STAGE=$LIB/run; RUN=$STAGE${LANE:+/lane-$LANE}
# With LANE=name, tests get their own network, home, logs and sound output, and can run side by
# side. They share only the hidden screen and the private sound server.
if [ -n "$LANE" ] && [ ! -d "$RUN" ]; then
  mkdir -p "$RUN/home/.config"; cp -r "$STAGE/state" "$RUN/state"
  cp -r "$STAGE/home/.config/Moonlight Game Streaming Project" "$STAGE/home/.config/pulse" "$RUN/home/.config/"
fi
export HOME=$RUN/home XDG_CONFIG_HOME=$RUN/home/.config XDG_DATA_HOME=$RUN/home/.local/share XDG_CACHE_HOME=$RUN/home/.cache XDG_STATE_HOME=$RUN/home/.local/state XDG_RUNTIME_DIR=$STAGE/rt
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS PULSE_SERVER PIPEWIRE_REMOTE XAUTHORITY SESSION_MANAGER GAMESCOPE_WAYLAND_DISPLAY
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$RUN"/{log,pads,pids} "$STAGE/x11"
PORT=${PORT:-25989}
# In the private network this user looks like root, so these two are found once, outside of it.
[ -n "$REAL_UID" ] || { REAL_UID=$(id -u); REAL_HOME=$(getent passwd "$REAL_UID" | cut -d: -f6); }
export REAL_UID REAL_HOME
[ "$REAL_UID" != 0 ] && [ -d "/run/user/$REAL_UID" ] && [ -d "$REAL_HOME/.config" ] || { echo "can't tell what to hide" >&2; exit 1; }
SEAL=(--dev-bind / / --tmpfs /dev/snd --dev-bind /dev/null /dev/uinput --dev-bind /dev/null /dev/uhid
  --bind "$STAGE/x11" /tmp/.X11-unix --tmpfs "/run/user/$REAL_UID" --tmpfs "$REAL_HOME/.config" --tmpfs /run/dbus --tmpfs /run/avahi-daemon --die-with-parent)
sealed() { ${EX:-} bwrap "${SEAL[@]}" --tmpfs /dev/input "$@"; }
# start NAME COMMAND...: run in the background and record the process ID.
# EX makes the functions here replace the shell, so that the recorded process is the program itself.
start() { local n=$1; shift; ( EX=exec; if [ "$(type -t "$1")" = function ]; then "$@"; else exec "$@"; fi ) > "$RUN/log/$n.log" 2>&1 & echo $! > "$RUN/pids/$n"; }
# A process and all its descendants.
tree() { local c; for c in $(pgrep -P "$1"); do tree "$c"; done; echo "$1"; }
# stop NAME: end only the process recorded under this name, with its children, and wait.
stop() { local f=$RUN/pids/$1 p c; [ -f "$f" ] || return 0; p=$(cat "$f"); rm -f "$f"
  tr '\0' '\n' < /proc/$p/environ 2>/dev/null | grep -qx "HOME=$RUN/home" || return 0
  # First ask the program inside the sandbox, so that it can say goodbye; then end the rest.
  c=$p; while pgrep -P "$c" > /dev/null; do c=$(pgrep -P "$c" | head -1); done
  kill "$c" 2>/dev/null; for _ in $(seq 40); do kill -0 "$p" 2>/dev/null || return 0; sleep .1; done
  kill $(tree "$p") 2>/dev/null; sleep .5; kill -9 $(tree "$p") 2>/dev/null; true; }
# A private network for server and client: nothing they send can reach a real network.
# It has two sides, joined by a cable: "host" 10.77.0.1 and "guest" 10.77.0.2 (another "computer").
net_up() {
  [ -d "/proc/$(cat "$RUN/pids/net" 2>/dev/null)/ns" ] && return 0
  rm -f "$RUN"/net-host "$RUN"/net-guest
  start net unshare -rn bash -c 'ip link set lo up; unshare -n sleep infinity & g=$!; sleep .3
    ip link add cable type veth peer name cable netns $g; ip addr add 10.77.0.1/24 dev cable; ip link set cable up
    nsenter -t $g -n bash -c "ip link set lo up; ip addr add 10.77.0.2/24 dev cable; ip link set cable up"
    echo $g > "$RUN/net-guest"; echo $$ > "$RUN/net-host"; wait'
  for _ in $(seq 30); do sleep .1; [ -s "$RUN/net-host" ] && break; done
}
on_host() { ${EX:-} nsenter --preserve-credentials -U -n -t "$(cat "$RUN/net-host")" "$@"; }
on_guest() { ${EX:-} nsenter --preserve-credentials -U -n -t "$(cat "$RUN/net-guest")" "$@"; }
export RUN
wait_for() { for _ in $(seq "${3:-200}"); do grep -q "$2" "$RUN/log/$1.log" 2>/dev/null && return 0; sleep .1; done; echo "$1: no '$2'"; return 1; }
sink() { sealed pactl list short sinks | grep -qw "client$LANE" || sealed pactl load-module module-null-sink sink_name="client$LANE" rate=48000 channels=2 > /dev/null; }
# SDL always plays on the default output, so this lane's stream is moved to the lane's own.
own_sound() { local ids; ids=" $(tree "$(cat "$RUN/pids/client")" | tr '\n' ' ') "
  for _ in $(seq 30); do
    sealed pactl -f json list sink-inputs 2>/dev/null | python3 -I -c '
import json, sys
for s in json.load(sys.stdin):
    if s["properties"].get("application.process.id") in sys.argv[1].split(): print(s["index"])' "$ids" | while read -r n; do sealed pactl move-sink-input "$n" "client$LANE" && echo moved; done | grep -q moved && return 0
    sleep .1; done; echo "sound stream not found"; }
