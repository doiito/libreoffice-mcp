#!/usr/bin/env python3
"""Test-only exec wrapper: preserve PID for a precisely targeted crash test.

Never writes to MCP stdout and never changes service configuration or protocol.
"""
import os
from pathlib import Path
import sys

ROOT=Path(__file__).resolve().parents[1]

def main():
    server,config,pid_file=map(Path,sys.argv[1:])
    pid_file=pid_file.resolve()
    if not pid_file.is_relative_to(ROOT/"test-runtime"):
        raise RuntimeError("fixture PID file must stay in project test-runtime")
    fd=os.open(pid_file,os.O_WRONLY|os.O_CREAT|os.O_TRUNC|os.O_NOFOLLOW,0o600)
    with os.fdopen(fd,"w") as out:
        out.write(str(os.getpid()));out.flush();os.fsync(out.fileno())
    os.execv(server,[str(server),"serve","--config",str(config)])

if __name__=="__main__": main()
