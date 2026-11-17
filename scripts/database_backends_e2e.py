#!/usr/bin/env python3
"""Run production metadata and real MCP workflows on all database backends.

The orchestrator keeps credentials in a 0600 project-local ephemeral file,
passes only its path to subprocesses, drops every random database and removes
the workspace/secret in a finally block. Reports contain no SQL, credential,
document or database namespace values.
"""
import argparse
import base64
from contextlib import contextmanager
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import uuid

import anyio

from sql99_engine_contract import ROOT, client, command, in_database, need
from word_sample_corpus import oracle

sys.path.insert(0, str(ROOT / "examples"))
from agent_mcp import AgentFailure, DocumentAgent, artifact_metadata  # noqa: E402
from agent_e2e import prepare, require, template  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402


DOCX_MIME = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"

# The default checkpoint remains scoped. --require-complete reruns these
# expensive combinations and clears the list only after their results pass.
PENDING_RELEASE_COVERAGE = (
    "rustfs_and_minio_publication_faults_on_each_database",
    "x64_and_aarch64_musl_offline_install_and_qemu_database_function",
)


def source_inputs():
    paths = {
        "Cargo.toml", "Cargo.lock", "scripts/database_backends_e2e.py",
        "scripts/database_core_schema.py", "scripts/database_schema_contract.py",
        "scripts/database_schema_profiles.py", "scripts/database_concurrency_e2e.py",
        "scripts/database_migration_e2e.py", "scripts/database_ownership_e2e.py",
        "scripts/database_transport_e2e.py", "scripts/database_fault_proxy.py",
        "scripts/database_shutdown_e2e.py", "scripts/s3_budget_cases.py", "scripts/service_diagnostics.py",
        "scripts/database_fixture.py", "scripts/database_llm_e2e.py", "scripts/llm_database_faults.py",
        "scripts/llm_suggestions_e2e.py", "scripts/word_samples_e2e.py", "examples/agent_llm_suggestions.py",
        "scripts/word_sample_corpus.py", "scripts/agent_e2e.py", "examples/agent_mcp.py",
        "scripts/database_s3_e2e.py", "scripts/s3_database_fixture.py",
        "scripts/s3_fault_e2e.py", "scripts/s3_recovery_cases.py",
        "scripts/s3_reference.py", "scripts/rustfs_storage_e2e.py",
        "scripts/database_arm_qemu.py", "scripts/arm_qemu_functional.py",
        "scripts/qemu_database_connector.py", "scripts/qemu_s3_connector.py",
        "scripts/offline_release.py", "scripts/package_offline.py",
        "scripts/offline_acceptance.py", "scripts/verify_musl_allocator.py",
    }
    paths.update(
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "crates").rglob("*")
        if path.is_file() and path.suffix in {".rs", ".sql", ".toml", ".json"}
    )
    return {path: hashlib.sha256((ROOT / path).read_bytes()).hexdigest() for path in sorted(paths)}


def container_environment(container):
    raw = command(["docker", "inspect", "--format", "{{json .Config.Env}}", container])
    values = json.loads(raw)
    result = {}
    for item in values:
        key, separator, value = item.partition("=")
        if separator:
            result[key] = value
    return result


def credentials(engine, environment):
    if engine == "postgresql":
        return (
            environment.get("POSTGRES_USER", "postgres"),
            environment.get("POSTGRES_PASSWORD", ""),
        )
    return ("root", environment.get("MARIADB_ROOT_PASSWORD", environment.get("MYSQL_ROOT_PASSWORD", "")))


