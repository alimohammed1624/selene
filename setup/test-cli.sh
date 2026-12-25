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

# Commands at the same time don't undo each other's settings.
for i in 1 2 3 4 5; do
  selene settings --dir "$home/two" --memory $((10 + i)) > /dev/null & one=$!
  selene settings --dir "$home/two" --cpus $((10 + i)) > /dev/null & two=$!
  wait $one || selene settings --dir "$home/two" --memory $((10 + i)) > /dev/null; wait $two || selene settings --dir "$home/two" --cpus $((10 + i)) > /dev/null
  out=$(selene status --dir "$home/two"); has "$((10 + i)) GB memory, $((10 + i)) CPUs"
done

# Checking never goes on with an installation, and removing keeps other people's files.
echo '{"stage": "installing"}' > "$home/two/config.json"; fails selene create --check --dir "$home/two"; has "without --check"
mkdir "$home/one/icons"; touch "$home/one/icons/"{0123456789abcdef01234567.png,holiday.png}
out=$(selene remove --yes); has Deleted; [[ $(ls "$home/one" "$home/one/icons") == *holiday.png && ! -e $home/one/icons/0123456789abcdef01234567.png ]]
 out=$(selene use); has "$home/user/.local/share/selene/windows"

# Uninstalling keeps what the user changed.
echo changed >> "$entry"; out=$(selene uninstall); has "Kept $entry"; [[ ! -e $link && -e $entry ]]; unset tool
out=$(selene uninstall); has "Nothing is installed"; fails selene install; has "$entry"
echo "setup/selene: all checks passed"
