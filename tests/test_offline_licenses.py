"""License closure must include directory notices and match locked crate bytes."""
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from package_offline import license_material, verified_notice


class OfflineLicenseTests(unittest.TestCase):
    def test_nested_license_directory_preserves_separate_relative_paths(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for relative in ("LICENSES/MIT.txt", "LICENSES/Apache-2.0.txt", "NOTICE/vendor/MIT.txt"):
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(relative)
            (root / "README.md").write_text("not license material")
            self.assertEqual({path.relative_to(root).as_posix() for path in license_material(root)},
                             {"LICENSES/MIT.txt", "LICENSES/Apache-2.0.txt", "NOTICE/vendor/MIT.txt"})

    def test_symlink_and_parent_escape_cannot_enter_offline_notice_payload(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "crate"
            root.mkdir()
            outside = root.parent / "outside.txt"
            outside.write_text("outside")
            with self.assertRaisesRegex(ValueError, "unsafe license path"):
                license_material(root, "../outside.txt")
            (root / "LICENSES").symlink_to(outside)
            with self.assertRaisesRegex(ValueError, "symlink"):
                license_material(root)

    def test_extracted_notice_must_match_the_immutable_archive_entry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            notice = root / "LICENSES/MIT.txt"
            notice.parent.mkdir()
            notice.write_bytes(b"reviewed notice")
            archive = root / "sample.crate"
            with tarfile.open(archive, "w:gz") as output:
                entry = tarfile.TarInfo("sample-1.0.0/LICENSES/MIT.txt")
                entry.size = len(b"reviewed notice")
                output.addfile(entry, io.BytesIO(b"reviewed notice"))
            self.assertEqual(verified_notice(notice, root, archive, "sample-1.0.0"), b"reviewed notice")
            notice.write_bytes(b"changed extracted material")
            with self.assertRaisesRegex(ValueError, "differs from locked"):
                verified_notice(notice, root, archive, "sample-1.0.0")


if __name__ == "__main__":
    unittest.main()
