#!/usr/bin/env python3
"""Collects the licences of everything that is linked into selene-client, for its About window.

Usage: licenses.py RUST < METADATA > LICENSES.txt    (build.sh does it)

RUST is the directory of the toolchain, METADATA what "cargo metadata" prints. Stops if a part has no licence text.
"""
import hashlib, json, re, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SEPARATOR = "=" * 60


def linked(metadata):
    """Packages that end up in the program: normal dependencies, not those for building and testing."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    todo, found = [metadata["resolve"]["root"]], set()
    while todo:
        if (one := todo.pop()) not in found:
            found.add(one)
            todo += [link["pkg"] for link in nodes[one]["deps"] if any(kind["kind"] is None for kind in link["dep_kinds"])]
    return sorted((package for package in metadata["packages"] if package["id"] in found
                   and not any("proc-macro" in target["kind"] for target in package["targets"])), key=lambda package: package["name"])


def texts(package):
    folder = Path(package["manifest_path"]).parent
    wanted = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense)", re.IGNORECASE)
    return sorted(path for path in folder.iterdir() if path.is_file() and wanted.match(path.name))


def main():
    same, missing = {}, []
    for package in linked(json.load(sys.stdin)):
        name = f"{package['name']} {package['version']} ({package['license']}) {package['repository'] or ''}".strip()
        files = [HERE.parent / "LICENSE"] if package["name"] == "selene-client" else texts(package)
        if not files:
            missing.append(name)
        for path in files:
            text = path.read_text(errors="replace").strip().replace("\r\n", "\n")
            same.setdefault(hashlib.sha256(re.sub(r"\s+", " ", text).encode()).hexdigest(), (text, []))[1].append(name)
    if missing:
        sys.exit(f"no licence text for: {', '.join(missing)}")
    about = "The Rust standard library and the crates in it (MIT OR Apache-2.0, tables from Unicode under Unicode-3.0) https://www.rust-lang.org"
    for name in ("MIT", "Unicode-3.0"):
        same[f"rust {name}"] = (Path(sys.argv[1], f"share/doc/rust/licenses/{name}.txt").read_text().strip(), [about])
    print("Licences of the parts of selene-client\n\n"
          "The program also uses these libraries of the system, which are not part of it: GTK, libadwaita, GLib,\n"
          "Pango, GdkPixbuf and Graphene (LGPL-2.1-or-later or MIT), Cairo (LGPL-2.1 or MPL-1.1) and the GNU C library.")
    for text, names in same.values():
        print(f"\n{SEPARATOR}")
        print("\n".join(sorted(set(names))))
        print(f"{SEPARATOR}\n\n{text}")


if __name__ == "__main__":
    main()
