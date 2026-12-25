#!/usr/bin/env python3
"""Average and 1% low frame rate from frame times in microseconds, one per line.
Usage: frame-times.py FILE   (a line "level" separates loading from play)"""
import sys
f=open(sys.argv[1]).read().split(); n=f.index("level") if "level" in f else len(f)
def show(name,v):
    if not v: return
    v=[int(x)/1000 for x in v]; s=sorted(v,reverse=True); k=max(1,len(v)//100); t=sum(v)
    print(f"{name}: {len(v)} frames in {t/1000:.1f} s, average {1000*len(v)/t:.1f} fps, 1% low {1000*k/sum(s[:k]):.1f} fps, over 100 ms: {sum(x>100 for x in v)}, worst {s[0]:.0f} ms")
show("menu and loading",f[:n]); show("level",[x for x in f[n+1:] if x!="level"])
