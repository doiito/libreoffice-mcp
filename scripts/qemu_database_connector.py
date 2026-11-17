#!/usr/bin/env python3
"""Bounded opaque TLS guestfwd to one owned loopback database endpoint."""
import argparse
import json
import os
from pathlib import Path
import socket
import stat
import sys

from qemu_s3_connector import bridge


def endpoint(path):
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.getuid()
            or stat.S_IMODE(info.st_mode) != 0o600 or info.st_size > 1024):
        raise ValueError("invalid owned endpoint file")
    value = json.loads(path.read_text())
    if (set(value) != {"host", "port"} or value["host"] != "127.0.0.1"
            or type(value["port"]) is not int or not 1 <= value["port"] <= 65535):
        raise ValueError("invalid owned loopback endpoint")
    return value["port"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--endpoint-config", type=Path, required=True)
    args = parser.parse_args()
    try:
        with socket.create_connection(("127.0.0.1", endpoint(args.endpoint_config)), timeout=5) as connection:
            bridge(connection, idle_seconds=120)
    except (OSError, ValueError):
        print("QEMU_DATABASE_FORWARD_FAILED", file=sys.stderr)
        raise SystemExit(1)
