#!/usr/bin/env bash
# Collect the files `selene create` installs in the VM, from finished builds.
# Usage: setup/bundle.sh [--build DIR] [--out DIR] [--component DIR]...
#
# If scripts/build-d3d.sh was run, its Direct3D layers for games are included.
# --component adds a directory with VERSION and LICENSE. The setup copies it to
# the VM and, if it has an install.ps1, runs that there as administrator.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); build=$root/build; out=; components=()
while (($#)); do
  case $1 in
    --build) build=$(realpath "$2"); shift 2;;
    --out) out=$(realpath -m "$2"); shift 2;;
    --component) components+=("$(realpath "$2")"); shift 2;;
    *) sed -n '2,7s/^# \{0,1\}//p' "$0"; exit 2;;
  esac
done
out=${out:-$root/build/bundle}
if [[ -e $out && ! -f $out/manifest.json ]] && [[ -n $(ls -A "$out" 2>/dev/null) ]]; then
  echo "$out exists and is not a bundle" >&2; exit 1
fi
new=$(mktemp -d "$(realpath -m "$out").XXXXXX"); trap 'rm -rf "$new"' EXIT; chmod 755 "$new"
mkdir -p "$new"/{driver,memory,vulkan,licenses,components}

install -m644 "$build"/kmd/selene.{sys,inf} "$build"/mesa/out/{vulkan_virtio.dll,virtio_icd.x86_64.json} "$new/driver/"
install -m644 "$build"/memory/selene_memory.{sys,inf} "$new/memory/"
install -m644 "$build"/vulkan/out/{vulkan-1.dll,vulkaninfo.exe,vkcube.exe} "$new/vulkan/"
install -m644 "$root/LICENSE" "$new/licenses/Selene-MIT.txt"
install -m644 "$root"/setup/licenses/{Apache-2.0,Mesa}.txt "$new/licenses/"
if [[ -f $build/d3d/out/selene-d3d.ps1 ]]; then
  d3d=$new/components/d3d; mkdir -p "$d3d/x64"
  install -m644 "$build/d3d/out/selene-d3d.ps1" "$d3d/"
  install -m644 "$build"/d3d/out/x64/*.dll "$d3d/x64/"
  dxvk=$(find "$build/d3d" -maxdepth 1 -type d -name 'dxvk-*' -printf '%f\n' | sort -V | tail -n 1)
  echo "${dxvk/-/ }, vkd3d-proton $(sed -n 's/^commit=\([0-9a-f]\{12\}\).*/\1/p' "$root/scripts/build-d3d.sh") with the patches in d3d" > "$d3d/VERSION"
  { cat "$root/setup/licenses/DXVK.txt"; printf '\n\nvkd3d-proton, https://github.com/HansKristian-Work/vkd3d-proton, with the patches in\nhttps://github.com/alimohammed1624/selene/tree/main/d3d\n\n'
    cd "$build/d3d/vkd3d-proton"; cat COPYING; printf '\n\n'; cat LICENSE
    # Libraries that are compiled into it.
    for part in LICENSE.MIT subprojects/dxbc-spirv/LICENSE third_party/SPIRV-Cross/LICENSE; do
      printf '\n\nsubprojects/dxil-spirv/%s\n\n' "$part"; cat "subprojects/dxil-spirv/$part"
    done; } > "$d3d/LICENSE"
fi
for dir in "${components[@]}"; do
  for file in VERSION LICENSE; do [[ -f $dir/$file ]] || { echo "$dir has no $file" >&2; exit 1; }; done
  cp -rL "$dir" "$new/components/"
done

# Never ship a private key or Microsoft's signing tools by accident.
if bad=$(find "$new" -type f | grep -iE '\.(pfx|pvk|key|pem|snk|pdb)$|/(signtool|inf2cat)[^/]*$'); then echo "not for distribution: $bad" >&2; exit 1; fi

commit=$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)
mesa=$(<"$root/mesa/BASE")
python3 -I - "$new" "$commit" "$mesa" <<'PY'
import hashlib, json, pathlib, re, sys
root, commit, mesa = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
version = re.search(r"DriverVer\s*=\s*[\d/]+,([\d.]+)", (root / "driver/selene.inf").read_text())[1]
khronos = ("vulkan-sdk-1.4.370.0", "Apache-2.0", "licenses/Apache-2.0.txt")
owners = {
    "driver/selene.sys": ("selene", version, "MIT", "licenses/Selene-MIT.txt"),
    "driver/selene.inf": ("selene", version, "MIT", "licenses/Selene-MIT.txt"),
    "memory/selene_memory.sys": ("selene", version, "MIT", "licenses/Selene-MIT.txt"),
    "memory/selene_memory.inf": ("selene", version, "MIT", "licenses/Selene-MIT.txt"),
    "driver/vulkan_virtio.dll": ("mesa-venus", mesa, "MIT", "licenses/Mesa.txt"),
    "driver/virtio_icd.x86_64.json": ("mesa-venus", mesa, "MIT", "licenses/Mesa.txt"),
    "vulkan/vulkan-1.dll": ("vulkan-loader", *khronos),
    "vulkan/vulkaninfo.exe": ("vulkan-tools", *khronos),
    "vulkan/vkcube.exe": ("vulkan-tools", *khronos),
}
files = []
for path in sorted(p for p in root.rglob("*") if p.is_file()):
    name = path.relative_to(root).as_posix()
    entry = {"path": name, "size": path.stat().st_size, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
    if name in owners:
        entry.update(zip(("component", "version", "license", "license_file"), owners[name]))
    elif name.startswith("components/"):
        base = root / "components" / name.split("/")[1]
        entry.update(component=base.name, version=(base / "VERSION").read_text().strip(),
                     license_file=(base / "LICENSE").relative_to(root).as_posix())
    files.append(entry)
manifest = {"format": 1, "version": version, "selene_commit": commit, "files": files}
(root / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
PY
rm -rf "$out"; mv "$new" "$out"; trap - EXIT
echo "Driver bundle: $out"
