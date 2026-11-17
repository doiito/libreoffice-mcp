#!/usr/bin/env python3
"""Real ARM64 static MCP workers on SQLite and TLS PostgreSQL/MariaDB in QEMU."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

import anyio

from database_backends_e2e import ROOT, need, owned_runtime, source_inputs
from database_transport_e2e import private_file, tls_container
from offline_release import sha, verify_build
from arm_qemu_functional import run as run_qemu


def exercise(engine, original, args, binary):
    with owned_runtime() as parent:
        with tls_container(engine, original, parent, guest=True) as (namespace, credentials, host_port, image):
            endpoint = parent / "endpoint.json"
            private_file(endpoint, json.dumps({"host": "127.0.0.1", "port": host_port}))
            item = argparse.Namespace(binary=binary, build_report=args.build_report, assets=args.assets,
                                     qemu=args.qemu, result=ROOT / ("test-results/database-backends/qemu-" + engine + "-last.json"),
                                     database_endpoint=endpoint, database_config={
                                         "backend": engine, "port": 5432 if engine == "postgresql" else 3306,
                                         "database": namespace, "credentials_file": str(credentials),
                                         "ca_file": str(parent / "ca.crt"), "tls": "verify-full",
                                         "connect_timeout_secs": 30, "statement_timeout_secs": 30,
                                         "max_connections": 8,
                                     })
            record = anyio.run(run_qemu, item)
            need(record["result"]["database_backend"] == engine and record["result"]["tls_verify_full"],
                 "ARM real database/TLS identity not verified")
        record.update(owned_container_and_volume_removed=True, image_id=image)
        return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--build-report", type=Path, default=ROOT / "test-results/offline-build/application-build.json")
    parser.add_argument("--assets", type=Path, default=ROOT / "test-runtime/assets/arm-qemu")
    parser.add_argument("--qemu", type=Path, default=Path("/usr/bin/qemu-system-aarch64"))
    args = parser.parse_args()
    report = {"status": "running", "started_at": datetime.now(timezone.utc).isoformat(),
              "scope": "static ARM64 application and native worker processes in QEMU TCG on all three metadata backends",
              "physical_hardware": False, "offline_install_verified": False,
              "inputs": source_inputs(), "engines": [], "build_report_sha256": sha(args.build_report)}
    for path in ("scripts/database_arm_qemu.py", "scripts/arm_qemu_functional.py",
                 "scripts/qemu_database_connector.py", "scripts/qemu_s3_connector.py", "scripts/offline_release.py"):
        report["inputs"][path] = sha(ROOT / path)
    stage = "build"
    try:
        artifact = verify_build(args.build_report, "aarch64")
        binary = Path(artifact["binary"])
        report["binary_sha256"] = artifact["sha256"]
        stage = "sqlite"
        baseline = argparse.Namespace(binary=binary, build_report=args.build_report, assets=args.assets, qemu=args.qemu,
                                      result=ROOT / "test-results/database-backends/qemu-sqlite-last.json")
        record = anyio.run(run_qemu, baseline)
        record["database_backend"] = "sqlite"
        report["engines"].append(record)
        for engine, original in (("postgresql", args.postgres_container), ("mariadb", args.mariadb_container)):
            stage = engine
            report["engines"].append(exercise(engine, original, args, binary))
        for path, digest in report["inputs"].items():
            need(sha(ROOT / path) == digest, "QEMU database inputs changed during acceptance")
        need(sha(binary) == report["binary_sha256"] and sha(args.build_report) == report["build_report_sha256"],
             "QEMU database build changed during acceptance")
        report["status"] = "passed"
    except Exception as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest())
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "arm-qemu-result.json").write_text(encoded)
    print("ARM QEMU three databases: " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
