"""Negative gates protect explicit user scope and release readiness."""
import importlib.util
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("agent_gate", ROOT / "scripts/agent_delivery_gate.py")
GATE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GATE)


class DeliveryGateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for relative in ["docs/requirements/requirements.json", "docs/contracts/agent-workflows.json",
                         "docs/testing/agent-gates.json",
                         "docs/testing/evidence/b3-rustfs-minio-current.json",
                         "docs/testing/evidence/b3-database-full-matrix.json",
                         "docs/testing/evidence/b4-word-samples-libreoffice.json",
                         "docs/testing/evidence/b4-inspector-stdio.json",
                         "deploy/offline/metadata-schema.json",
                         "docs/adr/0052-offline-schema-activation-guard.md",
                         "tools/mcp-inspector/package-lock.json"]:
            destination = self.root / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / relative, destination)
        shutil.copytree(ROOT / "skills", self.root / "skills")
        (self.root / 'scripts').mkdir()
        for script in ('sql99_gate.py', 'sql99_engine_contract.py', 'sql99_schema_contract.py',
                       'database_backends_e2e.py', 'lo_consumer_e2e.py',
                       'llm_suggestions_e2e.py', 'sdt_controls_e2e.py'):
            shutil.copyfile(ROOT / 'scripts' / script, self.root / 'scripts' / script)
        (self.root / 'examples').mkdir()
        for example in ('agent_mcp.py', 'agent_llm_suggestions.py', 'agent-llm-request.example.json',
                        'agent_document_edit.py', 'agent-bookmark-block-edit.example.json'):
            shutil.copyfile(ROOT / 'examples' / example, self.root / 'examples' / example)

    def change(self, relative, edit):
        path = self.root / relative
        data = json.loads(path.read_text())
        edit(data)
        path.write_text(json.dumps(data))

    def test_current_package_is_structurally_valid(self):
        self.assertIsInstance(GATE.check(self.root), list)

    def test_agent_connection_mode_and_startup_budget_cannot_drift(self):
        path = self.root / 'examples/agent_mcp.py'
        original = path.read_text()
        path.write_text(original.replace('mode="legacy"', 'mode="auto"'))
        with self.assertRaisesRegex(ValueError, 'Agent example must bind'):
            GATE.check(self.root)
        path.write_text(original.replace('read_timeout_seconds=75', 'read_timeout_seconds=30'))
        with self.assertRaisesRegex(ValueError, 'Agent example must bind'):
            GATE.check(self.root)

    def test_offline_schema_runtime_gate_cannot_be_downgraded(self):
        self.change('docs/testing/agent-gates.json', lambda d: next(
            gate for gate in d['gates'] if gate['id'] == 'offline-x64-install'
        ).update(command=['python3', 'scripts/traceability.py', '--check']))
        with self.assertRaisesRegex(ValueError, 'offline x64 gate'):
            GATE.check(self.root)

    def test_cross_schema_restore_remains_an_explicit_release_blocker(self):
        self.change('docs/testing/agent-gates.json', lambda d: d.update(
            gates=[g for g in d['gates'] if g['id'] != 'offline-cross-schema-restore']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT / 'docs/testing/agent-gates.json',
                        self.root / 'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda d: next(
            g for g in d['gates'] if g['id'] == 'offline-cross-schema-restore'
        ).update(state='active'))
        with self.assertRaisesRegex(ValueError, 'active cross-schema restore gate'):
            GATE.check(self.root)

    def test_sql99_requirement_and_three_gate_contracts_cannot_be_bypassed(self):
        self.change('docs/requirements/requirements.json', lambda d: d.update(requirements=[r for r in d['requirements'] if r['id'] != 'USR-SQL99']))
        with self.assertRaisesRegex(ValueError, 'requirements missing'):
            GATE.check(self.root)
        shutil.copyfile(ROOT / 'docs/requirements/requirements.json', self.root / 'docs/requirements/requirements.json')
        for identity in ('sql99-source', 'sql99-engine-contract', 'sql99-schema-contract', 'database-backends'):
            with self.subTest(gate=identity):
                shutil.copyfile(ROOT / 'docs/testing/agent-gates.json', self.root / 'docs/testing/agent-gates.json')
                self.change('docs/testing/agent-gates.json', lambda d: d.update(gates=[g for g in d['gates'] if g['id'] != identity]))
                with self.assertRaisesRegex(ValueError, 'required gates'):
                    GATE.check(self.root)
                shutil.copyfile(ROOT / 'docs/testing/agent-gates.json', self.root / 'docs/testing/agent-gates.json')
                self.change('docs/testing/agent-gates.json', lambda d: next(g for g in d['gates'] if g['id'] == identity).update(command=['python3', 'scripts/traceability.py', '--check']))
                with self.assertRaisesRegex(ValueError, 'SQL99 gate'):
                    GATE.check(self.root)

    def test_sql99_cannot_be_verified_while_legacy_debt_remains(self):
        self.change('docs/requirements/requirements.json', lambda d: next(r for r in d['requirements'] if r['id'] == 'USR-SQL99').update(status='verified'))
        with self.assertRaisesRegex(ValueError, 'SQL99 zero-debt evidence missing'):
            GATE.check(self.root)

    def test_database_release_cannot_run_only_the_scoped_checkpoint(self):
        self.change('docs/testing/agent-gates.json', lambda d: next(
            gate for gate in d['gates'] if gate['id'] == 'database-backends'
        ).update(command=['python3', 'scripts/database_backends_e2e.py']))
        with self.assertRaisesRegex(ValueError, 'SQL99 gate'):
            GATE.check(self.root)

    def test_io_activity_gate_cannot_be_removed_or_replaced_with_static_checks(self):
        self.change('docs/testing/agent-gates.json', lambda d: d.update(gates=[g for g in d['gates'] if g['id'] != 'io-activity-mcp']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT / 'docs/testing/agent-gates.json', self.root / 'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda d: next(g for g in d['gates'] if g['id'] == 'io-activity-mcp').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError, 'IO activity gate'):
            GATE.check(self.root)

    def test_independent_stdio_gate_cannot_be_removed_or_downgraded(self):
        self.change('docs/testing/agent-gates.json', lambda d: d.update(
            gates=[g for g in d['gates'] if g['id'] != 'mcp-inspector-stdio']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT / 'docs/testing/agent-gates.json',
                        self.root / 'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda d: next(
            g for g in d['gates'] if g['id'] == 'mcp-inspector-stdio'
        ).update(command=['python3', 'scripts/traceability.py', '--check']))
        with self.assertRaisesRegex(ValueError, 'Inspector stdio gate'):
            GATE.check(self.root)

    def test_explicit_user_requirement_cannot_be_removed(self):
        self.change("docs/requirements/requirements.json", lambda data: data.update(requirements=[r for r in data["requirements"] if r["id"] != "USR-LO-PARALLEL"]))
        with self.assertRaisesRegex(ValueError, "requirements missing"):
            GATE.check(self.root)

    def test_release_stops_before_any_command_when_runtime_gate_is_planned(self):
        self.change("docs/testing/agent-gates.json", lambda data: next(g for g in data["gates"] if g["id"] == "agent-mcp-e2e").update(state="planned"))
        self.change("docs/requirements/requirements.json", lambda data: [r.update(status="partial") for r in data["requirements"] if r["id"] in GATE.REQUIREMENTS])
        with patch.object(GATE.subprocess, "run", side_effect=AssertionError("must not execute partial release")):
            with self.assertRaisesRegex(ValueError, "release blocked"):
                GATE.check(self.root, release=True)

    def test_release_stops_before_any_command_when_requirements_are_incomplete(self):
        (self.root / 'scripts/offline_restore_acceptance.py').write_text('')
        self.change('docs/testing/agent-gates.json', lambda data: [
            gate.update(state='active') for gate in data['gates']
        ])
        with patch.object(GATE.subprocess, "run", side_effect=AssertionError("must not execute incomplete release")):
            with self.assertRaisesRegex(ValueError, "release blocked by unverified requirements"):
                GATE.check(self.root, release=True)

    def test_release_requires_production_requirement(self):
        (self.root / 'scripts/offline_restore_acceptance.py').write_text('')
        self.change('docs/testing/agent-gates.json', lambda data: [
            gate.update(state='active') for gate in data['gates']
        ])
        self.change('docs/requirements/requirements.json', lambda data: data.update(
            requirements=[row for row in data['requirements'] if row['id'] != 'PROD-01']
        ))
        with patch.object(GATE.subprocess, "run", side_effect=AssertionError("must not execute incomplete release")):
            with self.assertRaisesRegex(ValueError, "release blocked by missing production requirement"):
                GATE.check(self.root, release=True)

    def test_verified_claim_cannot_hide_unimplemented_gate(self):
        self.change("docs/testing/agent-gates.json", lambda data: next(g for g in data["gates"] if g["id"] == "agent-mcp-e2e").update(state="planned"))
        self.change("docs/requirements/requirements.json", lambda data: next(r for r in data["requirements"] if r["id"] == "USR-AGENT-EXAMPLE").update(status="verified"))
        with self.assertRaisesRegex(ValueError, "unimplemented gates"):
            GATE.check(self.root)

    def test_skill_reference_cannot_escape_distributable_package(self):
        path = self.root / "skills/lomcp/SKILL.md"
        path.write_text(path.read_text() + "\n[escape](../../outside.md)\n")
        with self.assertRaisesRegex(ValueError, "escapes package"):
            GATE.check(self.root)

    def test_backend_and_document_size_cannot_be_weakened(self):
        relative = "docs/contracts/agent-workflows.json"
        self.change(relative, lambda data: data.update(sandbox_backend="qemu"))
        with self.assertRaisesRegex(ValueError, "backend changed"):
            GATE.check(self.root)
        self.change(relative, lambda data: data.update(sandbox_backend="firecracker-linux", main_service_input_limit_bytes=512 * 1024))
        with self.assertRaisesRegex(ValueError, "was reduced"):
            GATE.check(self.root)

    def test_required_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json", lambda data: data.update(gates=[g for g in data["gates"] if g["id"] != "firecracker-lo-parallel"]))
        with self.assertRaisesRegex(ValueError, "required gates"):
            GATE.check(self.root)

    def test_musl_mimalloc_requirement_and_runtime_gate_cannot_be_bypassed(self):
        self.change('docs/requirements/requirements.json',lambda d:d.update(requirements=[r for r in d['requirements'] if r['id']!='USR-MUSL-MIMALLOC']))
        with self.assertRaisesRegex(ValueError,'requirements missing'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/requirements/requirements.json',self.root/'docs/requirements/requirements.json')
        self.change('docs/testing/agent-gates.json',lambda d:d.update(gates=[g for g in d['gates'] if g['id']!='musl-mimalloc']))
        with self.assertRaisesRegex(ValueError,'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json',self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json',lambda d:next(g for g in d['gates'] if g['id']=='musl-mimalloc').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError,'musl allocator gate'):
            GATE.check(self.root)

    def test_image_gate_cannot_be_deleted_or_replaced_by_a_static_check(self):
        self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != 'native-template-images']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == 'native-template-images').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError, 'image injection gate'):
            GATE.check(self.root)

    def test_list_gate_cannot_be_deleted_or_replaced_by_a_static_check(self):
        self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != 'native-template-lists']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == 'native-template-lists').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError, 'list gate'):
            GATE.check(self.root)

    def test_llm_quality_and_workflow_gates_cannot_be_removed_or_replaced_with_static_checks(self):
        for identity, message in [('llm-offline-quality','LLM quality gate'),('llm-component-multiarch','LLM architecture gate'),('llm-suggestions-mcp','LLM production gate'),('llm-durable-budget','LLM durable budget gate'),('llm-durable-runner','LLM durable Runner gate')]:
            shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
            self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != identity]))
            with self.assertRaisesRegex(ValueError, 'required gates'):
                GATE.check(self.root)
            shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
            self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == identity).update(command=['python3','scripts/traceability.py','--check']))
            with self.assertRaisesRegex(ValueError, message):
                GATE.check(self.root)

    def test_block_edit_gate_cannot_be_deleted_or_replaced_by_static_check(self):
        self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != 'native-block-edit']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == 'native-block-edit').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError, 'block edit gate'):
            GATE.check(self.root)

    def test_inline_edit_gate_cannot_be_deleted_or_replaced_by_a_static_check(self):
        self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != 'native-inline-edit']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == 'native-inline-edit').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError, 'inline edit gate'):
            GATE.check(self.root)

    def test_template_blocks_gate_cannot_be_deleted_or_replaced_with_static_check(self):
        self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != 'native-template-blocks']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == 'native-template-blocks').update(command=['python3','scripts/traceability.py','--check']))
        with self.assertRaisesRegex(ValueError, 'template block gate'):
            GATE.check(self.root)

    def test_offline_architecture_requirement_cannot_be_removed(self):
        self.change("docs/requirements/requirements.json", lambda data: data.update(requirements=[r for r in data["requirements"] if r["id"] != "USR-OFFLINE-ARCH"]))
        with self.assertRaisesRegex(ValueError, "requirements missing"):
            GATE.check(self.root)

    def test_aarch64_build_qemu_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json", lambda data: data.update(gates=[g for g in data["gates"] if g["id"] != "aarch64-build-qemu"]))
        with self.assertRaisesRegex(ValueError, "required gates"):
            GATE.check(self.root)

    def test_arm_gate_cannot_be_replaced_by_physical_installation(self):
        self.change("docs/testing/agent-gates.json", lambda data: next(g for g in data["gates"] if g["id"] == "aarch64-build-qemu").update(**{"class":"physical-install-e2e"}))
        with self.assertRaisesRegex(ValueError, "ARM automatic gate"):
            GATE.check(self.root)

    def test_arm_s3_gate_cannot_be_deleted_or_replaced_by_host_only_tests(self):
        self.change('docs/testing/agent-gates.json', lambda data: data.update(gates=[g for g in data['gates'] if g['id'] != 'aarch64-s3-qemu']))
        with self.assertRaisesRegex(ValueError, 'required gates'):
            GATE.check(self.root)
        shutil.copyfile(ROOT/'docs/testing/agent-gates.json', self.root/'docs/testing/agent-gates.json')
        self.change('docs/testing/agent-gates.json', lambda data: next(g for g in data['gates'] if g['id'] == 'aarch64-s3-qemu').update(command=['python3', 'scripts/agent_e2e.py']))
        with self.assertRaisesRegex(ValueError, 'ARM S3 gate'):
            GATE.check(self.root)

    def test_source_layout_document_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json", lambda data: data.update(gates=[g for g in data["gates"] if g["id"] != "workspace-sync"]))
        with self.assertRaisesRegex(ValueError, "required gates"):
            GATE.check(self.root)

    def test_document_sync_requirement_cannot_be_removed(self):
        self.change("docs/requirements/requirements.json", lambda data: data.update(requirements=[r for r in data["requirements"] if r["id"] != "USR-DOC-SYNC"]))
        with self.assertRaisesRegex(ValueError, "requirements missing"):
            GATE.check(self.root)

    def test_cross_language_client_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json", lambda data: data.update(gates=[g for g in data["gates"] if g["id"] != "sandbox-client-contract"]))
        with self.assertRaisesRegex(ValueError, "required gates"):
            GATE.check(self.root)

    def test_docx_creation_save_and_edit_requirement_cannot_be_removed(self):
        self.change("docs/requirements/requirements.json",lambda data:data.update(requirements=[r for r in data["requirements"] if r["id"]!="USR-DOCX-EDIT"]))
        with self.assertRaisesRegex(ValueError,"requirements missing"):
            GATE.check(self.root)

    def test_docx_operation_gate_cannot_be_deleted_or_claimed_verified_early(self):
        self.change("docs/testing/agent-gates.json",lambda data:next(g for g in data["gates"] if g["id"]=="native-docx-operations").update(state="planned"))
        with self.assertRaisesRegex(ValueError,"remain active"):
            GATE.check(self.root)
        self.change("docs/testing/agent-gates.json",lambda data:next(g for g in data["gates"] if g["id"]=="native-docx-operations").update(state="active"))
        self.change("docs/testing/agent-gates.json",lambda data:data.update(gates=[g for g in data["gates"] if g["id"]!="native-docx-operations"]))
        with self.assertRaisesRegex(ValueError,"required gates"):
            GATE.check(self.root)

    def test_native_document_read_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json",lambda data:data.update(gates=[g for g in data["gates"] if g["id"]!="native-document-read"]))
        with self.assertRaisesRegex(ValueError,"required gates"):
            GATE.check(self.root)

    def test_reference_template_requirement_and_gate_cannot_be_deleted(self):
        self.change("docs/requirements/requirements.json",lambda data:data.update(requirements=[r for r in data["requirements"] if r["id"]!="USR-WORD-SAMPLES"]))
        with self.assertRaisesRegex(ValueError,"requirements missing"):
            GATE.check(self.root)

    def test_reference_template_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json",lambda data:data.update(gates=[g for g in data["gates"] if g["id"]!="word-samples"]))
        with self.assertRaisesRegex(ValueError,"required gates"):
            GATE.check(self.root)

    def test_reference_consumer_gate_cannot_be_deleted(self):
        self.change("docs/testing/agent-gates.json",lambda data:data.update(gates=[g for g in data["gates"] if g["id"]!="word-samples-consumer"]))
        with self.assertRaisesRegex(ValueError,"required gates"):
            GATE.check(self.root)

    def test_libreoffice_consumer_gate_cannot_be_deleted_or_replaced(self):
        self.change("docs/testing/agent-gates.json",lambda data:data.update(gates=[g for g in data["gates"] if g["id"]!="word-samples-libreoffice"]))
        with self.assertRaisesRegex(ValueError,"required gates"):
            GATE.check(self.root)
        shutil.copyfile(ROOT / "docs/testing/agent-gates.json", self.root / "docs/testing/agent-gates.json")
        self.change("docs/testing/agent-gates.json",lambda data:next(g for g in data["gates"] if g["id"]=="word-samples-libreoffice").update(command=["python3","scripts/word_consumer_acceptance.py"]))
        with self.assertRaisesRegex(ValueError,"real LibreOffice"):
            GATE.check(self.root)

    def test_reference_compatibility_cannot_be_claimed_complete_before_rich_edits(self):
        self.change("docs/requirements/requirements.json",lambda data:next(r for r in data["requirements"] if r["id"]=="USR-WORD-SAMPLES").update(status="verified"))
        with self.assertRaisesRegex(ValueError,"unimplemented gates"):
            GATE.check(self.root)

    def test_shared_template_and_rustfs_requirements_cannot_be_removed(self):
        path=self.root/"docs/requirements/requirements.json"
        original=path.read_text()
        for requirement in ["USR-FILL-COPY","USR-RUSTFS"]:
            with self.subTest(requirement=requirement):
                path.write_text(original)
                self.change("docs/requirements/requirements.json",lambda data:data.update(requirements=[r for r in data["requirements"] if r["id"]!=requirement]))
                with self.assertRaisesRegex(ValueError,"requirements missing"):
                    GATE.check(self.root)

    def test_document_lifecycle_and_real_rustfs_gates_cannot_be_deleted(self):
        path=self.root/"docs/testing/agent-gates.json"
        original=path.read_text()
        for gate in ["native-document-lifecycle","rustfs-storage"]:
            with self.subTest(gate=gate):
                path.write_text(original)
                self.change("docs/testing/agent-gates.json",lambda data:data.update(gates=[g for g in data["gates"] if g["id"]!=gate]))
                with self.assertRaisesRegex(ValueError,"required gates"):
                    GATE.check(self.root)

    def test_verified_rustfs_cannot_regress_to_a_planned_gate(self):
        self.change("docs/testing/agent-gates.json",lambda data:next(g for g in data["gates"] if g["id"]=="rustfs-storage").update(state="planned",planned_reason="test regression"))
        with self.assertRaisesRegex(ValueError,"must remain active"):
            GATE.check(self.root)


if __name__ == "__main__":
    unittest.main()
