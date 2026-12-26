#!/bin/bash
# server.sh NAME [options]: the example server in the sandbox, commands through the pipe run/NAME.in.
. "$(dirname "$0")/env.sh"
name=$1; shift; rm -f "$RUN/$name.in"; mkfifo "$RUN/$name.in"
exec 9<>"$RUN/$name.in"
exec $INNER bwrap "${SEAL[@]}" --tmpfs /dev/input "$LIB/crate/target/release/examples/test_picture" --port "$PORT" --state "$RUN/state" --pin 1234 "$@" <&9
