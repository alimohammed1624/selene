#!/usr/bin/env bash
# Test the parts of setup/selene that need no VM: install, uninstall, and which
# VM it uses. Everything happens in a temporary home directory.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); home=$(mktemp -d); trap 'rm -rf "$home"' EXIT
# A copy, so that the test can pretend that a client was built.
mkdir -p "$home/repo/build/client" "$home/user"; cp -r "$here" "$home/repo/setup"; touch "$home/repo/build/client/selene-client"
selene() { env -i PATH="$PATH" HOME="$home/user" python3 -I "${tool:-$home/repo/setup/selene}" "$@" 2>&1; }
fails() { if out=$("$@"); then echo "should have failed: $*" >&2; exit 1; fi; }
has() { grep -qF -- "$1" <<< "$out" || { printf 'expected "%s" in:\n%s\n' "$1" "$out" >&2; exit 1; }; }
link=$home/user/.local/bin/selene; entry=$home/user/.local/share/applications/io.github.alimohammed1624.Selene.desktop

# Someone else's file stops the installation, and nothing is written.
mkdir -p "${link%/*}"; echo mine > "$link"
fails selene install; has "$link"; [[ $(<"$link") == mine && ! -e $entry ]]
rm "$link"; ln -s /bin/true "$link"; fails selene install; has "$link"; [[ $(readlink "$link") == /bin/true ]]; rm "$link"

out=$(selene install); has "$link"; out=$(selene install); has Installed
[[ $(readlink "$link") == "$home/repo/setup/selene" ]]; grep -qxF "Exec=\"$link\"" "$entry"
if command -v desktop-file-validate > /dev/null; then desktop-file-validate "$entry"; fi
tool=$link; out=$(selene --help); has "Without a command"

# The remembered VM, an explicit --dir, and directories that hold no VM.
fails selene status; has "There is no VM in $home/user/.local/share/selene/windows"; has "selene use DIR"
fails selene use "$home/user"; has "no Selene VM"
for vm in one two; do mkdir "$home/$vm"; echo '{"stage": "ready", "firmware": [], "memory": 8, "cpus": 4, "resolution": [1920, 1080]}' > "$home/$vm/config.json"; done
out=$(selene use "$home/one"); out=$(selene status); has "Directory:  $home/one"
out=$(selene status --dir "$home/two"); has "Directory:  $home/two"; out=$(selene use); has "$home/one"
out=$(selene status --json); has '"power": "off"'; python3 -Ic 'import json, sys; json.loads(sys.argv[1])' "$out"
fails selene open Notepad --json; has '"code": "no-desktop"'
# A VM reached through a link is the same VM: QEMU's process is found either way.
ln -s "$home/one" "$home/link"; out=$(selene status --dir "$home/link"); has "Directory:  $home/one"
ln -s "$home" "$home/up"
bash -c 'sleep 60; true' qemu -pidfile "$home/up/one/qemu.pid" & echo $! > "$home/one/qemu.pid"; sleep 0.3
fails selene remove --yes --dir "$home/one"; has "Windows is running"; kill %1; rm "$home/one/qemu.pid"

# Moonlight: what is missing is named before Windows starts. Moonlight and the server here are not the real ones.
mkdir -p "$home/bin" "$home/repo/build/stream"; server=$home/repo/build/stream/selene-stream; ln -s "$(command -v python3)" "$home/bin/python3"
moon() { env -i PATH="$home/bin" HOME="$home/user" DISPLAY=:none python3 -I "$home/repo/setup/selene" "$@" 2>&1; }
says() { printf '#!%s\nimport sys\nsys.%s.write("""%s""")\nsys.exit(%s)\n' "$home/bin/python3" "$1" "$2" "$3" > "$server"; chmod +x "$server"; }
fails selene stream --json --dir "$home/one"; has '"code": "no-desktop"'
fails moon stream --json --dir "$home/one"; has '"code": "no-moonlight"'; has moonlight-qt
printf '#!/bin/sh\nexit 1\n' > "$home/bin/moonlight"; chmod +x "$home/bin/moonlight"
sed -i 's/"memory": 8/"memory": 8, "render_node": "gpu"/' "$home/one/config.json"
says stderr "selene-stream: error while loading shared libraries: libfreerdp-client3.so.3: cannot open shared object file" 127
fails moon stream --json --dir "$home/one"; has '"code": "missing-part"'; has libfreerdp-client3-3
says stdout '{"event": "check", "codecs": ["h264"], "missing": ["videoparsersbad"]}' 0; fails moon stream --json --dir "$home/one"; has gst-plugins-bad
says stdout '{"event": "check", "codecs": [], "missing": []}' 0; fails moon open Game --moonlight --json --dir "$home/one"; has '"code": "no-encoder"'
python3 -I "$here/test-moonlight.py"
python3 -I "$here/test-programs.py"
python3 -I "$here/test-signing.py"

