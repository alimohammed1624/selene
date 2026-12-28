#!/usr/bin/env bash
# Build the desktop client with the pinned Rust in .toolchain.
# Usage: client/build.sh [build|check|licenses|release TAG]
#   build        build/client/selene-client, which setup/selene opens (default)
#   check        formatting, Clippy with warnings as errors, the licences and the unit tests
#   licenses     LICENSES.txt, the licence texts of everything that is linked into the client
#   release TAG  the file for a GitHub release in build/release, and
#                setup/client-release.json, which has setup/selene download it
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); version=1.99.1
export RUSTUP_HOME=$root/.toolchain/rustup CARGO_HOME=$root/.toolchain/cargo CARGO_TARGET_DIR=$root/build/client/target
tools=$RUSTUP_HOME/toolchains/$version-x86_64-unknown-linux-gnu/bin
[[ -x $tools/cargo ]] || { echo "Rust $version is missing: see \"Fetch Rust\" in README.md" >&2; exit 1; }
pkg-config --exists 'gtk4 >= 4.14' 'libadwaita-1 >= 1.5' || { echo "The development files of GTK 4.14 and libadwaita 1.5 or newer are missing" >&2; exit 1; }
export PATH=$tools:$PATH CARGO_BUILD_JOBS=${JOBS:-12}
# Keep the names of local directories out of the program.
export RUSTFLAGS="--remap-path-prefix=$root=selene"
cd "$root/client"

licenses() { cargo metadata --format-version 1 --locked --filter-platform x86_64-unknown-linux-gnu | python3 -I licenses.py "$RUSTUP_HOME/toolchains/$version-x86_64-unknown-linux-gnu"; }
build() {
  cargo build --release --locked
  install -m755 "$CARGO_TARGET_DIR/release/selene-client" "$root/build/client/selene-client"
}

case ${1:-build} in
  build) build; echo "Client: $root/build/client/selene-client";;
  check)
    cargo fmt --check
    licenses | cmp - LICENSES.txt || { echo "LICENSES.txt is out of date. Run: client/build.sh licenses" >&2; exit 1; }
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked --quiet;;
  licenses) new=$(licenses); printf '%s\n' "$new" > LICENSES.txt;;
  release)
    tag=${2:?name the release, like v0.3.0}
    # The About window shows this version.
    own=v$(sed -n '0,/^version = /s/^version = "\(.*\)"/\1/p' Cargo.toml)
    [[ $tag == "$own" ]] || { echo "client/Cargo.toml says $own, not $tag. Change its version, run client/build.sh and commit both, or name the release $own." >&2; exit 1; }
    licenses | cmp - LICENSES.txt || { echo "LICENSES.txt is out of date. Run: client/build.sh licenses" >&2; exit 1; }
    build
    # Ubuntu 24.04 is the oldest system it should run on. It has glibc 2.39.
    newest=$(objdump -T "$root/build/client/selene-client" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1)
    [[ $(printf '%s\n' GLIBC_2.39 "$newest" | sort -V | tail -n 1) == GLIBC_2.39 ]] || { echo "The program needs $newest, which Ubuntu 24.04 doesn't have. Build it on an older system." >&2; exit 1; }
    if grep -qF "$HOME" "$root/build/client/selene-client"; then echo "The program contains the path of your home directory" >&2; exit 1; fi
    file=$root/build/release/selene-client-$tag-x86_64; mkdir -p "$root/build/release"
    install -m755 "$root/build/client/selene-client" "$file"
    install -m644 LICENSES.txt "$file-licenses.txt"
    printf '{\n  "url": "https://github.com/alimohammed1624/selene/releases/download/%s/%s",\n  "size": %s,\n  "sha256": "%s"\n}\n' \
      "$tag" "${file##*/}" "$(stat -c %s "$file")" "$(sha256sum "$file" | cut -d' ' -f1)" > "$root/setup/client-release.json"
    echo "Client: $file. setup/release.sh publishes it together with the other downloads";;
  *) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit 2;;
esac
