"""Guard the public-source privacy boundary with synthetic inputs."""
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("publication", ROOT / "scripts/prepare_publication.py")
PUBLICATION = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PUBLICATION)


class PublicationBoundaryTests(unittest.TestCase):
    def test_private_paths_and_documents_are_excluded(self):
        for path in ("test-results/session.json", "tests/word_samples/template.docx",
                     "docs/testing/reference/local.txt", "nested/node_modules/package.js",
                     "private/document.pdf", ".aws/credentials"):
            self.assertTrue(PUBLICATION.excluded(path, False), path)
        self.assertFalse(PUBLICATION.excluded("crates/lo-bridge/src/lib.rs", False))

    def test_private_environment_values_are_rejected(self):
        for value in (b"203.0.113.10", b"8.8." + b"8.8", b"nas" + b".example.invalid",
                      b"/home/" + b"operator/private", b"-----BEGIN " + b"PRIVATE KEY-----"):
            if value == b"203.0.113.10":
                # Documentation-only TEST-NET addresses are not real hosts.
                PUBLICATION.inspect_data("sample.txt", value)
            else:
                with self.assertRaises(ValueError):
                    PUBLICATION.inspect_data("sample.txt", value)

    def test_deterministic_test_key_is_scoped_to_fixture(self):
        material = b"-----BEGIN " + b"PRIVATE KEY-----\nsynthetic\n"
        PUBLICATION.inspect_data("crates/lo-bridge/tests/fixtures/tls/client-key.pem", material)
        with self.assertRaises(ValueError):
            PUBLICATION.inspect_data("config/client-key.pem", material)


if __name__ == "__main__":
    unittest.main()
