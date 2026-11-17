"""Bounded edit request loading; the executable itself is covered by real MCP."""
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[1] / 'agent_document_edit.py'
sys.path.insert(0, str(SOURCE.parent))
try:
    SPEC = importlib.util.spec_from_file_location('agent_edit_example', SOURCE)
    EDIT = importlib.util.module_from_spec(SPEC)
    SPEC.loader.exec_module(EDIT)
finally:
    sys.path.pop(0)


class EditRequestTests(unittest.TestCase):
    def test_loader_preserves_reviewed_values_and_rejects_duplicates_nonfinite_and_oversize(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'request.json'
            path.write_text('{"op":"edit","idempotency_key":"stable","edits":[{"replacement":"原文\\n新行","format":{"bold":false}}]}')
            request = EDIT.request(path)
            self.assertEqual(request['edits'][0]['replacement'], '原文\n新行')
            self.assertIs(request['edits'][0]['format']['bold'], False)
            for invalid in ['{"op":"edit","op":"edit","idempotency_key":"stable"}',
                            '{"op":"edit","idempotency_key":"stable","edits":[{"format":{"bold":false,"bold":true}}]}',
                            '{"op":"edit","idempotency_key":"stable","offset":NaN}',
                            '{"op":"edit"}', '{"op":"info","idempotency_key":"stable"}',
                            '{"op":"edit","idempotency_key":"","pad":"' + 'a' * (256 * 1024) + '"}']:
                path.write_text(invalid)
                with self.assertRaises(ValueError):
                    EDIT.request(path)

    def test_loader_accepts_an_explicit_idempotent_block_edit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'blocks.json'
            path.write_text('{"op":"edit_blocks","idempotency_key":"stable","edits":[{"position":"replace","blocks":[]}]}')
            value = EDIT.request(path)
            self.assertEqual(value['op'], 'edit_blocks')
            self.assertEqual(value['edits'][0]['blocks'], [])

    def test_structural_bookmark_requests_negotiate_the_narrow_capability(self):
        paragraph = {'op':'edit_blocks','idempotency_key':'stable','edits':[{
            'target':{'kind':'paragraph','part':'word/document.xml','paragraph':0},
            'position':'replace','blocks':[]}]}
        bookmark = {'op':'edit_blocks','idempotency_key':'stable','edits':[{
            'target':{'kind':'bookmark','part':'word/document.xml','name':'section'},
            'position':'replace','blocks':[{'kind':'paragraph','runs':[{'text':'new'}]}]}]}
        self.assertEqual(EDIT.required_capabilities({'op':'edit'}), ('native_document_inline_edit',))
        self.assertEqual(EDIT.required_capabilities(paragraph), ('native_document_block_edit',))
        self.assertEqual(
            EDIT.required_capabilities(bookmark),
            ('native_document_block_edit', 'native_document_structural_bookmark_edit'),
        )
