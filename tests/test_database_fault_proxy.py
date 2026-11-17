"""Negative controls for evidence: a non-commit must never earn a success marker."""
import importlib.util
from pathlib import Path
import struct
import tempfile
import threading
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "scripts/database_fault_proxy.py"
SPEC = importlib.util.spec_from_file_location("database_fault_proxy", SOURCE)
PROXY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROXY)


class Fragmented:
    def __init__(self, body):
        self.body = body
        self.forwarded = bytearray()

    def recv(self, length):
        part, self.body = self.body[:min(length, 1)], self.body[min(length, 1):]
        return part

    def sendall(self, data):
        self.forwarded.extend(data)


def postgres(kind, payload):
    return kind + struct.pack("!I", len(payload) + 4) + payload


def mariadb(payload):
    return len(payload).to_bytes(3, "little") + b"\0" + payload


class DatabaseFaultProxyTests(unittest.TestCase):
    def observe(self, engine, body, accepted):
        with tempfile.TemporaryDirectory() as directory:
            proxy = object.__new__(PROXY.CommitCutProxy)
            proxy.engine, proxy.parent = engine, Path(directory)
            proxy.stopped = threading.Event()
            cut = threading.Event()
            cut.set()
            downstream = Fragmented(b"")
            if accepted:
                proxy.responses(Fragmented(body), downstream, cut)
                self.assertEqual((proxy.parent / "commit-observed").read_text(), "server-commit-success/v1\n")
            else:
                with self.assertRaises((ValueError, EOFError)):
                    proxy.responses(Fragmented(body), downstream, cut)
                self.assertFalse((proxy.parent / "commit-observed").exists())
            self.assertEqual(downstream.forwarded, b"", "commit acknowledgement escaped cut")

    def test_postgresql_requires_commit_tag_and_ready_idle_before_marker(self):
        self.observe("postgresql", postgres(b"C", b"COMMIT\0") + postgres(b"Z", b"I"), True)
        for body in (postgres(b"C", b"ROLLBACK\0") + postgres(b"Z", b"I"),
                     postgres(b"Z", b"I"),
                     postgres(b"C", b"COMMIT\0") + postgres(b"Z", b"T"),
                     postgres(b"C", b"COMMIT\0")):
            with self.subTest(body_digest_length=len(body)):
                self.observe("postgresql", body, False)

    def test_mariadb_requires_success_and_transaction_no_longer_active(self):
        self.observe("mariadb", mariadb(b"\0\0\0\x02\0\0\0"), True)
        for payload in (b"\xff\x01\0failed", b"\0\0\0\x03\0\0\0", b"\0\0", b"\xfe\0\0\0\0\0\0"):
            self.observe("mariadb", mariadb(payload), False)

    def test_unbounded_and_truncated_frames_cannot_approve_commit(self):
        self.observe("postgresql", b"C" + struct.pack("!I", 2 * 1024 * 1024 + 5), False)
        self.observe("postgresql", b"C" + struct.pack("!I", 3), False)
        self.observe("mariadb", b"\xff\xff\xff\0", False)
        self.observe("mariadb", b"\x07\0\0\0\0", False)


if __name__ == "__main__":
    unittest.main()
