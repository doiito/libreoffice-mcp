"""The actual offline companion must contain current S3 inputs and usable links."""
import importlib.util
from pathlib import Path
import posixpath
import re
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
with patch.object(sys, 'path', [str(ROOT/'scripts'), *sys.path]):
    SPEC = importlib.util.spec_from_file_location('package_operator_docs', ROOT/'scripts/package_offline.py')
    MODULE = importlib.util.module_from_spec(SPEC)
    SPEC.loader.exec_module(MODULE)


class OfflineOperatorDocsTests(unittest.TestCase):
    def test_real_s3_example_is_included_without_credentials(self):
        files = MODULE.application_files()
        name = 'config/lomcp.s3.example.toml'
        self.assertEqual(files[name][0], (ROOT/name).read_bytes())
        self.assertEqual(files[name][1], 0o600)
        self.assertNotIn('s3-credentials.json', files)
        self.assertIn('schema v10', files['INSTALL.zh-CN.md'][0].decode())

    def test_all_markdown_links_in_actual_operator_payload_resolve_offline(self):
        files = MODULE.application_files()
        references = 0
        for name, (data, _) in files.items():
            if not name.endswith('.md'):
                continue
            for target in re.findall(r'\[[^\]\n]+\]\(([^)\n]+)\)', data.decode()):
                if target.startswith('#') or re.match(r'^[a-zA-Z][a-zA-Z0-9+.-]*:', target):
                    continue
                path = posixpath.normpath(posixpath.join(posixpath.dirname(name), target.split('#')[0]))
                self.assertIn(path, files, (name, target))
                references += 1
        self.assertGreater(references, 0)


if __name__ == '__main__':
    unittest.main()
