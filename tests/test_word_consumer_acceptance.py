"""External consumer evidence stays bound to every reviewed source sample."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'scripts/word_consumer_acceptance.py'
SPEC = importlib.util.spec_from_file_location('word_consumer_gate', SOURCE)
GATE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GATE)


@unittest.skipUnless(GATE.MANIFEST.is_file(),
                     "private reviewed template manifest is not distributed in public source")
class WordConsumerAcceptanceTests(unittest.TestCase):
    def record(self):
        manifest = json.loads(GATE.MANIFEST.read_text())
        return {
            'schema_version': 1,
            'status': 'passed',
            'manifest_sha256': hashlib.sha256(GATE.MANIFEST.read_bytes()).hexdigest(),
            'consumers': ['reviewed-office-consumer'],
            'samples': [{
                'file': row['file'], 'sha256': row['sha256'],
                'consumers': ['reviewed-office-consumer'], 'opened': True,
                'content_reviewed': True, 'formatting_reviewed': True,
                'bookmarks_reviewed': True,
            } for row in manifest['files']],
        }

    def test_accepts_only_complete_current_manifest_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'record.json'
            value = self.record()
            path.write_text(json.dumps(value))
            self.assertEqual(GATE.validate(path)['samples'], 7)
            for mutate in (
                lambda record: record.update(manifest_sha256='0' * 64),
                lambda record: record['samples'].pop(),
                lambda record: record['samples'][0].update(formatting_reviewed=False),
                lambda record: record.update(consumers=[]),
            ):
                value = self.record()
                mutate(value)
                path.write_text(json.dumps(value))
                with self.assertRaises(ValueError):
                    GATE.validate(path)


if __name__ == '__main__':
    unittest.main()
