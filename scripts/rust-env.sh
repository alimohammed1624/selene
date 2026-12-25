# Sourced by the build scripts: use the pinned toolchain in .toolchain, never the
# user's own, and keep every output in build.
export RUSTUP_HOME=$root/.toolchain/rustup CARGO_HOME=$root/.toolchain/cargo CARGO_TARGET_DIR=$root/build/cargo
export PATH=$RUSTUP_HOME/toolchains/1.99.1-x86_64-unknown-linux-gnu/bin:$root/.toolchain/bindgen/bin:$PATH
[[ -x $RUSTUP_HOME/toolchains/1.99.1-x86_64-unknown-linux-gnu/bin/cargo && -x $root/.toolchain/bindgen/bin/bindgen ]] ||
  { echo "Rust toolchain missing: see Build in README.md" >&2; exit 1; }
