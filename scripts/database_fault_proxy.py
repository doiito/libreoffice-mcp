#!/usr/bin/env python3
"""Bounded loopback test proxy that discards an observed successful COMMIT.

Never stores or logs protocol payloads. Only the fixed control message is
recognized. Test-only plaintext connections are explicitly enabled; real TLS
identity tests bypass this proxy and connect directly to the TLS server.
"""
import socket
import struct
import threading


def exact(stream, length):
    if not 0 <= length <= 2 * 1024 * 1024:
        raise ValueError("test protocol frame outside bound")
    result = bytearray()
    while len(result) < length:
        part = stream.recv(length - len(result))
        if not part:
            raise EOFError()
        result.extend(part)
    return bytes(result)


def frame(stream, engine, startup=False):
    if engine == "postgresql":
        kind = b"" if startup else exact(stream, 1)
        size = exact(stream, 4)
        length = struct.unpack("!I", size)[0]
        if length < 4:
            raise ValueError("invalid PostgreSQL test frame")
        payload = exact(stream, length - 4)
        return kind + size + payload, kind, payload
    header = exact(stream, 4)
    length = int.from_bytes(header[:3], "little")
    payload = exact(stream, length)
    return header + payload, b"", payload


class CommitCutProxy:
    def __init__(self, engine, upstream_port, parent, *, listen_host="127.0.0.1", opaque=False):
        self.engine = engine
        self.upstream_port = upstream_port
        self.parent = parent
        self.opaque = opaque
        self.listener = socket.socket()
        self.listener.bind((listen_host, 0))
        self.listener.listen(32)
        self.listener.settimeout(0.2)
        self.port = self.listener.getsockname()[1]
        self.stopped = threading.Event()
        self.lock = threading.Lock()
        self.sockets = []
        self.threads = []
        self.claimed = False
        self.error = None
        self.acceptor = threading.Thread(target=self.accept, daemon=True)
        self.acceptor.start()

    def accept(self):
        while not self.stopped.is_set():
            try:
                downstream, _ = self.listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            try:
                upstream = socket.create_connection(("127.0.0.1", self.upstream_port), timeout=3)
                upstream.settimeout(None)
                for stream in (upstream, downstream):
                    stream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                with self.lock:
                    self.sockets.extend((upstream, downstream))
                cut = threading.Event()
                for target, args in ((self.copy if self.opaque else self.requests, (downstream, upstream, cut)),
                                     (self.copy if self.opaque else self.responses, (upstream, downstream, cut))):
                    thread = threading.Thread(target=self.pump, args=(target, args), daemon=True)
                    self.threads.append(thread)
                    thread.start()
            except OSError:
                downstream.close()

    def pump(self, target, args):
        try:
            target(*args)
        except (OSError, EOFError):
            pass
        except ValueError:
            self.error = "bounded test protocol validation failed"
        finally:
            for stream in args[:2]:
                try:
                    stream.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    def requests(self, downstream, upstream, cut):
        if self.engine == "postgresql":
            raw, _, _ = frame(downstream, self.engine, startup=True)
            upstream.sendall(raw)

        while not self.stopped.is_set():
            raw, kind, payload = frame(downstream, self.engine)
            commit = (kind == b"Q" and payload == b"COMMIT\0" if self.engine == "postgresql"
                      else payload == b"\x03COMMIT")
            if commit and (self.parent / "arm-commit").is_file():
                with self.lock:
                    if not self.claimed:
                        self.claimed = True
                        cut.set()
            upstream.sendall(raw)

    def copy(self, source, destination, _cut):
        while not self.stopped.is_set():
            data = source.recv(65536)
            if not data:
                return
            destination.sendall(data)

    def responses(self, upstream, downstream, cut):
        command_complete = False
        while not self.stopped.is_set():
            raw, kind, payload = frame(upstream, self.engine)
            if not cut.is_set():
                downstream.sendall(raw)
                continue
            if self.engine == "postgresql":
                if kind == b"C" and payload == b"COMMIT\0":
                    command_complete = True
                if kind != b"Z":
                    continue
                if not command_complete or payload != b"I":
                    raise ValueError("PostgreSQL commit was not confirmed")
            elif not (len(payload) >= 7 and payload[:3] == b"\0\0\0"
                      and int.from_bytes(payload[3:5], "little") & 1 == 0):
                raise ValueError("MariaDB commit was not confirmed")
            # This fixed marker is written only after a successful real server
            # acknowledgement. Client sees EOF instead of this acknowledgement.
            (self.parent / "commit-observed").write_text("server-commit-success/v1\n")
            return

    def close(self):
        self.stopped.set()
        self.listener.close()
        self.acceptor.join(timeout=3)
        for stream in self.sockets:
            try:
                stream.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            stream.close()
        for thread in self.threads:
            thread.join(timeout=3)
        if self.acceptor.is_alive() or any(thread.is_alive() for thread in self.threads):
            raise ValueError("test protocol proxy did not drain")
        if self.error:
            raise ValueError(self.error)
