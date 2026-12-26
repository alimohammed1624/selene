#!/usr/bin/env python3
"""Run QEMU with memory for the VM that was created here, as setup/selene does
(see create_memory there). Usage: with-memory.py SIZE COMMAND..., where SIZE is
like 12G, and @MEMORY@ in the command becomes the number of the open file."""
import fcntl, os, sys

memory = os.memfd_create("selene-memory", os.MFD_ALLOW_SEALING)
os.ftruncate(memory, int(sys.argv[1].removesuffix("G")) << 30)
fcntl.fcntl(memory, fcntl.F_ADD_SEALS, fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK)
os.execvp(sys.argv[2], [argument.replace("@MEMORY@", str(memory)) for argument in sys.argv[2:]])
