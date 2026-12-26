#!/usr/bin/env bash
# Pack a finished driver bundle for a GitHub release and record its checksum in
# setup/release.json, which `selene create` downloads from.
# Usage: setup/release.sh TAG    (after bundle.sh, from a clean checkout)
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); tag=${1:?name the release tag, like v0.1.0}; out=$root/build/release
commit=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["selene_commit"])' "$root/build/bundle/manifest.json")
if [[ -n $(git -C "$root" status --porcelain) || $commit != "$(git -C "$root" rev-parse HEAD)" ]]; then
  echo "The bundle must come from a clean checkout of the current commit. Commit, build, run bundle.sh, then this." >&2; exit 1; fi
version=$(sed 's/.*,//' "$root/src/driver-version")
[[ $version == "${tag#v}".* ]] || { echo "The drivers call themselves $version. Set the date and version in src/driver-version, commit and build again." >&2; exit 1; }
[[ -f $root/build/bundle/components/d3d/LICENSE ]] || { echo "The bundle has no Direct3D layers. Run scripts/build-d3d.sh first." >&2; exit 1; }
rm -rf "$out"; mkdir -p "$out"
pack() { tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$(git -C "$root" log -1 --format=%ct)" "$@"; }
(cd "$root/build/bundle" && find . -type f -printf '%P\n' | sort | pack -cJf "$out/selene-drivers-$tag.tar.xz" -T -)
# vkd3d-proton's licence, the LGPL, asks for the source of the build that is shared.
pack -cJf "$out/vkd3d-proton-source-$tag.tar.xz" -C "$root/build/d3d" --exclude-vcs vkd3d-proton
python3 -I - "$out/selene-drivers-$tag.tar.xz" "$tag" "$root/setup/release.json" <<'PY'
import hashlib, json, pathlib, sys
archive, tag, record = pathlib.Path(sys.argv[1]), sys.argv[2], pathlib.Path(sys.argv[3])
data = archive.read_bytes()
record.write_text(json.dumps({"url": f"https://github.com/alimohammed1624/selene/releases/download/{tag}/{archive.name}",
                              "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}, indent=2) + "\n")
PY
cat "$root/setup/release.json"; ls -l "$out"
