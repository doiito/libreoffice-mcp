"""Real git merge conflict counts must not discard the staged merge report."""
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT/"scripts"))
from rebase_sandbox_overlay import merge_file


class MergeTests(unittest.TestCase):
    def test_two_conflict_regions_are_reviewable_and_inputs_unchanged(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            lines = [f"line {number}\n" for number in range(50)]
            ours, theirs = list(lines), list(lines)
            for number in [5, 35]:
                ours[number] = f"ours {number}\n"
                theirs[number] = f"theirs {number}\n"
            for name, content in [("base", lines), ("ours", ours), ("theirs", theirs)]:
                (root/name).write_text("".join(content))
            before = {name:(root/name).read_bytes() for name in ["base", "ours", "theirs"]}
            merged, conflicts = merge_file(root/"ours", root/"base", root/"theirs")
            self.assertTrue(conflicts)
            self.assertEqual(merged.count(b"<<<<<<<"), 2)
            for name, content in before.items():
                self.assertEqual((root/name).read_bytes(), content)

    def test_missing_input_is_a_fatal_merge_error(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary)/"missing"
            with self.assertRaisesRegex(ValueError, "merge failed"):
                merge_file(path, path, path)
