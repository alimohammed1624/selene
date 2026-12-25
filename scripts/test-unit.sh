#!/usr/bin/env bash
# Run the Linux-side unit tests, including layout checks against the C headers.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); source "$root/scripts/rust-env.sh"
"$root/scripts/bindings.sh" linux
cargo test --manifest-path "$root/Cargo.toml" --locked --quiet -p selene-core
