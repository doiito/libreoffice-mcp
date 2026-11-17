"""Binary additions must be authenticated before materialization."""
import gzip
import hashlib
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import apply_sandbox_overlay


class BinaryOverlayTests(unittest.TestCase):
    def archive(self, root, name, body, *, kind=tarfile.REGTYPE):
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w") as archive:
            entry = tarfile.TarInfo(name)
            entry.type = kind
            entry.size = len(body) if kind == tarfile.REGTYPE else 0
            entry.mode = 0o600
            archive.addfile(entry, io.BytesIO(body) if kind == tarfile.REGTYPE else None)
        compressed = gzip.compress(raw.getvalue(), mtime=0)
        (root / "document-channel-extra.tar.gz").write_bytes(compressed)
        return hashlib.sha256(compressed).hexdigest()

    def lock(self, name, body, archive_sha):
        digest = hashlib.sha256(body).hexdigest()
        return {"extra_archive_sha256": archive_sha,
                "extra_files": {name: {"sha256": digest, "mode": 0o600}},
                "modified_files": {name: {"base_sha256": None,
                                          "patched_sha256": digest}}}

    def test_authenticated_binary_file_is_loaded(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            body = b"\x00\x01binary\xff"
            name = "api/control/v1/control.descriptor.pb"
            lock = self.lock(name, body, self.archive(root, name, body))
            with patch.object(apply_sandbox_overlay, "ROOT", root):
                self.assertEqual(apply_sandbox_overlay.locked_extra(lock), {name: body})

    def test_digest_tamper_and_unsafe_member_fail_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            name = "api/control/v1/control.descriptor.pb"
            body = b"binary"
            digest = self.archive(root, name, body)
            with patch.object(apply_sandbox_overlay, "ROOT", root):
                bad = self.lock(name, b"different", digest)
                with self.assertRaisesRegex(ValueError, "digest/mode"):
                    apply_sandbox_overlay.locked_extra(bad)
                unsafe = self.lock("../outside", body,
                                   self.archive(root, "../outside", body))
                with self.assertRaisesRegex(ValueError, "unsafe binary overlay"):
                    apply_sandbox_overlay.locked_extra(unsafe)


if __name__ == "__main__":
    unittest.main()
