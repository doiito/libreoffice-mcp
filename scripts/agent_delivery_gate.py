#!/usr/bin/env python3
"""Structural CI gate and fail-closed release gate for explicit user scope.

Structural success proves package/requirement consistency only. Release mode
executes all required workflow gates and refuses any planned/missing runtime.
"""
import argparse
import ast
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
REQUIREMENTS = {"USR-LO-PARALLEL", "USR-AGENT-EXAMPLE", "USR-AGENT-SKILL", "USR-AGENT-GATES", "USR-SANDBOX-FC"}
REQUIREMENTS |= {"USR-OFFLINE-INSTALL", "USR-OFFLINE-ARCH", "USR-BUILD-TOOLCHAIN"}
REQUIREMENTS |= {"DEPLOY-04"}
REQUIREMENTS |= {"USR-SANDBOX-LATEST", "USR-SANDBOX-RELEASE", "USR-SANDBOX-GITHUB", "USR-TEST-PERSIST", "USR-DOC-SYNC"}
REQUIREMENTS |= {"USR-DOCX-EDIT"}
REQUIREMENTS |= {"USR-WORD-SAMPLES"}
REQUIREMENTS |= {"USR-FILL-COPY","USR-RUSTFS"}
REQUIREMENTS |= {"USR-MUSL-MIMALLOC"}
REQUIREMENTS |= {"USR-SQL99"}
REQUIREMENTS |= {"F-10", "BLOCK-01"}
REQUIREMENTS |= {"F-11", "IMAGE-01", "SLA-3"}
REQUIREMENTS |= {"LIST-01"}
REQUIREMENTS |= {"DOC-EDIT-INLINE", "DOC-EDIT-BLOCKS"}
REQUIREMENTS |= {"F-06", "LLM-01", "LLM-02", "LLM-03", "LLM-04", "LLM-05", "LLM-06", "LLM-07", "LLM-08", "LLM-09", "TEST-06", "SEC-06", "OBS-03"}
GATES = {"parallel-config-unit", "skill-static", "agent-client-unit", "agent-mcp-e2e", "firecracker-lo-parallel"}
GATES |= {"parent-toolchain", "offline-x64-install", "aarch64-build-qemu", "aarch64-s3-qemu"}
GATES |= {"offline-cross-schema-restore"}
GATES |= {"workspace-sync"}
GATES |= {"sandbox-release-binding"}
GATES |= {"sandbox-github-source-binding"}
GATES |= {"sandbox-client-contract", "sandbox-client-multiarch"}
GATES |= {"native-docx-operations"}
GATES |= {"native-document-read"}
GATES |= {"word-samples"}
GATES |= {"word-samples-libreoffice"}
GATES |= {"word-samples-consumer"}
GATES |= {"native-document-lifecycle","rustfs-storage"}
GATES |= {"native-template-blocks"}
GATES |= {"native-template-images"}
GATES |= {"native-template-lists"}
GATES |= {"native-inline-edit", "native-block-edit"}
GATES |= {"llm-offline-quality", "llm-component-multiarch", "llm-suggestions-mcp"}
GATES |= {"musl-mimalloc"}
GATES |= {"llm-durable-budget"}
GATES |= {"llm-durable-runner"}
GATES |= {"llm-operator-config"}
GATES |= {"sql99-source", "sql99-engine-contract", "sql99-schema-contract", "database-backends"}
GATES |= {"io-activity-mcp"}
GATES |= {"mcp-inspector-stdio"}


def need(condition, message):
    if not condition:
        raise ValueError(message)


def skill_check(root=ROOT):
    directory = root / "skills/lomcp"
    text = (directory / "SKILL.md").read_text()
    match = re.match(r"\A---\n(.*?)\n---\n", text, re.S)
    need(match, "skill frontmatter missing")
    # This package deliberately uses the common plain name/description subset
    # of YAML, so its distributable gate needs no extra YAML dependency.
    fields = {}
    for line in match[1].splitlines():
        key, separator, value = line.partition(":")
        need(separator and key in {"name", "description"} and key not in fields, "unexpected/duplicate skill metadata")
        fields[key] = value.strip()
    need(fields.get("name") == "lomcp", "skill name mismatch")
    need(0 < len(fields.get("description", "")) <= 1024, "skill description missing/oversized")
    need("TODO" not in text and "[insert" not in text, "unfinished skill scaffold")
    contract = json.loads((root / "docs/contracts/agent-workflows.json").read_text())
    documents = [directory / "SKILL.md"]
    for document in documents:
        body = document.read_text()
        for target in re.findall(r"\[[^\]]*\]\(([^)]+)\)", body):
            need(":" not in target and not target.startswith("/"), "skill reference must be local/distributable")
            path = (document.parent / target.split("#", 1)[0]).resolve()
            need(path.is_relative_to(directory.resolve()) and path.is_file(), "skill reference missing or escapes package")
            if path not in documents:
                documents.append(path)
        for tool in re.findall(r"\b(lo_[a-z_]+)\b", body):
            if tool == "lo_bridge":
                continue
            need(tool in contract["tools"], "skill references unknown MCP tool")
    return contract


