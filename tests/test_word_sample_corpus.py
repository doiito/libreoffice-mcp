"""Reference inputs must remain real, reviewed and immutable."""
import importlib.util
import json
from pathlib import Path
import shutil
import tempfile
import unittest

ROOT=Path(__file__).resolve().parents[1]
SPEC=importlib.util.spec_from_file_location("word_corpus",ROOT/"scripts/word_sample_corpus.py")
CORPUS=importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CORPUS)


@unittest.skipUnless((ROOT / "tests/word_samples.manifest.json").is_file()
                     and (ROOT / "tests/word_samples").is_dir(),
                     "private reviewed template corpus is not distributed in public source")
class ReferenceCorpusTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name)
        shutil.copytree(ROOT/"tests/word_samples",self.root/"tests/word_samples")
        shutil.copyfile(ROOT/"tests/word_samples.manifest.json",self.root/"tests/word_samples.manifest.json")

    def test_reviewed_originals_include_both_business_bookmark_classes(self):
        rows=CORPUS.check_corpus(self.root)
        self.assertEqual(len(rows),7)
        self.assertEqual(sum(row["bookmarks"] for row in rows),726)
        self.assertEqual(sum(row["business_bookmarks"]==0 for row in rows),3)

    def test_missing_added_and_changed_reference_inputs_fail_closed(self):
        directory=self.root/"tests/word_samples"
        source=next(directory.glob("*.docx"))
        original=source.read_bytes()
        source.unlink()
        with self.assertRaises(ValueError): CORPUS.check_corpus(self.root)
        source.write_bytes(original)
        extra=directory/"unreviewed.docx"
        extra.write_bytes(original)
        with self.assertRaises(ValueError): CORPUS.check_corpus(self.root)
        extra.unlink()
        source.write_bytes(original+b"changed ZIP trailer")
        with self.assertRaises(ValueError): CORPUS.check_corpus(self.root)

    def test_test_only_provenance_cannot_be_silently_relabelled(self):
        path=self.root/"tests/word_samples.manifest.json"
        data=json.loads(path.read_text())
        data["source"]="synthetic"
        path.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError,"provenance"): CORPUS.check_corpus(self.root)


if __name__=="__main__":
    unittest.main()
