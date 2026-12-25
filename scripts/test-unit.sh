#!/usr/bin/env bash
# Build and run the Linux-side unit tests with sanitizers.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd); out=$root/build/unit; mkdir -p "$out"
flags=(-std=c11 -D_DEFAULT_SOURCE -Wall -Wextra -Werror -g -O1 -fsanitize=address,undefined -fno-sanitize-recover=all -I"$root/src/common")
clang "${flags[@]}" -o "$out/virtqueue" "$root/tests/unit/test_virtqueue.c" "$root/src/common/virtqueue.c"
clang "${flags[@]}" -o "$out/wire" "$root/tests/unit/test_wire.c"
"$out/virtqueue"; "$out/wire"