# What a terminal is told to type doesn't reach the window, which has buttons.
fails selene start --dir "$home/three"; has "selene create"; fails selene start --json --dir "$home/three"; has '"code": "no-vm"'; [[ $out != *"selene create"* ]]
fails selene stream --window; has usage
# The check names everything that is missing at once, with a code for the window's button.
sed -i "s|\"firmware\": \\[\\]|\"firmware\": [\"$home/no-firmware\"]|" "$home/one/config.json"
out=$(moon check --json --dir "$home/one"); has '"code": "missing"'; has "QEMU is missing"; has "no-firmware is missing"; has '"off": true'; python3 -Ic 'import json, sys; assert len(json.loads(sys.argv[1].splitlines()[-1])["checks"]) == 9' "$out"
out=$(moon check --dir "$home/one"); has "setup/README.md"; has "problems found"
# Files of the VM that are gone, and a VM that isn't finished yet.
touch "$home/no-firmware"; out=$(moon check --dir "$home/one"); has "are missing in $home/one: disk.qcow2, vars.fd"
touch "$home/one/disk.qcow2" "$home/one/vars.fd"; out=$(moon check --dir "$home/one"); has "Firmware: The files that Windows starts with are there"
rm "$home/one/disk.qcow2" "$home/one/vars.fd"; sed 's/"ready"/"installing"/' "$home/one/config.json" > "$home/config.json"; mkdir "$home/five"; mv "$home/config.json" "$home/five"
out=$(moon check --json --dir "$home/five"); has "The files that Windows starts with are there"; has '"off": false'
# Programs and the GPU, as far as that needs no Windows. An unknown VM file is left alone.
printf '%s\n' '[{"id": "app:n", "name": "Notepad", "kind": "program", "target": "C:\\Windows\\notepad.exe"}, {"id": "app:d", "name": "Draw", "kind": "program", "target": "C:\\Draw\\draw.exe"}]' > "$home/one/apps.json"
echo '{"app:d": {"files": "in place", "seen": "used"}}' > "$home/one/gpu.json"
out=$(selene apps --dir "$home/one"); has "Draw  (used your GPU when last open)"; fails selene gpu Notepad --json --dir "$home/one"; has '"code": "protected"'
mkdir "$home/three"; cp "$home/two/config.json" "$home/three"; out=$(selene remove --yes --json --dir "$home/three"); has '"type": "result"'; [[ ! -e $home/three ]]
out=$(selene remove --list --dir "$home/one"); has "$home/one/gpu.json"; [[ -e $home/one/config.json ]]

