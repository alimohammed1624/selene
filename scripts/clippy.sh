#!/usr/bin/env bash
# Lint every crate for the platform it runs on. Warnings are errors.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); source "$root/scripts/rust-env.sh"; cd "$root"
"$root/scripts/bindings.sh" linux; "$root/scripts/bindings.sh" windows
jobs=()
lint() { CARGO_TARGET_DIR=$root/build/cargo-clippy/$1 cargo clippy --locked --quiet "${@:2}" -- -D warnings & jobs+=($!); }
lint core -p selene-core --all-targets
lint kmd -p selene-kmd --target x86_64-pc-windows-msvc
lint memory -p selene-memory --target x86_64-pc-windows-msvc
lint stall -p selene-kmd --target x86_64-pc-windows-msvc --features stall-once
lint tools -p selene-tools --target x86_64-pc-windows-gnullvm
# vkfill needs bindings from build-vulkan-tools.sh.
if [[ -f $root/build/bindings/vulkan.rs ]]; then lint vulkan -p selene-tools --features vulkan --target x86_64-pc-windows-gnullvm; fi
for job in "${jobs[@]}"; do wait "$job"; done
cargo fmt --all --check
