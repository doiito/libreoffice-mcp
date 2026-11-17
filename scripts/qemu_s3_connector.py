#!/usr/bin/env python3
"""Transparent guestfwd transport to existing, local acceptance S3 services.

One process per QEMU TCP connection. No parsing, signing or stderr payloads;
the guest SDK speaks directly to the real backend. Both buffers are bounded.
"""
import argparse
import os
import selectors
import socket
import sys
import time

PORTS = {"rustfs": 9900, "minio": 9000}
BUFFER_BYTES = 65536


def bridge(connection, idle_seconds=30):
    connection.setblocking(False)
    os.set_blocking(sys.stdin.fileno(), False)
    os.set_blocking(sys.stdout.fileno(), False)
    outgoing = bytearray()
    incoming = bytearray()
    input_eof = remote_eof = write_closed = False
    deadline = time.monotonic() + idle_seconds
    with selectors.DefaultSelector() as selection:
        def watch(file, events, label):
            try:
                selection.get_key(file)
            except KeyError:
                if events:
                    selection.register(file, events, label)
            else:
                if events:
                    selection.modify(file, events, label)
                else:
                    selection.unregister(file)
        while True:
            if input_eof and not outgoing and not write_closed:
                connection.shutdown(socket.SHUT_WR)
                write_closed = True
            if input_eof and remote_eof and not outgoing and not incoming:
                return
            watch(sys.stdin.fileno(), selectors.EVENT_READ if not input_eof and len(outgoing) < BUFFER_BYTES else 0, "input")
            watch(sys.stdout.fileno(), selectors.EVENT_WRITE if incoming else 0, "output")
            events = (selectors.EVENT_READ if not remote_eof and len(incoming) < BUFFER_BYTES else 0) | (selectors.EVENT_WRITE if outgoing else 0)
            watch(connection, events, "remote")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("QEMU_S3_IDLE_TIMEOUT")
            for key, ready in selection.select(remaining):
                try:
                    if key.data == "input":
                        data = os.read(key.fd, BUFFER_BYTES - len(outgoing))
                        if data:
                            outgoing.extend(data)
                        else:
                            input_eof = True
                    elif key.data == "output":
                        sent = os.write(key.fd, incoming)
                        del incoming[:sent]
                    else:
                        if ready & selectors.EVENT_WRITE and outgoing:
                            sent = connection.send(outgoing)
                            del outgoing[:sent]
                        if ready & selectors.EVENT_READ:
                            data = connection.recv(BUFFER_BYTES - len(incoming))
                            if data:
                                incoming.extend(data)
                            else:
                                remote_eof = True
                    deadline = time.monotonic() + idle_seconds
                except BlockingIOError:
                    continue


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider", choices=PORTS, required=True)
    args = parser.parse_args()
    try:
        with socket.create_connection(("127.0.0.1", PORTS[args.provider]), timeout=5) as connection:
            bridge(connection)
    except OSError:
        print("QEMU_S3_FORWARD_FAILED", file=sys.stderr)
        raise SystemExit(1)
