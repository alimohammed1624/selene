#!/bin/bash
# node.sh: number of the hidden screen's picture source.
. "$(dirname "$0")/env.sh"; sealed pw-dump | python3 -I -c 'import json,sys
for o in json.load(sys.stdin):
    if (o.get("info") or {}).get("props",{}).get("node.name")=="gamescope": print(o["id"]); break'
