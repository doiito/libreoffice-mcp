#!/usr/bin/env python3
"""Small isolated measurer so the build driver's RSS cannot inflate its child."""
import json
import os
import signal
import subprocess
import sys
import tempfile
import time


def main():
    directory,timeout,*command=sys.argv[1:]
    timeout=float(timeout)
    started=time.perf_counter_ns()
    with tempfile.TemporaryFile(dir=directory) as output,tempfile.TemporaryFile(dir=directory) as errors:
        child=subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=output,stderr=errors)
        def interrupted(signum,frame):raise KeyboardInterrupt
        signal.signal(signal.SIGTERM,interrupted)
        try:
            deadline=time.monotonic()+timeout
            expired=False
            while True:
                pid,status,usage=os.wait4(child.pid,os.WNOHANG)
                if pid:break
                if time.monotonic()>=deadline:
                    expired=True;child.kill();_,status,usage=os.wait4(child.pid,0)
                    break
                time.sleep(0.01)
            child.returncode=os.waitstatus_to_exitcode(status)
            if expired:raise subprocess.TimeoutExpired(command,timeout)
            if child.returncode:raise subprocess.CalledProcessError(child.returncode,command)
            output.seek(0);raw=output.read(65537)
            if len(raw)>65536:raise ValueError('measurement output limit')
            print(json.dumps({'result':json.loads(raw),'usage':{'elapsed_seconds':(time.perf_counter_ns()-started)/1e9,'max_rss_kib':usage.ru_maxrss}}))
        finally:
            if child.returncode is None:child.kill();child.wait()

if __name__=='__main__':main()