# Single windows on several screens: the first screen named is 0,0 for Windows, so it must be the one at X11's 0,0.
# Otherwise every click lands beside its window. FreeRDP lists the primary screen first, wherever it is.
# shellcheck disable=SC2016  # the script expands it
screens() {  # what FreeRDP lists, and the options that must follow
  printf '#!/bin/sh\n[ "$1" = /version ] && echo "version 3." || printf "%s"\n' "$1" > "$home/bin/xfreerdp3"; chmod +x "$home/bin/xfreerdp3"
  out=$(env -i PATH="$home/bin" DISPLAY=:none python3 -IB -c 'import importlib.machinery, importlib.util, sys
loader = importlib.machinery.SourceFileLoader("selene", sys.argv[1]); module = importlib.util.module_from_spec(importlib.util.spec_from_loader("selene", loader))
loader.exec_module(module); print(*module.screen_options())' "$home/repo/setup/selene" 2>&1) || true
  [[ $out == "$2" ]] || { printf 'expected "%s" for these screens, not "%s":\n%b\n' "$2" "$out" "$1" >&2; exit 1; }
}
screens '      * [0] 1920x1080\t+0+0\n' ""
screens '      * [0] 1920x1080\t+0+0\n        [1] 1920x1080\t+1920+0\n' "/multimon /monitors:0,1"
screens '      * [0] 1920x1080\t+1920+0\n        [1] 1920x1080\t+0+0\n' "/multimon /monitors:1,0"
screens '      * [0] 2560x1440\t+1920+0\n        [1] 1920x1080\t+4480+0\n        [2] 1920x1080\t+0+0\n' "/multimon /monitors:2,0,1"
screens '      * [0] 1920x1080\t+1280+0\n        [1] 1280x720\t+0+360\n' "/f /smart-sizing:3200x1080"       # no screen in the corner

# The VM's memory, also with a Python that lacks these names, like uv's.
python3 -IBc '
import fcntl, importlib.machinery, importlib.util, os, sys
for module, names in ((os, ("memfd_create", "MFD_CLOEXEC", "MFD_ALLOW_SEALING")), (fcntl, ("F_ADD_SEALS", "F_SEAL_GROW", "F_SEAL_SHRINK"))):
    for name in names:
        vars(module).pop(name, None)
loader = importlib.machinery.SourceFileLoader("selene", sys.argv[1])
selene = importlib.util.module_from_spec(importlib.util.spec_from_loader("selene", loader))
loader.exec_module(selene)
memory = selene.create_memory(4 << 20)
assert os.readlink(f"/proc/self/fd/{memory}").startswith("/memfd:selene-memory ") and os.fstat(memory).st_size == 4 << 20
assert fcntl.fcntl(memory, 1034) == 6 and not os.get_inheritable(memory)       # F_GET_SEALS: it neither grows nor shrinks
' "$here/selene"

# Commands at the same time don't undo each other's settings.
for i in 1 2 3 4 5; do
  selene settings --dir "$home/two" --memory $((10 + i)) > /dev/null & one=$!
  selene settings --dir "$home/two" --cpus $((10 + i)) > /dev/null & two=$!
  wait $one || selene settings --dir "$home/two" --memory $((10 + i)) > /dev/null; wait $two || selene settings --dir "$home/two" --cpus $((10 + i)) > /dev/null
  out=$(selene status --dir "$home/two"); has "$((10 + i)) GB memory, $((10 + i)) CPUs"
done

# A setup that an older version started can't go on. It says so, and "remove" clears it, with the keys of a newer VM.
mkdir "$home/four"; echo '{"stage": "installing"}' > "$home/four/config.json"; fails selene create --yes --json --dir "$home/four"; has '"code": "old-setup"'
mkdir "$home/four/keys"; touch "$home/four/keys/"{pk.key,driver.crt}; out=$(selene remove --yes --dir "$home/four"); has "keys/pk.key"; [[ ! -e $home/four ]]

# Checking never goes on with an installation, and removing keeps other people's files.
echo '{"stage": "installing"}' > "$home/two/config.json"; fails selene create --check --dir "$home/two"; has "without --check"
mkdir "$home/one/icons"; touch "$home/one/icons/"{0123456789abcdef01234567.png,holiday.png}
out=$(selene remove --yes); has Deleted; [[ $(ls "$home/one" "$home/one/icons") == *holiday.png && ! -e $home/one/icons/0123456789abcdef01234567.png ]]
 out=$(selene use); has "$home/user/.local/share/selene/windows"

# Uninstalling keeps what the user changed.
echo changed >> "$entry"; out=$(selene uninstall); has "Kept $entry"; [[ ! -e $link && -e $entry ]]; unset tool
out=$(selene uninstall); has "Nothing is installed"; fails selene install; has "$entry"
echo "setup/selene: all checks passed"
