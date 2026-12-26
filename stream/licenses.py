#!/usr/bin/env python3
"""Collects the licences of everything that is linked into selene-stream.

Usage: licenses.py RUST < METADATA > LICENSES.txt    (build.sh does it)

RUST is the directory of the toolchain, METADATA what "cargo metadata" prints. Stops if a part has no licence text.
"""
import hashlib, json, re, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SEPARATOR = "=" * 78


def linked(metadata):
    """Packages that end up in the program: normal dependencies, not those for building and testing."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    todo, found = [metadata["resolve"]["root"]], set()
    while todo:
        if (one := todo.pop()) not in found:
            found.add(one)
            todo += [link["pkg"] for link in nodes[one]["deps"] if any(kind["kind"] is None for kind in link["dep_kinds"])]
    packages = {package["id"]: package for package in metadata["packages"]}
    macros = {id for id in found if any("proc-macro" in target["kind"] for target in packages[id]["targets"])}
    # OpenSSL's own source is a tool for building, as Cargo sees it, but it is linked.
    sources = [package for package in packages.values() if package["name"] == "openssl-src"]
    return sorted([packages[id] for id in found - macros] + sources, key=lambda package: package["name"])


def texts(package):
    folder = Path(package["manifest_path"]).parent
    if package["name"] == "openssl-src":
        return [folder / "openssl/LICENSE.txt"]
    wanted = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense)", re.IGNORECASE)
    return sorted(path for path in folder.rglob("*") if path.is_file() and wanted.match(path.name) and path.suffix not in (".rs", ".py", ".toml") and "tests" not in path.parts)


def main():
    packages = linked(json.load(sys.stdin))
    same, missing = {}, []
    for package in packages:
        name = f"{package['name']} {package['version']} ({package['license']}) {package['repository'] or ''}".strip()
        files = [HERE.parent / "LICENSE"] if package["name"] == "selene-stream" else texts(package)
        if not files:
            missing.append(name)
        if package["name"] == "rusty_enet":
            name += ", a translation of ENet, https://github.com/lsalzman/enet"
        for path in files:
            text = path.read_text(errors="replace").strip().replace("\r\n", "\n")
            same.setdefault(hashlib.sha256(re.sub(r"\s+", " ", text).encode()).hexdigest(), (text, []))[1].append(name)
    if missing:
        sys.exit(f"no licence text for: {', '.join(missing)}")
    # Its own list names what it is made of: hashbrown, gimli, object, miniz_oxide and others, all under these.
    about = "The Rust standard library and the crates in it (MIT OR Apache-2.0, tables from Unicode under Unicode-3.0) https://www.rust-lang.org"
    for name in ("MIT", "Unicode-3.0"):
        same[f"rust {name}"] = (Path(sys.argv[1], f"share/doc/rust/licenses/{name}.txt").read_text().strip(), [about])
    print("Licences of the parts of selene-stream\n\n"
          "The program also uses these libraries of the system, which are not part of it: FreeRDP and WinPR\n"
          "(Apache-2.0), GStreamer and GLib (LGPL-2.1-or-later), Opus (BSD-3-Clause) and the GNU C library.")
    for text, names in same.values():
        print(f"\n{SEPARATOR}")
        print("\n".join(sorted(set(names))))
        print(f"{SEPARATOR}\n\n{text}")


if __name__ == "__main__":
    main()
