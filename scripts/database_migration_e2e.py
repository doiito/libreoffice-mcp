#!/usr/bin/env python3
"""Real schema interruption/recovery and drift rejection on both engines."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import subprocess

from database_backends_e2e import ROOT, source_inputs, need
from database_concurrency_e2e import exercise
from database_schema_profiles import check as check_profiles


def main(target="external_migration", scope="real DDL boundaries and independent schema profiles",
         index="migration-result.json", extra_sources=()):
    parser = argparse.ArgumentParser(description=scope)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    args = parser.parse_args()
    report = {"status": "running", "scope": scope,
              "started_at": datetime.now(timezone.utc).isoformat(), "engines": [], "inputs": source_inputs()}
    for path in ("scripts/database_migration_e2e.py", "scripts/database_concurrency_e2e.py",
                 "scripts/database_schema_profiles.py", *extra_sources):
        report["inputs"][path] = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
    stage = "profiles"
    try:
        check_profiles()
        for engine, container in (("postgresql", args.postgres_container), ("mariadb", args.mariadb_container)):
            stage = engine
            report["engines"].append(exercise(engine, container, target))
        for path, digest in report["inputs"].items():
            need(hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest,
                 "source inputs changed during migration acceptance")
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
    (directory / index).write_text(encoded)
    print("database " + target + ": " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
