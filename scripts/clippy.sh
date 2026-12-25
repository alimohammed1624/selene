#!/usr/bin/env bash
# Lint every crate for the platform it runs on. Warnings are errors.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); source "$root/scripts/rust-env.sh"; cd "$root"
export CARGO_TARGET_DIR=$root/build/cargo-clippy
"$root/scripts/bindings.sh" linux; "$root/scripts/bindings.sh" windows
lint() { cargo clippy --locked --quiet "$@" -- -D warnings; }
lint -p selene-core --all-targets
lint -p selene-kmd --target x86_64-pc-windows-msvc
lint -p selene-kmd --target x86_64-pc-windows-msvc --features stall-once
lint -p selene-tools --target x86_64-pc-windows-gnullvm
cargo fmt --all --check
