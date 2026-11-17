"""A sandbox freeze must include every local build input used by the guest."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import snapshot_sandbox


class SnapshotTests(unittest.TestCase):
    def make_source(self, root):
        source = root / "upstream"
        files = {
            "go.mod": "module example.test/sandbox\n",
            ".cargo/config.toml": "[net]\noffline = true\n",
            "LICENSE": "fixture license\n",
            "internal/sandbox/manager.go": "package sandbox\n",
            "internal/controlgrpc/testdata/actual-rest-encoder-samples.json": "[]\n",
            "linux-guest/Cargo.toml": '[dependencies]\nruntime-allocator = { path = "../runtime-allocator" }\n',
            "linux-guest/Cargo.lock": "# fixture lock\n",
            "linux-guest/src/main.rs": "fn main() {}\n",
            "runtime-allocator/Cargo.toml": '[package]\nname = "runtime-allocator"\n',
            "runtime-allocator/src/lib.rs": "pub fn allocation() {}\n",
            "assets/trust/roots.pem": "fixture trust root\n",
            "tests/fixtures/document-wire.json": '{"version": 2}\n',
            "tests/guest_inference_vsock_shim.c": "int guest_probe(void) { return 0; }\n",
            "scripts/test-guest-inference.py": "print('guest probe')\n",
            "sdk/python/osv_sandbox_client.py": "class Client: pass\n",
            "guest-sdk/node/index.mjs": "export const probe = true;\n",
            "api/contracts/openapi.json": "{}\n",
            "api/control/v1/control.proto": "syntax = \"proto3\";\n",
            "api/control/v1/field-numbers.json": "{}\n",
            "api/control/v1/control.pb.go": "package controlv1\n",
            "assets/build/protoc/33.0/bin/protoc": "fixture protoc\n",
            "assets/build/go-tools/bin/protoc-gen-go": "fixture generator\n",
            "assets/build/cargo-vendor/base64/.cargo-checksum.json": "{}\n",
            "vendor/modules.txt": "# fixture vendored modules\n",
            "docs/contracts/http-errors-v2.schema.json": "{}\n",
            "osv-native/include/osv/vsock.h": "#pragma once\n",
            "scripts/__pycache__/stale.pyc": "generated cache\n",
            "deploy/linux-guest-rootfs.Dockerfile": "FROM scratch\n",
            "scripts/build-firecracker-linux-rootfs.sh": "#!/bin/sh\n",
            "linux-guest/target/debug/ignored.rlib": "ephemeral build artifact\n",
        }
        for relative, content in files.items():
            path = source / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        (source / "assets/build/protoc/33.0/bin/protoc").chmod(0o755)
        return source, files

    def test_frozen_guest_has_local_crate_trust_and_wire_fixture(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, files = self.make_source(root)
            destination = root / "snapshot"
            with patch.object(snapshot_sandbox.subprocess, "check_output", return_value="fixture-head\n"):
                manifest = snapshot_sandbox.snapshot(source, destination)
            for relative in ("runtime-allocator/Cargo.toml", "runtime-allocator/src/lib.rs",
                             ".cargo/config.toml",
                             "internal/controlgrpc/testdata/actual-rest-encoder-samples.json",
                             "assets/trust/roots.pem", "tests/fixtures/document-wire.json",
                             "tests/guest_inference_vsock_shim.c", "scripts/test-guest-inference.py",
                             "sdk/python/osv_sandbox_client.py", "guest-sdk/node/index.mjs",
                             "api/contracts/openapi.json", "api/control/v1/control.proto",
                             "api/control/v1/field-numbers.json", "api/control/v1/control.pb.go",
                             "assets/build/protoc/33.0/bin/protoc",
                             "assets/build/go-tools/bin/protoc-gen-go", "vendor/modules.txt",
                             "assets/build/cargo-vendor/base64/.cargo-checksum.json",
                             "docs/contracts/http-errors-v2.schema.json",
                             "osv-native/include/osv/vsock.h"):
                self.assertIn(relative, manifest["sha256"])
                self.assertEqual((destination / relative).read_text(), files[relative])
            self.assertNotIn("linux-guest/target/debug/ignored.rlib", manifest["sha256"])
            self.assertNotIn("scripts/__pycache__/stale.pyc", manifest["sha256"])
            self.assertTrue((destination / "assets/build/protoc/33.0/bin/protoc").stat().st_mode & 0o111)
            self.assertEqual((source / "runtime-allocator/src/lib.rs").read_text(), files["runtime-allocator/src/lib.rs"])

    def test_symlinked_build_input_fails_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, _ = self.make_source(root)
            (source / "assets/trust/roots.pem").unlink()
            (source / "assets/trust/roots.pem").symlink_to(root / "secret.pem")
            (root / "secret.pem").write_text("external input\n")
            with self.assertRaisesRegex(ValueError, "symlink"):
                snapshot_sandbox.snapshot(source, root / "snapshot")
