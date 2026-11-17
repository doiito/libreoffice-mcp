"""Impact routing must not skip affected gates or repeat unrelated runtimes."""
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("ci_scope", Path(__file__).resolve().parents[1]/"scripts/ci_scope.py")
SCOPE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SCOPE)


class ScopeTests(unittest.TestCase):
    def test_sandbox_overlay_and_verifier_only_select_sandbox(self):
        self.assertEqual(SCOPE.classify(["integration/osv-sandbox/document-channel.patch", "scripts/refresh_sandbox_overlay.py", "scripts/verify_sandbox_overlay.py", "docs/adr/0013-sandbox-document-channel.md"]), {"core":False, "agent":False, "sandbox":True})

    def test_rust_and_unknown_changes_remain_conservative(self):
        for path in ["crates/mcp-server/src/lib.rs", "Cargo.lock", "new-runtime/input.bin"]:
            self.assertEqual(SCOPE.classify([path]), {"core":True, "agent":True, "sandbox":False})

    def test_skill_only_selects_agent_and_contract_selects_core(self):
        self.assertEqual(SCOPE.classify(["skills/lomcp/SKILL.md"]), {"core":False, "agent":True, "sandbox":False})
        self.assertTrue(SCOPE.classify(["docs/contracts/sandbox-document-v1.md"])["core"])

    def test_mixed_changes_keep_both_runtime_suites(self):
        result = SCOPE.classify(["crates/lo-bridge/src/lib.rs", "integration/osv-sandbox/document-channel.patch"])
        self.assertTrue(all(result.values()))

    def test_rust_document_provider_also_requires_live_go_contract(self):
        result=SCOPE.classify(["crates/lo-bridge/src/document/client.rs"])
        self.assertTrue(all(result.values()))


if __name__ == "__main__":
    unittest.main()
