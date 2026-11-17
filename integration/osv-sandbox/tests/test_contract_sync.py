"""Actual source declarations and operator documentation must stay aligned."""
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT/"scripts"))
SPEC = importlib.util.spec_from_file_location("contract_sync", ROOT/"scripts/sync_sandbox_contract.py")
SYNC = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SYNC)


class ContractSyncTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory, lock = SYNC.reusable_materialization()
        cls.catalogue = SYNC.render(directory, lock)
        cls.body = (ROOT/"docs/contracts/sandbox-document-v1.md").read_text()

    def test_actual_go_declarations_and_route_docs_agree(self):
        SYNC.verify_markdown(self.catalogue, self.body)
        self.assertEqual(self.catalogue["constants"]["documentInputFileLimit"], 50*1024*1024)
        self.assertIn("runtime_revision", {row["field"] for row in self.catalogue["declarations"]["DocumentRequest"]})
        self.assertIn("require-production", self.catalogue["cli_flags"]["osv-sandboxd"])

    def test_removing_cancel_fence_route_from_docs_fails(self):
        changed = "\n".join(line for line in self.body.splitlines() if "POST `/v1/document-jobs/cancel`" not in line)
        with self.assertRaisesRegex(ValueError, "route table"):
            SYNC.verify_markdown(self.catalogue, changed)

    def test_old_protocol_text_cannot_pass(self):
        with self.assertRaisesRegex(ValueError, "current constant"):
            SYNC.verify_markdown(self.catalogue, self.body.replace("fc-agent/v2-documents", "fc-agent/v1"))

    def test_generated_catalogue_cannot_hide_stale_manual_version_or_origin_headers(self):
        manual, generated = self.body.split(SYNC.BEGIN, 1)
        for current, obsolete in [("osv-document/v2", "osv-document/v1"),
                                  ("osv-document-launcher/v2", "osv-document-launcher/v1"),
                                  ("X-Document-Broker-ID", "X-Old-Broker"),
                                  ("X-Document-Tenant-Scope", "X-Old-Scope")]:
            with self.subTest(constant=current):
                self.assertIn(current, manual)
                with self.assertRaisesRegex(ValueError, "current constant"):
                    SYNC.verify_markdown(self.catalogue, manual.replace(current, obsolete)+SYNC.BEGIN+generated)

    def test_constant_parser_never_evaluates_programs(self):
        self.assertEqual(SYNC.integer("512 << 20"), 512*1024*1024)
        with self.assertRaises(ValueError):
            SYNC.integer("__import__('os').getcwd()")

    def test_current_version_in_introduction_cannot_hide_an_obsolete_wire_instruction(self):
        for current, obsolete, error in [
                ("| protocol | `osv-document/v2` |", "| protocol | `osv-document/v1` |", "request protocol table"),
                ("内部root RPC为`osv-document-launcher/v2`", "内部root RPC为`osv-document-launcher/v1`", "RPC instructions")]:
            with self.subTest(instruction=current):
                self.assertIn(current,self.body)
                with self.assertRaisesRegex(ValueError,error):
                    introduction = "Current versions: osv-document/v2 osv-document-launcher/v2\n"
                    SYNC.verify_markdown(self.catalogue,introduction+self.body.replace(current,obsolete))

    def test_old_field_limit_or_cli_declarations_fail(self):
        for old, changed in [("`cleanup_confirmed`", "`cleanup_done`"),
                             ("`52428800`", "`1048576`"),
                             ("`--require-production`", "`--allow-development`")]:
            with self.subTest(declaration=old):
                self.assertIn(old, self.body)
                with self.assertRaisesRegex(ValueError, "differs from implementation"):
                    SYNC.verify_markdown(self.catalogue, self.body.replace(old, changed))

    def test_missing_or_duplicate_generated_section_fails(self):
        for changed in [self.body.replace(SYNC.BEGIN, ""), self.body+SYNC.BEGIN]:
            with self.assertRaisesRegex(ValueError, "missing or duplicated"):
                SYNC.verify_markdown(self.catalogue, changed)

    def test_default_gate_refuses_upstream_drift(self):
        with patch.object(SYNC, "verify_upstream_if_present", side_effect=ValueError("upstream changed")):
            with self.assertRaisesRegex(ValueError, "upstream changed"):
                SYNC.check()

    def test_write_preserves_handwritten_contract_and_runtime_layout(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in ["docs/contracts/sandbox-document-v1.md", "docs/testing/runtime-layout.md", ".gitignore"]:
                target = root/name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes((ROOT/name).read_bytes())
            catalogue = root/"docs/contracts/sandbox-document-v1.catalog.json"
            before, after = self.body.split(SYNC.BEGIN, 1)[0], self.body.split(SYNC.END, 1)[1]
            layout = (root/"docs/testing/runtime-layout.md").read_bytes()
            with patch.object(SYNC, "ROOT", root), patch.object(SYNC, "CATALOGUE", catalogue):
                SYNC.check(write=True, frozen_snapshot=True)
                SYNC.check(write=False, frozen_snapshot=True)
            body = (root/"docs/contracts/sandbox-document-v1.md").read_text()
            self.assertTrue(body.startswith(before) and body.endswith(after))
            self.assertEqual((root/"docs/testing/runtime-layout.md").read_bytes(), layout)