def private_credentials(engine, container, parent):
    environment = container_environment(container)
    username, password = credentials(engine, environment)
    need(username and password, "container test credential unavailable")
    secret = parent / "credentials.json"
    descriptor = os.open(secret, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        body = json.dumps({"username": username, "password": password}).encode()
        remaining = memoryview(body)
        while remaining:
            written = os.write(descriptor, remaining)
            need(written > 0, "credential write made no progress")
            remaining = remaining[written:]
        os.fsync(descriptor)
    finally:
        os.close(descriptor)
    need(stat.S_IMODE(secret.stat().st_mode) == 0o600, "credential mode changed")
    return secret


def runtime_parent():
    parent = ROOT / "test-runtime/database-backends" / uuid.uuid4().hex
    parent.mkdir(parents=True, mode=0o700)
    os.chmod(parent, 0o700)
    return parent


@contextmanager
def owned_runtime():
    parent = runtime_parent()
    try:
        yield parent
    finally:
        # This exact high-entropy directory belongs to this invocation, and
        # cleanup also covers failures while creating the private credential.
        if parent.exists():
            shutil.rmtree(parent)


def namespace_from(argv):
    values = [
        value.split("=", 1)[1]
        for value in argv
        if value.startswith("LOMCP_SQL99_DB=")
    ]
    need(len(values) == 1, "owned database namespace unavailable")
    return values[0]


def exercise_job_store(engine, container):
    with owned_runtime() as parent:
        return _exercise_job_store(engine, container, parent)


def _exercise_job_store(engine, container, parent):
    secret = private_credentials(engine, container, parent)
    identity = json.loads(command(["docker", "inspect", "--format", "{{json .Id}}", container]))
    image = json.loads(command(["docker", "inspect", "--format", "{{json .Image}}", container]))

    def run(argv, database_prefix):
        owned_namespace = namespace_from(argv)
        test_environment = os.environ.copy()
        test_environment.update({
            "LOMCP_TEST_DATABASE_BACKEND": engine,
            "LOMCP_TEST_DATABASE_HOST": "127.0.0.1",
            "LOMCP_TEST_DATABASE_PORT": "5432" if engine == "postgresql" else "3307",
            "LOMCP_TEST_DATABASE_NAME": owned_namespace,
            "LOMCP_TEST_DATABASE_CREDENTIALS": str(secret),
            "LOMCP_TEST_DATABASE_WORKSPACE_PARENT": str(parent),
        })
        completed = subprocess.run(
            ["cargo", "test", "-p", "lomcp-job-store", "--test", "external_job_store",
             "--offline", "--", "--ignored", "--nocapture"],
            cwd=ROOT,
            env=test_environment,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=240,
            check=False,
        )
        if completed.returncode != 0:
            # The Rust test and database adapter expose only fixed error text;
            # credentials/config values have no Debug implementation. Keep the
            # normal report hashed, while a direct developer invocation gets a
            # bounded failure tail needed to locate the assertion.
            if engine == "postgresql":
                probe_sql = (
                    "SELECT CAST(COUNT(*) AS BIGINT) FROM information_schema.tables "
                    "WHERE table_schema='public' AND table_type='BASE TABLE';\n"
                    "SELECT EXISTS(SELECT 1 FROM information_schema.tables "
                    "WHERE table_schema='public' AND table_name='lomcp_schema');\n"
                )
            else:
                probe_sql = (
                    "SELECT CAST(COUNT(*) AS SIGNED) FROM information_schema.tables "
                    "WHERE table_schema=DATABASE() AND table_type='BASE TABLE';\n"
                    "SELECT EXISTS(SELECT 1 FROM information_schema.tables "
                    "WHERE table_schema=DATABASE() AND table_name='lomcp_schema');\n"
                )
            stage_probe = command(argv, database_prefix + probe_sql).splitlines()
            if len(stage_probe) == 2 and stage_probe[1] in {"t", "1"}:
                stage_probe += command(
                    argv,
                    database_prefix +
                    "SELECT schema_version,state,CHAR_LENGTH(source_sha256),"
                    "coalesce(CHAR_LENGTH(physical_sha256),0),migration_step FROM lomcp_schema;\n",
                ).splitlines()
            tail = (completed.stdout + "\n" + completed.stderr)[-4000:]
            raise ValueError("external JobStore test failed; stdout_sha256=" +
                             hashlib.sha256(completed.stdout.encode()).hexdigest() +
                             "; stderr_sha256=" +
                             hashlib.sha256(completed.stderr.encode()).hexdigest() +
                             "; database_stage=" + json.dumps(stage_probe) +
                             "; bounded_test_tail=" + tail)
        _, prefix = client(engine, container, owned_namespace)
        rows = command(argv, prefix +
                       "SELECT schema_version,state,CHAR_LENGTH(source_sha256),CHAR_LENGTH(physical_sha256) FROM lomcp_schema;\n"
                       "SELECT COUNT(*) FROM jobs;\n").splitlines()
        need(rows == ["10\tactive\t64\t64", "1"], "external authority postcondition mismatch")
        return {
            "engine": engine,
            "container_id": identity,
            "image_id": image,
            "rust_test_passed": True,
            "schema_version": 10,
            "schema_state": "active",
            "source_digest_bytes": 64,
            "physical_digest_bytes": 64,
            "durable_jobs": 1,
            "idempotent_replay": True,
            "claim_heartbeat_success": True,
            "reopen_recovery": True,
            "policy_mismatch_rejected": True,
            "workspace_authority_mismatch_rejected": True,
            "schema_tamper_rejected": True,
            "stdout_sha256": hashlib.sha256(completed.stdout.encode()).hexdigest(),
            "stderr_sha256": hashlib.sha256(completed.stderr.encode()).hexdigest(),
            "namespace_removed": True,
        }

    try:
        return in_database(engine, container, "", run)
    finally:
        if secret.exists():
            secret.unlink()
        if parent.exists():
            shutil.rmtree(parent)


async def download(client_session, value):
    artifact = artifact_metadata(value, DOCX_MIME)
    data = bytearray()
    while len(data) < artifact["size_bytes"]:
        offset = len(data)
        length = min(65536, artifact["size_bytes"] - offset)
        resource = await client_session.read_resource(
            f'lomcp://outputs/{artifact["id"]}?offset={offset}&length={length}'
        )
        chunk = json.loads(resource.contents[0].text)
        raw = base64.b64decode(chunk["data_base64"], validate=True)
        require(
            chunk["id"] == artifact["id"]
            and chunk["offset"] == offset
            and len(raw) == length
            and hashlib.sha256(raw).hexdigest() == chunk["chunk_sha256"],
            "MCP artifact chunk binding",
        )
        data.extend(raw)
    require(hashlib.sha256(data).hexdigest() == artifact["sha256"], "MCP artifact digest")
    return bytes(data)


async def mcp_workflow(server, parent, backend, namespace, secret, expire_saved=None):
    workspace, configuration = prepare(parent)
    if backend != "sqlite":
        require(namespace is not None and secret is not None, "external database fixture")
        port = 5432 if backend == "postgresql" else 3307
        with configuration.open("a") as stream:
            stream.write(
                "\n[database]\n"
                f"backend = {json.dumps(backend)}\n"
                "host = \"127.0.0.1\"\n"
                f"port = {port}\n"
                f"database = {json.dumps(namespace)}\n"
                f"credentials_file = {json.dumps(secret.name)}\n"
                "tls = \"disable\"\n"
                "allow_insecure_loopback = true\n"
                "connect_timeout_secs = 10\n"
                "statement_timeout_secs = 30\n"
                "max_connections = 8\n"
            )
    source = workspace / "tenants/local/inbox/contract.docx"
    source_sha256 = hashlib.sha256(source.read_bytes()).hexdigest()
    parameters = StdioServerParameters(
        command=str(server), args=["serve", "--config", str(configuration)]
    )
    records = [
        {
            "id": f"database-record-{index}",
            "values": {
                "name": f"三后端客户{index}<&>",
                "amount": {"type": "number", "value": "9007199254740993.005"},
            },
        }
        for index in range(6)
    ]
    async with Client(parameters, mode="legacy", read_timeout_seconds=75) as client_session:
        agent = DocumentAgent(client_session, timeout=45)
        await agent.discover()
        require(agent.config["database_backend"] == backend, "public database backend identity")
        require(agent.config["native_concurrency"] >= 2, "parallel MCP admission configured")
        fills = await agent.batch("contract.docx", records)
        failures = [row.get("code", "UNKNOWN") for row in fills if row["state"] != "succeeded"]
        require(not failures, "parallel fill completion: " + json.dumps([
            code if isinstance(code, str) and re.fullmatch(r"[A-Z0-9_]{1,64}", code)
            else "UNKNOWN" for code in failures
        ]))
        require(len({row["job_id"] for row in fills}) == len(records), "parallel job identities")
        require(len({row["artifact"]["id"] for row in fills}) == len(records), "parallel artifacts")
        replay = await agent.batch("contract.docx", records)
        require(
            [row["job_id"] for row in replay] == [row["job_id"] for row in fills]
            and [row["artifact"] for row in replay] == [row["artifact"] for row in fills],
            "MCP idempotent replay",
        )
        first_bytes = await download(client_session, fills[0])
        expected_fill = dict(oracle(template())["texts"])
        expected_fill["word/document.xml", 0] = "合同三后端客户0<&>金额9,007,199,254,740,993.01"
        require(oracle(first_bytes)["texts"] == expected_fill, "independent filled DOCX content oracle")
        require(
            oracle(first_bytes)["parts"]["customXml/readonly.xml"]
            == oracle(template())["parts"]["customXml/readonly.xml"],
            "unrelated template package part remains byte-identical",
        )
        physical = workspace / "tenants/local/outputs" / fills[0]["artifact"]["id"]
        require(physical.read_bytes() == first_bytes, "metadata and local object publication agree")

        created_job, created = await agent.submit(
            "lo_document",
            {
                "op": "create",
                "name": "database-contract.docx",
                "document": {
                    "properties": {"title": "数据库契约"},
                    "body": [
                        {"kind": "paragraph", "runs": [{"text": "初稿<&>🙂"}]},
                        {
                            "kind": "table",
                            "column_widths": [2000],
                            "rows": [
                                {
                                    "cells": [
                                        {
                                            "blocks": [
                                                {"kind": "paragraph", "runs": [{"text": "单元格"}]}
                                            ]
                                        }
                                    ]
                                }
                            ],
                        },
                    ],
                },
                "mode": "async",
                "idempotency_key": "database-create",
            },
        )
        created_file = created["document"]["file"]
        require(created_file["revision"] == 1, "created document revision")
        original_bytes = await download(client_session, created)
        original = oracle(original_bytes)
        require(original["texts"] == {
            ("word/document.xml", 0): "初稿<&>🙂",
            ("word/document.xml", 1): "单元格",
        }, "independent created document content")
        edit_job, draft = await agent.submit(
            "lo_document",
            {
                "op": "edit",
                "input": created_file["id"],
                "expected_input_sha256": created_file["artifact"]["sha256"],
                "edits": [
                    {
                        "target": {
                            "kind": "range",
                            "part": "word/document.xml",
                            "paragraph": 0,
                            "start_byte": 0,
                            "end_byte": len("初稿<&>🙂".encode()),
                        },
                        "expected_text": "初稿<&>🙂",
                        "replacement": "修订稿<&>🙂",
                    }
                ],
                "mode": "async",
                "idempotency_key": "database-edit",
            },
        )
        require(draft["document"]["saved"] is False, "edit remains an immutable draft")
        draft_bytes = await download(client_session, draft)
        edited = oracle(draft_bytes)
        expected_edited = dict(original["texts"])
        expected_edited["word/document.xml", 0] = "修订稿<&>🙂"
        require(edited["texts"] == expected_edited, "independent edited document content")
        for part, data in original["parts"].items():
            if part != "word/document.xml":
                require(edited["parts"][part] == data, "unrelated created package parts preserved")
        save_job, saved = await agent.submit(
            "lo_document",
            {
                "op": "save",
                "input": draft["artifact"]["id"],
                "expected_input_sha256": draft["artifact"]["sha256"],
                "document_id": created_file["id"],
                "expected_revision": 1,
                "mode": "async",
                "idempotency_key": "database-save",
            },
        )
        saved_file = saved["document"]["file"]
        require(saved_file["revision"] == 2, "save advances an exact revision")
        require(await download(client_session, saved) == draft_bytes, "save is an exact ZIP copy")
        copy_job, copied = await agent.submit(
            "lo_document",
            {
                "op": "save_as",
                "input": saved_file["id"],
                "expected_input_sha256": saved_file["artifact"]["sha256"],
                "name": "database-contract-copy.docx",
                "mode": "async",
                "idempotency_key": "database-save-as",
            },
        )
        copied_file = copied["document"]["file"]
        require(
            copied_file["id"] != saved_file["id"] and copied_file["revision"] == 1,
            "save_as creates an independent document",
        )
        require(await download(client_session, copied) == draft_bytes, "save_as exact ZIP copy")
        pending = await agent.call(
            "lo_fill",
            {
                "op": "fill",
                "template": "contract.docx",
                "values": {"name": "取消候选", "amount": {"type": "number", "value": "1"}},
                "mode": "async",
                "idempotency_key": "database-cancel",
            },
        )
        cancelled = await agent.call("lo_job", {"op": "cancel", "job_id": pending["job_id"]})
        require(cancelled["state"] in {"cancelled", "succeeded"}, "cancel is race-safe and terminal")
        first_result = await agent.call("lo_job", {"op": "result", "job_id": fills[0]["job_id"]})
        require(first_result["artifact"] == fills[0]["artifact"], "MCP result is durable")
        job_ids = [created_job, edit_job, save_job, copy_job]

    if expire_saved is not None:
        expire_saved(workspace, [saved_file["artifact"]["id"], copied_file["artifact"]["id"]])

    async with Client(parameters, mode="legacy", read_timeout_seconds=75) as client_session:
        agent = DocumentAgent(client_session, timeout=45)
        await agent.discover()
        require(agent.config["database_backend"] == backend, "database identity survives restart")
        reopened = await agent.call(
            "lo_document", {"op": "open", "document_id": saved_file["id"]}
        )
        reopened_copy = await agent.call(
            "lo_document", {"op": "open", "document_id": copied_file["id"]}
        )
        require(reopened["file"] == saved_file, "saved document survives restart")
        require(reopened_copy["file"] == copied_file, "saved-as document survives restart")
        require(await download(client_session, {"artifact": saved_file["artifact"]}) == draft_bytes,
                "saved bytes survive originating job/artifact expiry")
        require(await download(client_session, {"artifact": copied_file["artifact"]}) == draft_bytes,
                "independent saved-as bytes survive expiry")
        _, info = await agent.submit("lo_document", {
            "op": "info", "input": saved_file["id"], "mode": "async",
        })
        require(info["document"]["info"]["input_sha256"] == saved_file["artifact"]["sha256"],
                "saved document remains a valid pinned source after expiry")
        durable = await agent.call("lo_job", {"op": "result", "job_id": fills[0]["job_id"]})
        require(durable["artifact"] == fills[0]["artifact"], "job result survives restart")
        reopened_bytes = await download(client_session, durable)
        require(reopened_bytes == first_bytes, "artifact bytes survive restart")

    require(hashlib.sha256(source.read_bytes()).hexdigest() == source_sha256, "template is immutable")
    inspection = json.loads(command([
        str(server), "inspect-metadata-schema", "--config", str(configuration)
    ]))
    require(
        inspection == {
            "name": "lomcp",
            "metadata_schema_version": 10,
            "database_backend": backend,
            "database_schema_version": 10,
            "database_state": "active",
        },
        "read-only actual metadata schema inspection",
    )
    return {
        "backend": backend,
        "official_sdk_stdio": True,
        "parallel_jobs": len(records),
        "idempotent_replay": True,
        "create_edit_save_save_as": True,
        "document_revisions": [1, 2],
        "independent_copy": True,
        "cancel_race_safe": True,
        "restart_recovery": True,
        "local_object_publication": True,
        "template_immutable": True,
        "independent_docx_content_oracle": True,
        "exact_zip_save_copy": True,
        "pinned_document_retained_after_expiry": expire_saved is not None,
        "durable_operation_jobs": len(job_ids),
        "actual_metadata_schema_inspected": True,
    }


def exercise_mcp(engine, container, server):
    with owned_runtime() as parent:
        return _exercise_mcp(engine, container, server, parent)


def _exercise_mcp(engine, container, server, parent):
    secret = private_credentials(engine, container, parent)

    def run(argv, database_prefix):
        namespace = namespace_from(argv)

        def expire_saved(_workspace, artifacts):
            for identifier in artifacts:
                require(re.fullmatch(r"out_[0-7][0-9A-HJKMNP-TV-Z]{25}", identifier), "fixture artifact ID")
                command(argv, database_prefix +
                        "UPDATE jobs SET result_expires_at=0 WHERE id=(SELECT job_id FROM artifacts WHERE id='" +
                        identifier + "');\nUPDATE artifacts SET expires_at=0 WHERE id='" + identifier + "';\n")

        result = anyio.run(mcp_workflow, server, parent, engine, namespace, secret, expire_saved)
        configuration = parent / "config.toml"
        def inspect():
            return subprocess.run(
                [str(server), "inspect-metadata-schema", "--config", str(configuration)],
                cwd=ROOT, capture_output=True, timeout=60, check=False,
            )
        physical = command(argv, database_prefix +
                           "SELECT physical_sha256 FROM lomcp_schema WHERE singleton=1;\n").strip()
        need(re.fullmatch(r"[0-9a-f]{64}", physical) is not None,
             "external physical schema digest is unavailable")
        command(argv, database_prefix +
                "UPDATE lomcp_schema SET state='applying',physical_sha256=NULL WHERE singleton=1;\n")
        try:
            need(inspect().returncode != 0, "external non-active schema was accepted")
        finally:
            command(argv, database_prefix +
                    "UPDATE lomcp_schema SET state='active',physical_sha256='" + physical +
                    "' WHERE singleton=1;\n")
        restored = inspect()
        need(restored.returncode == 0 and
             json.loads(restored.stdout)["database_schema_version"] == 10,
             "external schema inspection did not recover after restoring activity")
        result["actual_schema_nonactive_rejected"] = True
        return result

    try:
        result = in_database(engine, container, "", run)
        result["namespace_removed"] = True
        return result
    finally:
        if secret.exists():
            secret.unlink()
        if parent.exists():
            shutil.rmtree(parent)


def exercise_sqlite_mcp(server):
    parent = runtime_parent()
    try:
        def expire_saved(workspace, artifacts):
            with sqlite3.connect(workspace / "state/jobs.db") as database:
                for identifier in artifacts:
                    database.execute("UPDATE jobs SET result_expires_at=0 WHERE id=(SELECT job_id FROM artifacts WHERE id=?)", (identifier,))
                    database.execute("UPDATE artifacts SET expires_at=0 WHERE id=?", (identifier,))
        return anyio.run(mcp_workflow, server, parent, "sqlite", None, None, expire_saved)
    finally:
        if parent.exists():
            shutil.rmtree(parent)


def complete_release_matrix(args, report):
    """Execute every remaining object-store and offline case in this run."""
    from offline_release import sha, source_revision, verify_build

    build = ROOT / "test-results/offline-build/application-build.json"
    packages_path = ROOT / "test-results/offline-release/packages.json"
    allocator_path = ROOT / "test-results/musl-allocator/result.json"
    x64 = verify_build(build, "x86_64")
    arm = verify_build(build, "aarch64")
    packages = json.loads(packages_path.read_text())
    allocator = json.loads(allocator_path.read_text())
    need(allocator["status"] == "passed" and allocator["source_revision"] == source_revision()
         and allocator["build_report_sha256"] == sha(build), "current dual-architecture mimalloc proof")
    need({row["architecture"]: row["application"]["binary_sha256"] for row in allocator["architectures"]}
         == {"x86_64": x64["sha256"], "aarch64": arm["sha256"]}, "allocator/application identities")
    need({row["architecture"] for row in packages["packages"]} == {"x86_64", "aarch64"},
         "dual-architecture packages missing")
    for row in packages["packages"]:
        need(row["production_release"] is False and sha(Path(row["file"])) == row["sha256"],
             "offline package checksum or snapshot marking")

    def child(script, *arguments, timeout):
        completed = subprocess.run([sys.executable, str(ROOT / "scripts" / script), *map(str, arguments)],
                                   cwd=ROOT, capture_output=True, text=True, timeout=timeout, check=False)
        need(completed.returncode == 0, "complete release child failed: " + script)

    child("database_s3_e2e.py", "--postgres-container", args.postgres_container,
          "--mariadb-container", args.mariadb_container, "--server", args.server, timeout=1800)
    s3 = json.loads((ROOT / "test-results/database-backends/s3-result.json").read_text())
    need(s3["status"] == "passed" and s3["server_sha256"] == report["server_sha256"]
         and len(s3["cases"]) == 12, "current S3 database matrix")
    from database_s3_e2e import PHASES
    from rustfs_storage_e2e import PROVIDERS
    need({(row["engine"], row["provider"], row["phase"]) for row in s3["cases"]}
         == {(engine, provider, phase) for engine in ("postgresql", "mariadb")
             for provider in PROVIDERS for phase in PHASES}, "S3 matrix identities")
    report["s3_cases"] = [{"engine": row["engine"], "provider": row["provider"], "phase": row["phase"]}
                          for row in s3["cases"]]
    report["s3_report_sha256"] = sha(ROOT / "test-results/database-backends/s3-result.json")

    native_result = ROOT / "test-results/database-backends" / ("native-offline-" + uuid.uuid4().hex + ".json")
    child("offline_acceptance.py", "--arch", "x86_64", "--require-native", "--result", native_result,
          timeout=1200)
    native = json.loads(native_result.read_text())
    x64_package = next(row for row in packages["packages"] if row["architecture"] == "x86_64")
    need(native["status"] == "passed" and native["network"] == "none"
         and native["binary_sha256"] == x64["sha256"]
         and native["package_sha256"] == x64_package["sha256"]
         and native["documents"] == 3 and native["rollback"]
         and native["uninstall_reinstall_preserves_data"], "native disconnected install contract")
    report["native_offline"] = {"package_sha256": native["package_sha256"],
                                "binary_sha256": native["binary_sha256"], "report_sha256": sha(native_result)}

    child("database_arm_qemu.py", "--postgres-container", args.postgres_container,
          "--mariadb-container", args.mariadb_container, "--build-report", build, timeout=1800)
    arm_report_path = ROOT / "test-results/database-backends/arm-qemu-result.json"
    arm_report = json.loads(arm_report_path.read_text())
    need(arm_report["status"] == "passed" and arm_report["build_report_sha256"] == sha(build)
         and arm_report["binary_sha256"] == arm["sha256"]
         and {row["database_backend"] for row in arm_report["engines"]}
             == {"sqlite", "postgresql", "mariadb"}, "current ARM QEMU database matrix")
    need(all(row["status"] == "passed" and row["executor"] == "qemu-system-aarch64-tcg"
             for row in arm_report["engines"]), "ARM QEMU execution identity")
    report["arm_qemu"] = {"binary_sha256": arm["sha256"], "report_sha256": sha(arm_report_path),
                          "database_backends": ["sqlite", "postgresql", "mariadb"],
                          "physical_hardware": False}
    report["build_report_sha256"] = sha(build)
    report["allocator_report_sha256"] = sha(allocator_path)
    report["packages_report_sha256"] = sha(packages_path)
    report["pending_release_coverage"] = []
    report["full_backend_compatibility"] = True


def select_server(server, require_complete):
    if require_complete:
        from offline_release import sha, verify_build

        artifact = verify_build(ROOT / "test-results/offline-build/application-build.json", "x86_64")
        expected = Path(artifact["binary"])
        selected = (server or expected).resolve(strict=True)
        need(
            sha(selected) == artifact["sha256"],
            "complete database gate must run the current packaged x64 application",
        )
        return selected
    return (server or ROOT / "target/debug/lomcp").resolve(strict=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--server", type=Path)
    parser.add_argument("--require-complete", action="store_true",
                        help="release mode: refuse all unverified database coverage")
    args = parser.parse_args()
    args.server = select_server(args.server, args.require_complete)
    report = {
        "status": "running",
        "scope": "production JobStore and same real MCP document workflow on SQLite/PostgreSQL/MariaDB",
        "started_at": datetime.now(timezone.utc).isoformat(),
        "job_store_engines": [],
        "mcp_backends": [],
        "metadata_contracts": [],
        "transport_engines": [],
        "shutdown_engines": [],
        "llm_backends": [],
        "llm_fault_cases": [],
        "server_sha256": hashlib.sha256(args.server.read_bytes()).hexdigest(),
        "full_backend_compatibility": False,
        "pending_release_coverage": list(PENDING_RELEASE_COVERAGE),
    }
    stage = "source"
    try:
        report["inputs"] = source_inputs()
        # These contracts run in fresh owned databases during this invocation;
        # an old standalone report cannot satisfy current release coverage.
        from database_concurrency_e2e import exercise as exercise_contract
        from database_schema_profiles import check as check_profiles
        from database_transport_e2e import exercise as exercise_transport
        from database_shutdown_e2e import exercise as exercise_shutdown
        from database_llm_e2e import exercise as exercise_llm
        from llm_suggestions_e2e import workflow as llm_workflow
        from llm_database_faults import CASES as LLM_CASES, workflow as llm_fault_workflow
        need(set(LLM_CASES) == {"job_budget", "daily_budget", "cancel_sent", "concurrent_paid"},
             "private LLM release cases changed")
        stage = "schema-profiles"
        check_profiles()
        stage = "sqlite-mcp"
        report["mcp_backends"].append(exercise_sqlite_mcp(args.server))
        stage = "sqlite-llm"
        baseline = anyio.run(llm_workflow, args.server)
        need(baseline["provider_calls"] == 1, "SQLite LLM baseline network replay")
        report["llm_backends"].append({"engine": "sqlite", "local_provider_calls": 1, "exact_daily_charge": 10})
        for case in LLM_CASES:
            stage = "sqlite-llm-" + case
            report["llm_fault_cases"].append({**anyio.run(llm_fault_workflow, args.server, None, case), "engine": "sqlite"})
        for engine, container in (
            ("postgresql", args.postgres_container),
            ("mariadb", args.mariadb_container),
        ):
            stage = engine + "-job-store"
            report["job_store_engines"].append(exercise_job_store(engine, container))
            stage = engine + "-mcp"
            report["mcp_backends"].append(exercise_mcp(engine, container, args.server))
            for target in ("external_concurrency", "external_migration", "external_ownership"):
                stage = engine + "-" + target
                report["metadata_contracts"].append(exercise_contract(engine, container, target))
            stage = engine + "-transport"
            report["transport_engines"].append(exercise_transport(engine, container))
            stage = engine + "-shutdown"
            report["shutdown_engines"].append(exercise_shutdown(engine, container, args.server))
            stage = engine + "-llm"
            report["llm_backends"].append(exercise_llm(engine, container, args.server))
            for case in LLM_CASES:
                stage = engine + "-llm-" + case
                report["llm_fault_cases"].append(exercise_llm(engine, container, args.server, case))
        need({(row["engine"], row["rust_test_target"]) for row in report["metadata_contracts"]} == {
            (engine, target) for engine in ("postgresql", "mariadb")
            for target in ("external_concurrency", "external_migration", "external_ownership")
        }, "metadata release contracts incomplete")
        for name in ("transport_engines", "shutdown_engines"):
            need(len(report[name]) == 2 and {row["engine"] for row in report[name]} == {"postgresql", "mariadb"},
                 "transport/shutdown release contracts incomplete")
        need(len(report["llm_backends"]) == 3 and {row["engine"] for row in report["llm_backends"]} == {"sqlite", "postgresql", "mariadb"},
             "private LLM backend matrix incomplete")
        need(len(report["llm_fault_cases"]) == 12 and {(row["engine"], row["case"]) for row in report["llm_fault_cases"]} == {
            (engine, case) for engine in ("sqlite", "postgresql", "mariadb") for case in LLM_CASES
        }, "private LLM budget/fault matrix incomplete")
        if args.require_complete:
            stage = "object-store-and-offline-matrix"
            complete_release_matrix(args, report)
        need(report["inputs"] == source_inputs(), "source inputs changed during database acceptance")
        need(report["server_sha256"] == hashlib.sha256(args.server.read_bytes()).hexdigest(),
             "server binary changed during database acceptance")
        report["status"] = "passed"
    except Exception as error:
        report.update(
            status="failed",
            failed_stage=stage,
            error_type=type(error).__name__,
            error_sha256=hashlib.sha256(str(error).encode()).hexdigest(),
        )
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "job-store-result.json").write_text(encoded)
    print("database backend scoped JobStore/MCP E2E: " + report["status"] +
          "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