def check(root=ROOT, release=False):
    contract = skill_check(root)
    skill = (root / "skills/lomcp/SKILL.md").read_text()
    need('mode="legacy"' in skill and '75秒' in skill,
         "Agent Skill must document the current handshake and startup budget")
    example = ast.parse((root / "examples/agent_mcp.py").read_text())
    clients = [node for node in ast.walk(example)
               if isinstance(node, ast.Call) and isinstance(node.func, ast.Name)
               and node.func.id == "Client"]
    need(clients and all(
        any(keyword.arg == "mode" and isinstance(keyword.value, ast.Constant)
            and keyword.value.value == "legacy" for keyword in call.keywords)
        and any(keyword.arg == "read_timeout_seconds"
                and isinstance(keyword.value, ast.Constant)
                and type(keyword.value.value) in (int, float)
                and keyword.value.value >= 75 for keyword in call.keywords)
        for call in clients), "Agent example must bind the current MCP handshake and startup budget")
    ledger = json.loads((root / "docs/requirements/requirements.json").read_text())
    rows = {row["id"]: row for row in ledger["requirements"]}
    need(REQUIREMENTS <= rows.keys(), "explicit user requirements missing")
    data = json.loads((root / "docs/testing/agent-gates.json").read_text())
    need(data["schema_version"] == 1, "unsupported gate schema")
    gates = {gate["id"]: gate for gate in data["gates"]}
    need(len(gates) == len(data["gates"]) and GATES <= gates.keys(), "duplicate/missing required gates")
    release_binding = gates["sandbox-release-binding"]
    github_binding = gates["sandbox-github-source-binding"]
    need(github_binding["class"] == "github-source-parity"
         and github_binding["state"] == "active"
         and github_binding["command"] == ["python3", "scripts/check_sandbox_github_source.py"]
         and "USR-SANDBOX-GITHUB" in github_binding["requirements"]
         and "USR-SANDBOX-GITHUB" in release_binding["requirements"],
         "GitHub sandbox source parity gate must remain linked to the signed release")
    need(release_binding["class"] == "signed-release-derived-contract"
         and release_binding["state"] == "active"
         and release_binding["command"] == ["python3", "scripts/check_sandbox_release.py", "--check"]
         and "USR-SANDBOX-RELEASE" in release_binding["requirements"]
         and "USR-SANDBOX-RELEASE" in gates["firecracker-lo-parallel"]["requirements"],
         "signed sandbox release and real KVM gates must remain linked")
    arm = gates["aarch64-build-qemu"]
    offline = gates["offline-x64-install"]
    need(offline["class"] == "offline-install-schema-e2e"
         and offline["state"] == "active"
         and offline["command"] == ["python3", "scripts/offline_acceptance.py", "--arch", "x86_64", "--require-native"]
         and "USR-OFFLINE-INSTALL" in offline["requirements"],
         "offline x64 gate must test schema-compatible installation and rollback")
    restore = gates["offline-cross-schema-restore"]
    need(restore["class"] == "cross-schema-database-object-restore-e2e"
         and {"DEPLOY-04", "USR-OFFLINE-INSTALL"} <= set(restore["requirements"])
         and restore["command"] == ["python3", "scripts/offline_restore_acceptance.py",
                                    "--all-backends", "--all-object-stores"],
         "cross-schema restore must cover every database and object store")
    if restore["state"] == "active":
        need((root / "scripts/offline_restore_acceptance.py").is_file(),
             "active cross-schema restore gate must have an executable")
    need((root / "deploy/offline/metadata-schema.json").is_file()
         and (root / "docs/adr/0052-offline-schema-activation-guard.md").is_file(),
         "pinned offline metadata schema or guard decision missing")
    need(arm["class"] == "qemu-functional-e2e" and arm["command"] == ["python3", "scripts/arm_qemu_functional.py"], "ARM automatic gate must remain build and QEMU functional verification; physical installation is user-managed")
    arm_s3 = gates['aarch64-s3-qemu']
    need(arm_s3['class'] == 'qemu-s3-functional-e2e' and arm_s3['command'] == ['python3', 'scripts/arm_qemu_functional.py', '--s3-provider', 'all'], 'ARM S3 gate must execute both real backend QEMU workflows')
    blocks = gates['native-template-blocks']
    need(blocks['class'] == 'template-blocks-mcp-e2e' and blocks['command'] == ['python3', 'scripts/template_blocks_e2e.py'], 'template block gate must execute actual MCP expansion')
    images = gates['native-template-images']
    need(images['class'] == 'image-injection-mcp-e2e' and images['command'] == ['python3', 'scripts/image_injection_e2e.py'], 'image injection gate must execute actual MCP image generation')
    lists = gates['native-template-lists']
    need(lists['class'] == 'list-values-mcp-e2e' and lists['command'] == ['python3', 'scripts/template_lists_e2e.py'], 'list gate must execute actual MCP numbered list generation')
    inline = gates['native-inline-edit']
    need(inline['class'] == 'inline-edit-mcp-e2e' and inline['command'] == ['python3', 'scripts/inline_edit_e2e.py'], 'inline edit gate must execute actual MCP format and control editing')
    block_edit = gates['native-block-edit']
    need(block_edit['class'] == 'block-edit-mcp-e2e' and block_edit['command'] == ['python3', 'scripts/block_edit_e2e.py'], 'block edit gate must execute actual MCP structural editing')
    native_docx = gates['native-docx-operations']
    need(native_docx['class'] == 'native-docx-mcp-e2e' and native_docx['command'] == ['python3', 'scripts/document_operations_e2e.py', '--require-rich-content'], 'native DOCX aggregate must execute the rich real-MCP gate')
    need(native_docx['state'] == 'active', 'implemented native DOCX aggregate gate must remain active')
    for path in ('scripts/sdt_controls_e2e.py', 'examples/agent_document_edit.py',
                 'examples/agent-bookmark-block-edit.example.json',
                 'skills/lomcp/references/block-edit.md'):
        need((root / path).is_file(), 'native DOCX workflow asset missing: ' + path)
    libreoffice = gates['word-samples-libreoffice']
    need(libreoffice['class'] == 'offline-libreoffice-reference-consumer-e2e'
         and libreoffice['state'] == 'active'
         and libreoffice['command'] == ['python3', 'scripts/lo_consumer_e2e.py'],
         'real LibreOffice reference consumer gate must execute the current sample matrix')
    need((root / 'scripts/lo_consumer_e2e.py').is_file()
         and (root / 'docs/testing/evidence/b4-word-samples-libreoffice.json').is_file(),
         'LibreOffice sample consumer program/evidence missing')
    consumer = gates['word-samples-consumer']
    need(consumer['class'] == 'external-docx-consumer-acceptance' and consumer['command'] == ['python3', 'scripts/word_consumer_acceptance.py'], 'external DOCX consumer gate must validate the current sample manifest record')
    storage = gates['rustfs-storage']
    need(storage['class'] == 'real-rustfs-storage-mcp-e2e' and storage['command'] == ['python3', 'scripts/rustfs_storage_e2e.py', '--provider', 'all', '--with-faults'], 'RustFS storage gate must execute both real providers and the complete fault matrix')
    need(storage['state'] == 'active', 'verified RustFS/MinIO runtime gate must remain active')
    for path in ('docs/testing/evidence/b3-rustfs-minio-current.json',):
        need((root / path).is_file(), 'RustFS/MinIO acceptance evidence missing: ' + path)
    quality = gates['llm-offline-quality']
    need(quality['class'] == 'llm-offline-policy-eval' and quality['command'] == ['python3', 'scripts/llm_quality_gate.py'], 'LLM quality gate must execute the versioned 50-template check')
    component = gates['llm-component-multiarch']
    need(component['class'] == 'llm-component-qemu' and component['command'] == ['python3', 'scripts/verify_llm_component_arch.py'], 'LLM architecture gate must execute real target tests')
    workflow = gates['llm-suggestions-mcp']
    need(workflow['class'] == 'llm-production-mcp-e2e' and workflow['command'] == ['python3', 'scripts/llm_suggestions_e2e.py'], 'LLM production gate must execute durable MCP workflow')
    need(workflow['state'] == 'active', 'implemented durable LLM MCP workflow gate must remain active')
    for path in ('scripts/llm_suggestions_e2e.py', 'examples/agent_llm_suggestions.py',
                 'examples/agent-llm-request.example.json',
                 'skills/lomcp/references/llm-suggestions.md'):
        need((root / path).is_file(), 'durable LLM MCP workflow asset missing: ' + path)
    allocator = gates['musl-mimalloc']
    need(allocator['class'] == 'musl-allocator-runtime-perf' and allocator['command'] == ['python3','scripts/verify_musl_allocator.py'], 'musl allocator gate must execute real target probes and document workload comparison')
    budget = gates['llm-durable-budget']
    need(budget['class'] == 'llm-durable-budget-qemu' and budget['command'] == ['python3','scripts/verify_suggestion_budget_arch.py'], 'LLM durable budget gate must execute real SQLite, migrations and target tests')
    runner = gates['llm-durable-runner']
    need(runner['class'] == 'llm-durable-runner-qemu' and runner['command'] == ['python3','scripts/verify_suggestion_runner_arch.py'], 'LLM durable Runner gate must execute actual HTTP, SQLite and lifecycle target tests')
    operator = gates['llm-operator-config']
    need(operator['class'] == 'llm-operator-config-secret-boundary' and operator['command'] == ['python3','scripts/verify_llm_operator_config.py'], 'LLM operator configuration gate must verify strict parsing and pre-mutation secret resolution')
    activity = gates['io-activity-mcp']
    need(activity['class'] == 'io-activity-mcp-e2e' and activity['command'] == ['python3','scripts/io_activity_e2e.py'], 'IO activity gate must execute actual MCP under SQLite contention and full IO admission')
    inspector = gates['mcp-inspector-stdio']
    need(inspector['class'] == 'independent-stdio-mcp-interoperability'
         and inspector['state'] == 'active'
         and inspector['command'] == ['python3', 'scripts/mcp_inspector_stdio.py']
         and {'F-08', 'MCP-04', 'USR-AGENT-GATES'} <= set(inspector['requirements']),
         'independent Inspector stdio gate must remain active')
    need((root / 'tools/mcp-inspector/package-lock.json').is_file()
         and (root / 'docs/testing/evidence/b4-inspector-stdio.json').is_file(),
         'pinned Inspector toolchain or acceptance evidence missing')
    for identity, kind, script in [('sql99-source', 'sql99-source-ratchet', 'sql99_gate.py'), ('sql99-engine-contract', 'sql99-real-three-engine-contract', 'sql99_engine_contract.py'), ('sql99-schema-contract', 'sql99-real-three-engine-schema', 'sql99_schema_contract.py'), ('database-backends', 'database-three-backend-mcp-e2e', 'database_backends_e2e.py')]:
        gate = gates[identity]
        expected = ['python3', 'scripts/' + script]
        if identity == 'database-backends':
            expected.append('--require-complete')
        need(gate['class'] == kind and gate['command'] == expected, 'SQL99 gate must retain its source, real three-engine or full-backend execution contract: ' + identity)
        need('USR-SQL99' in gate['requirements'], 'SQL99 gate requirement mapping missing')
        if gate['state'] == 'active':
            need((root / 'scripts' / script).is_file(), 'active SQL99 executable missing: ' + identity)
            if identity == 'database-backends':
                need((root / 'docs/testing/evidence/b3-database-full-matrix.json').is_file(),
                     'active database matrix evidence missing')
    need(contract["sandbox_backend"] == "firecracker-linux", "required sandbox backend changed")
    need(contract["main_service_input_limit_bytes"] >= 50 * 1024 * 1024, "main service input requirement was reduced")
    for requirement in REQUIREMENTS:
        mapped = [gate for gate in gates.values() if requirement in gate["requirements"]]
        need(mapped, "user requirement has no gate")
        if rows[requirement]["status"] == "verified":
            need(all(gate["state"] == "active" for gate in mapped), "verified requirement still has unimplemented gates")
            if requirement == 'USR-SQL99':
                need((root / 'docs/testing/evidence/b3-sql99-zero-debt.json').is_file(),
                     'SQL99 zero-debt evidence missing')
    for gate in gates.values():
        need(gate["state"] in {"active", "planned"}, "invalid gate state")
        need(gate["requirements"] and set(gate["requirements"]) <= rows.keys(), "gate has unknown requirements")
        need(gate["command"] and all(isinstance(value, str) and value for value in gate["command"]), "invalid gate command")
    if release:
        pending = [gate["id"] for gate in gates.values() if gate["state"] != "active"]
        need(not pending, "release blocked by unimplemented runtime gates: " + ", ".join(pending))
        need("PROD-01" in rows, "release blocked by missing production requirement")
        incomplete = sorted(row["id"] for row in rows.values() if row["status"] != "verified")
        need(not incomplete,
             "release blocked by unverified requirements (" + str(len(incomplete)) + "): "
             + ", ".join(incomplete))
        for gate in gates.values():
            command = gate["command"]
            if command[0] == "python3":
                command = [sys.executable, *command[1:]]
            subprocess.run(command, cwd=root, check=True)
    return [gate["id"] for gate in gates.values() if gate["state"] != "active"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--skill-only", action="store_true")
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    try:
        if args.skill_only:
            skill_check()
            print("skill structure/references/target tool names: passed")
        else:
            pending = check(release=args.release)
            ledger = json.loads((ROOT / "docs/requirements/requirements.json").read_text())
            incomplete = sum(row["status"] != "verified" for row in ledger["requirements"])
            print("agent delivery structural gate: passed; runtime gates pending="
                  + ",".join(pending) + "; requirements pending=" + str(incomplete))
    except (ValueError, subprocess.CalledProcessError) as error:
        print("agent delivery gate failed: " + str(error), file=sys.stderr)
        raise SystemExit(1)
