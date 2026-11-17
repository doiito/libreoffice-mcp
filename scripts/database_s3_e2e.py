#!/usr/bin/env python3
"""Real external metadata with direct RustFS/MinIO and production recovery faults."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

import anyio

from database_backends_e2e import ROOT, in_database, namespace_from, need, owned_runtime, private_credentials, source_inputs
from database_fixture import DatabaseFixture
from database_llm_e2e import failure_locations
from s3_database_fixture import S3DatabaseFixture
from rustfs_storage_e2e import acceptance, pinned_server, PROVIDERS
from s3_fault_e2e import FaultProxy, configure, creation, workflow as fault_workflow
from s3_recovery_cases import run as recovery_workflow
from agent_e2e import prepare, template
from document_lifecycle_e2e import Client, DocumentAgent, StdioServerParameters
from word_samples_e2e import download


PHASES = ("direct", "publication-faults", "cas-recovery")


async def direct(server, metadata, storage, reference, parent):
    workspace, config = prepare(parent)
    metadata.configure(config)
    configure(config, storage)
    params = StdioServerParameters(command=str(server), args=["serve", "--config", str(config)])
    async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
        agent = DocumentAgent(client, timeout=30)
        await agent.discover()
        need(agent.config["database_backend"] == metadata.engine and agent.config["capabilities"]["s3_storage"],
             "actual S3/external metadata identity")
        _, saved = await agent.submit("lo_document", creation("direct.docx", "direct-create"))
        data = await download(client, saved)
        artifact = saved["artifact"]
        need(reference.get("tenants/local/outputs/" + artifact["id"]) == data,
             "direct SDK publication differs from independently read object")
        records = [{"id": str(index), "values": {"name": "client-" + str(index), "amount": {"type": "number", "value": "100"}}} for index in range(3)]
        results = await agent.batch("contract.docx", records)
        need(all(row["state"] == "succeeded" for row in results), "parallel direct S3/external metadata fill")
        replay = await agent.batch("contract.docx", records)
        need([row["job_id"] for row in replay] == [row["job_id"] for row in results], "direct S3 idempotency")
        for result in results:
            artifact = result["artifact"]
            data = await download(client, result)
            need(hashlib.sha256(data).hexdigest() == artifact["sha256"] and
                 reference.get("tenants/local/outputs/" + artifact["id"]) == data,
                 "direct filled object bytes and digest")
        original = template()
        need((workspace / "tenants/local/inbox/contract.docx").read_bytes() == original and
             reference.get("tenants/local/cas/" + hashlib.sha256(original).hexdigest()) == original,
             "shared inbox and S3 CAS template preserved")
    return {"direct_sdk_protocol": True, "parallel_documents": 3, "idempotent_replay": True,
            "independent_object_bytes": True, "shared_template_preserved": True}


def exercise(engine, container, server, provider, phase):
    need(phase in PHASES, "reviewed S3 metadata phase")
    with owned_runtime() as parent:
        secret = private_credentials(engine, container, parent)

        def primary(argv, prefix):
            def foreign(foreign_argv, foreign_prefix):
                other = DatabaseFixture(engine, foreign_argv, foreign_prefix, namespace_from(foreign_argv), secret)
                metadata = S3DatabaseFixture(engine, argv, prefix, namespace_from(argv), secret, foreign=other)
                with acceptance(provider) as (storage, reference):
                    args = argparse.Namespace(server=server, provider=provider)
                    if phase == "direct":
                        result = anyio.run(direct, server, metadata, storage, reference, parent)
                    else:
                        proxy = FaultProxy(reference)
                        try:
                            base = parent if phase == "publication-faults" else parent / "cas"
                            runner = fault_workflow if phase == "publication-faults" else recovery_workflow
                            result = anyio.run(runner, args, storage, reference, proxy, base, metadata)
                        finally:
                            proxy.close()
                return {"engine": engine, "provider": provider, "phase": phase, "result": result,
                        "owned_bucket_removed": True}

            return in_database(engine, container, "", foreign)

        result = in_database(engine, container, "", primary)
        result["owned_databases_removed"] = True
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    report = {"status": "running", "started_at": datetime.now(timezone.utc).isoformat(), "inputs": source_inputs(),
              "server_sha256": hashlib.sha256(server.read_bytes()).hexdigest(), "cases": [],
              "scope": "external PostgreSQL/MariaDB with direct SDK storage plus publication/CAS recovery on RustFS and MinIO; historical SQLite migration remains a separate fixture"}
    for path in ("scripts/database_s3_e2e.py", "scripts/s3_database_fixture.py", "scripts/rustfs_storage_e2e.py",
                 "scripts/s3_fault_e2e.py", "scripts/s3_recovery_cases.py", "scripts/s3_reference.py",
                 "scripts/service_process_fixture.py"):
        report["inputs"][path] = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
    stage = "source"
    try:
        with pinned_server(server) as pinned:
            for engine, container in (("postgresql", args.postgres_container), ("mariadb", args.mariadb_container)):
                for provider in PROVIDERS:
                    for phase in PHASES:
                        stage = engine + "-" + provider + "-" + phase
                        report["cases"].append(exercise(engine, container, pinned, provider, phase))
        need(len(report["cases"]) == 12, "external S3 matrix incomplete")
        for path, digest in report["inputs"].items():
            need(hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest, "S3 database sources changed during acceptance")
        need(hashlib.sha256(server.read_bytes()).hexdigest() == report["server_sha256"], "S3 database binary changed during acceptance")
        report["status"] = "passed"
    except Exception as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest(), failure_locations=failure_locations(error))
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "s3-result.json").write_text(encoded)
    print("database RustFS/MinIO matrix: " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
