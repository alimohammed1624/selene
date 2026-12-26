#!/usr/bin/env bash
# Build the program that shows Windows in Moonlight, with the pinned Rust in .toolchain.
# Usage: stream/build.sh [build|check|release TAG]
#   build        build/stream/selene-stream, which "selene stream" uses (default)
#   check        formatting, Clippy with warnings as errors, the licences and the unit tests
#   release TAG  the file for a GitHub release in build/release, and
#                setup/stream-release.json, which has setup/selene download it
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); version=1.99.1
export RUSTUP_HOME=$root/.toolchain/rustup CARGO_HOME=$root/.toolchain/cargo CARGO_TARGET_DIR=$root/build/stream/target
rust=$RUSTUP_HOME/toolchains/$version-x86_64-unknown-linux-gnu; built=$root/build/stream/selene-stream
[[ -x $rust/bin/cargo ]] || { echo "Rust $version is missing: see \"Fetch Rust\" in README.md" >&2; exit 1; }
pkg-config --exists 'freerdp3 >= 3.15' freerdp-client3 winpr3 'gstreamer-app-1.0 >= 1.24' gstreamer-video-1.0 opus ||
  { echo "The development files of FreeRDP 3.15, GStreamer 1.24 or newer, or Opus are missing" >&2; exit 1; }
export PATH=$rust/bin:$PATH CARGO_BUILD_JOBS=${JOBS:-12}
# Keep the names of local directories out of the program. Rust applies the last one that fits.
export RUSTFLAGS="--remap-path-prefix=$HOME=home --remap-path-prefix=$root=selene"
cd "$root/stream"

build() { cargo build --release --locked "$@"; install -Dm755 "$CARGO_TARGET_DIR/release/selene-stream" "$built"; }
licenses() { cargo metadata --format-version 1 --locked --features portable --filter-platform x86_64-unknown-linux-gnu | python3 -I licenses.py "$rust"; }

case ${1:-build} in
  build) build; echo "Built $built";;
  check)
    cargo fmt --check; (cd moonlight/crate && cargo fmt --check)
    licenses | cmp - LICENSES.txt || { echo "LICENSES.txt is out of date. Run: stream/build.sh licenses" >&2; exit 1; }
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked --quiet
    (cd moonlight/crate && CARGO_TARGET_DIR=$CARGO_TARGET_DIR/moonlight && export CARGO_TARGET_DIR &&
      cargo clippy --locked --all-targets --all-features -- -D warnings && cargo test --locked --quiet);;
  licenses) new=$(licenses); printf '%s\n' "$new" > LICENSES.txt;;
  release)
    tag=${2:?name the release, like v0.3.0}
    # Distributions have different versions of OpenSSL, so this program brings its own. Its names must
    # stay inside: FreeRDP uses the system's OpenSSL in the same process.
    RUSTFLAGS+=" -Clink-arg=-Wl,--exclude-libs,ALL"; build --features portable
    if cargo tree --locked --features portable -e features | grep -q 'selene-moonlight feature "lab"'; then echo "The test feature \"lab\" is on" >&2; exit 1; fi
    if objdump -T "$built" | grep -E ' (SSL|EVP|CRYPTO|OPENSSL)_'; then echo "The program shows its own OpenSSL to other libraries" >&2; exit 1; fi
    if objdump -p "$built" | grep -E 'NEEDED.*(ssl|crypto)'; then echo "The program needs the system's OpenSSL" >&2; exit 1; fi
    # Ubuntu 24.04 is the oldest system it should run on. It has glibc 2.39.
    newest=$(objdump -T "$built" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1)
    [[ $(printf '%s\n' GLIBC_2.39 "$newest" | sort -V | tail -n 1) == GLIBC_2.39 ]] || { echo "The program needs $newest, which Ubuntu 24.04 doesn't have. Build it on an older system." >&2; exit 1; }
    if grep -qF "$HOME" "$built"; then echo "The program contains the path of your home directory" >&2; exit 1; fi
    file=$root/build/release/selene-stream-$tag-x86_64; install -Dm755 "$built" "$file"; "$file" --licenses > "$file-licenses.txt"
    printf '{\n  "url": "https://github.com/alimohammed1624/selene/releases/download/%s/%s",\n  "size": %s,\n  "sha256": "%s"\n}\n' \
      "$tag" "${file##*/}" "$(stat -c %s "$file")" "$(sha256sum "$file" | cut -d' ' -f1)" > "$root/setup/stream-release.json"
    echo "Upload $file and $file-licenses.txt to the release $tag, then commit setup/stream-release.json";;
  *) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2;;
esac
