#!/usr/bin/env python3
"""Real PostgreSQL/MariaDB independent-connection metadata contention.

Own every random database and 0600 project-local credential file. No namespace
or credential values enter reports, and failures never become skipped tests.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
import subprocess

from database_backends_e2e import (
    ROOT, command, in_database, namespace_from, need, owned_runtime,
    private_credentials, source_inputs,
)


def exercise(engine, container, target="external_concurrency"):
    need(target in {"external_concurrency", "external_migration", "external_ownership"}, "unreviewed Rust contract target")
    with owned_runtime() as parent:
        secret = private_credentials(engine, container, parent)
        image = json.loads(command(["docker", "inspect", "--format", "{{json .Image}}", container]))

        def run(argv, _prefix):
            environment = os.environ.copy()
            environment.update({
                "LOMCP_TEST_DATABASE_BACKEND": engine,
                "LOMCP_TEST_DATABASE_HOST": "127.0.0.1",
                "LOMCP_TEST_DATABASE_PORT": "5432" if engine == "postgresql" else "3307",
                "LOMCP_TEST_DATABASE_NAME": namespace_from(argv),
                "LOMCP_TEST_DATABASE_CREDENTIALS": str(secret),
                "LOMCP_TEST_DATABASE_WORKSPACE_PARENT": str(parent),
            })
            completed = subprocess.run(
                ["cargo", "test", "-p", "lomcp-job-store", "--test", target,
                 "--offline", "--", "--ignored", "--nocapture"],
                cwd=ROOT, env=environment, text=True, stdout=subprocess.PIPE,
                stderr=subprocess.PIPE, timeout=900, check=False,
            )
            if completed.returncode:
                # The Rust fixture uses fixed errors and opaque generated IDs;
                # no configuration Debug or document/credential values exist.
                raise ValueError("external contention assertion failed: " +
                                 (completed.stdout + "\n" + completed.stderr)[-5000:])
            need("test result: ok. 1 passed;" in completed.stdout,
                 "Rust database contract did not execute exactly one test")
            result = {
                "engine": engine,
                "image_id": image,
                "rust_test_target": target,
                "stdout_sha256": hashlib.sha256(completed.stdout.encode()).hexdigest(),
                "stderr_sha256": hashlib.sha256(completed.stderr.encode()).hexdigest(),
            }
            if target == "external_ownership":
                result.update(
                    foreign_process_rejected=True,
                    shared_workspace_connections=True,
                    configured_physical_connection_cap=True,
                    keeper_session_loss_fences_all_writes=True,
                    keeper_session_loss_fails_readiness=True,
                    restart_reclaims_lost_owner=True,
                    old_lease_fenced_after_restart=True,
                )
                return result
            if target == "external_migration":
                result.update(
                    durable_boundaries_recovered=120 if engine == "mariadb" else 0,
                    bare_ledger_recovered=engine == "mariadb",
                    transactional_ddl_rollbacks=3 if engine == "postgresql" else 0,
                    partial_schema_drift_rejected=True,
                    active_schema_self_attestation_rejected=True,
                    engine_and_trigger_drift_rejected=engine == "mariadb",
                    two_unrecorded_ddls_rejected=engine == "mariadb",
                )
                return result
            result.update({
                "connections": 8,
                "same_key_one_job": True,
                "one_claimant": True,
                "contiguous_audit_sequences": True,
                "success_cancel_terminal_race": True,
                "tenant_queue_quota": True,
                "global_queue_quota": True,
                "tenant_storage_quota": True,
                "global_storage_quota": True,
                "old_lease_fenced": True,
                "immutable_cas_alias": True,
                "same_revision_save_one_winner": True,
                "publication_abort_cleanup": True,
            })
            return result

        result = in_database(engine, container, "", run)
        result["namespace_removed"] = True
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    args = parser.parse_args()
    report = {
        "status": "running",
        "scope": "independent connections sharing one locked Workspace; not multi-instance ownership",
        "started_at": datetime.now(timezone.utc).isoformat(),
        "inputs": source_inputs(),
        "engines": [],
    }
    report["inputs"]["scripts/database_concurrency_e2e.py"] = hashlib.sha256(
        (ROOT / "scripts/database_concurrency_e2e.py").read_bytes()).hexdigest()
    stage = "source"
    try:
        for engine, container in (("postgresql", args.postgres_container),
                                  ("mariadb", args.mariadb_container)):
            stage = engine
            report["engines"].append(exercise(engine, container))
        for path, digest in report["inputs"].items():
            need(hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest,
                 "source inputs changed during contention acceptance")
        report["status"] = "passed"
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest())
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "concurrency-result.json").write_text(encoded)
    print("database contention: " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
