#!/usr/bin/env bash
# Publish the drivers, the client and the program for Moonlight together.
# Usage: setup/release.sh build|upload|publish|check TAG    (a tag like v0.3.0)
#   build    build all three from the current commit, pack them into build/release,
#            and commit their checksums, which setup/selene downloads them by
#   upload   put the files into a draft release, which only you can see
#   publish  publish the tag, the files and then main, and check the result
#   check    download all three with a new clone, as a new user does
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); step=${1:-}; tag=${2:-}; out=$root/build/release; cd "$root"
stop() { echo "$*" >&2; exit 1; }
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2; }
temp=$(mktemp -d); trap 'rm -rf "$temp"' EXIT
export GH_REPO=alimohammed1624/selene
records=(setup/release.json setup/client-release.json setup/stream-release.json); others=("${records[@]/#/:!}")
files=("$out/selene-drivers-$tag.tar.xz" "$out/vkd3d-proton-source-$tag.tar.xz"
  "$out/selene-client-$tag-x86_64"{,-licenses.txt} "$out/selene-stream-$tag-x86_64"{,-licenses.txt})
pack() { tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$(git log -1 --format=%ct)" "$@"; }

follows_main() {
  git fetch -q origin main
  git merge-base --is-ancestor FETCH_HEAD HEAD || stop "main on GitHub has commits that are missing here. Merge them, then build again."
}

# The commit to publish must be the one that was built, plus the records of these files.
ready() {
  local built file record
  for file in "${files[@]}"; do [[ -s $file ]] || stop "$file is missing. Run: setup/release.sh build $tag"; done
  built=$(tar -xOJf "${files[0]}" manifest.json | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["selene_commit"])')
  if [[ -n $(git status --porcelain) || $(git rev-parse HEAD^) != "$built" ]] || ! git diff --quiet "$built" HEAD -- . "${others[@]}"; then
    stop "The files were not built from this commit. Run: setup/release.sh build $tag"; fi
  for file in "${files[0]}" "${files[2]}" "${files[4]}"; do
    record=$(grep -lF "/$tag/${file##*/}\"" "${records[@]}") || stop "No record names $file. Run: setup/release.sh build $tag"
    grep -qF "\"$(sha256sum "$file" | cut -d' ' -f1)\"" "$record" || stop "$record has another checksum. Run: setup/release.sh build $tag"
  done
  follows_main
}

# What GitHub has must be what was built.
uploaded() {
  local file; gh release download "$tag" --dir "$temp/uploaded"
  for file in "${files[@]}"; do cmp "$file" "$temp/uploaded/${file##*/}" || stop "Run: setup/release.sh upload $tag"; done
}

case $step in
  build)
    [[ -z $(git status --porcelain -- . "${others[@]}") ]] || stop "Commit your changes first."
    follows_main
    grep -qx "version = \"${tag#v}\"" client/Cargo.toml || stop "Set the version in client/Cargo.toml and its Cargo.lock to ${tag#v}, and commit them."
    STALL_ONCE=0 scripts/build-kmd.sh; scripts/build-memory.sh
    for file in build/kmd/selene.inf build/memory/selene_memory.inf; do
      grep -qE "^DriverVer *=.*,${tag#v}\.0\s*$" "$file" || stop "$file has another DriverVer. Write $(date +%m/%d/%Y),${tag#v}.0 into src/driver-version, and commit it."; done
    for part in mesa vulkan-tools d3d; do "scripts/build-$part.sh"; done
    setup/bundle.sh
    mkdir -p "$out"; rm -f "${files[@]}"
    (cd build/bundle && find . -type f -printf '%P\n' | sort | pack -cJf "${files[0]}" -T -)
    # vkd3d-proton's licence, the LGPL, asks for the source of the build that is shared.
    pack -cJf "${files[1]}" -C build/d3d --exclude-vcs vkd3d-proton
    printf '{\n  "url": "https://github.com/%s/releases/download/%s/%s",\n  "size": %s,\n  "sha256": "%s"\n}\n' "$GH_REPO" \
      "$tag" "${files[0]##*/}" "$(stat -c %s "${files[0]}")" "$(sha256sum "${files[0]}" | cut -d' ' -f1)" > setup/release.json
    client/build.sh release "$tag"
    stream/build.sh release "$tag"
    git commit -qm "Download $tag" -- "${records[@]}"
    ready; ls -l "${files[@]}"
    echo "Try these files, then run: setup/release.sh upload $tag";;
  upload)
    ready
    case $(gh release list --limit 1000 --json tagName,isDraft --jq ".[] | select(.tagName == \"$tag\") | .isDraft") in
      "") gh release create "$tag" --draft --prerelease --title "$tag" --notes "" "${files[@]}";;
      true) gh release upload "$tag" --clobber "${files[@]}";;
      *) stop "$tag is published already. Its files must never change, so take a new tag.";;
    esac
    uploaded
    echo "Write the draft's notes on GitHub, then run: setup/release.sh publish $tag";;
  publish)
    ready; uploaded
    # The tag goes first, or GitHub would put it on the old main. main goes last, so
    # that nobody's "git pull" names a file that can't be downloaded yet.
    git push origin "HEAD:refs/tags/$tag"
    gh release edit "$tag" --verify-tag --draft=false
    git push origin HEAD:refs/heads/main
    "$0" check "$tag";;
  check)
    clone=$temp/selene
    # Nothing of yours: no login, no cache and no earlier build.
    new() { env -i PATH="$PATH" HOME="$temp" GIT_TERMINAL_PROMPT=0 "$@"; }
    new git clone -q "https://github.com/$GH_REPO" "$clone"
    for record in "${records[@]}"; do
      grep -qF "/releases/download/$tag/" "$clone/$record" || stop "$record on main doesn't name $tag"; done
    git -C "$clone" diff --quiet "$tag" HEAD -- "${records[@]}" || stop "The tag $tag and main name different files"
    git -C "$clone" diff --quiet "$tag^" "$tag" -- . "${others[@]}" || stop "The tag $tag isn't on the code that was built"
    new python3 -I - "$clone/setup/selene" "$(git -C "$clone" rev-parse "$tag^")" <<'PY'
import importlib.util, subprocess, sys, types
from importlib.machinery import SourceFileLoader
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_loader("selene", SourceFileLoader("selene", sys.argv[1]))
selene = importlib.util.module_from_spec(spec)
sys.modules["selene"] = selene
spec.loader.exec_module(selene)
bundle = selene.find_bundle(types.SimpleNamespace(bundle=None))
if selene.check_bundle(bundle)["selene_commit"] != sys.argv[2]:
    sys.exit("The drivers were built from another commit")
for program, option in ((selene.find_client(), "--help"), (selene.moonlight().find_server(selene), "--licenses")):
    subprocess.run([program, option], stdout=subprocess.DEVNULL, check=True)
PY
    echo "$tag: a new clone gets the drivers, the client and the program for Moonlight";;
  *) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2;;
esac
