#!/usr/bin/env bash
# Reject driver images that Windows refuses to load or crashes on.
set -euo pipefail
llvm-readobj --file-headers --sections "$1" | awk '
  /TERMINAL_SERVER_AWARE/ {print "terminal-server-aware flag set: Windows fails the load with STATUS_CONFLICTING_ADDRESSES"; bad=1}
  / Name:/ {name=$2}
  /Characteristics \[ \(0x0\)/ {print "section without access flags: " name " (can bugcheck during load)"; bad=1}
  END {exit bad}'
