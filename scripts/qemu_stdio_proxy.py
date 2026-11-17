#!/usr/bin/env python3
"""Forward stdio MCP to the dedicated virtio console in the ARM test VM."""
import argparse
import os
import selectors
import socket
import sys


def run(path):
    connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    connection.settimeout(120)
    connection.connect(path)
    marker = bytearray()
    while not marker.endswith(b"\n"):
        data = connection.recv(1)
        if not data:
            raise RuntimeError("QEMU_STARTUP_EOF")
        marker.extend(data)
        if len(marker) > 128:
            raise RuntimeError("QEMU_STARTUP_PROTOCOL")
    if marker != b"LOMCP_QEMU_READY\n":
        raise RuntimeError("QEMU_STARTUP_PROTOCOL")
    connection.setblocking(False)
    selection = selectors.DefaultSelector()
    selection.register(sys.stdin.fileno(), selectors.EVENT_READ, "stdin")
    selection.register(connection, selectors.EVENT_READ, "socket")
    pending = bytearray()
    ended = False
    while True:
        events = selectors.EVENT_READ | (selectors.EVENT_WRITE if pending else 0)
        selection.modify(connection, events, "socket")
        for key, ready in selection.select(timeout=30):
            if key.data == "stdin":
                data = os.read(sys.stdin.fileno(), 64 * 1024)
                if not data:
                    ended = True
                    selection.unregister(sys.stdin.fileno())
                else:
                    pending.extend(data)
                    if len(pending) >= 1024 * 1024:
                        selection.unregister(sys.stdin.fileno())
            else:
                if ready & selectors.EVENT_WRITE and pending:
                    sent = connection.send(pending)
                    del pending[:sent]
                    if not ended and len(pending) < 1024 * 1024:
                        try:
                            selection.get_key(sys.stdin.fileno())
                        except KeyError:
                            selection.register(sys.stdin.fileno(), selectors.EVENT_READ, "stdin")
                if ready & selectors.EVENT_READ:
                    data = connection.recv(64 * 1024)
                    if not data:
                        return
                    while data:
                        data = data[os.write(sys.stdout.fileno(), data):]
        if ended and not pending:
            connection.close()
            return


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--socket", required=True)
    args = parser.parse_args()
    try:
        run(args.socket)
    except (OSError, RuntimeError) as error:
        code = str(error) if isinstance(error, RuntimeError) else type(error).__name__
        print("QEMU_MCP_TRANSPORT_FAILED:" + code, file=sys.stderr)
        raise SystemExit(1)
