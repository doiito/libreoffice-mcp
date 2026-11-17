#!/usr/bin/env python3
"""Same durable private LLM preview/confirm and exact accounting on three engines."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import re
import traceback
from pathlib import Path

import anyio

from database_backends_e2e import (
    ROOT, in_database, namespace_from, need, owned_runtime, private_credentials, source_inputs,
)
from database_fixture import DatabaseFixture
from llm_suggestions_e2e import workflow
from llm_database_faults import CASES, workflow as fault_workflow


def failure_locations(error):
    if isinstance(error, BaseExceptionGroup):
        return [row for child in error.exceptions for row in failure_locations(child)][:16]
    frames = []
    for frame in traceback.extract_tb(error.__traceback__):
        path = Path(frame.filename).resolve()
        if path.is_relative_to(ROOT) and ".venv" not in path.relative_to(ROOT).parts[0]:
            frames.append({"path": path.relative_to(ROOT).as_posix(), "line": frame.lineno, "function": frame.name})
    result = {"type": type(error).__name__, "frames": frames[-8:]}
    if type(error).__name__ == "AgentFailure" and re.fullmatch(r"[A-Z0-9_]{1,64}", str(error)):
        result["code"] = str(error)
    return [result]


def exercise(engine, container, server, case=None):
    with owned_runtime() as parent:
        secret = private_credentials(engine, container, parent)

        def run(argv, prefix):
            metadata = DatabaseFixture(engine, argv, prefix, namespace_from(argv), secret)
            return (anyio.run(fault_workflow, server, metadata, case) if case is not None
                    else anyio.run(workflow, server, metadata))

        result = in_database(engine, container, "", run)
        if case is not None:
            return {**result, "engine": engine, "namespace_removed": True}
        need(result["provider_calls"] == 1, "LLM workflow made unexpected network calls")
        return {"engine": engine, "real_mcp_preview_and_confirm": True,
                "private_receipt_and_authorizations": True, "high_risk_automatic_refused": True,
                "explicit_opt_in_required": True, "template_immutable": True,
                "exact_job_and_daily_charge": 10, "local_provider_calls": 1,
                "restart_replays_consumed_authorization": True,
                "distinct_cache_job_after_restart_avoids_http": True,
                "cached_private_reference_persisted": True,
                "namespace_removed": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    report = {"status": "running", "started_at": datetime.now(timezone.utc).isoformat(),
              "scope": "same private preview/confirmation, restart/cache, exact accounting, job/day denial, sent cancellation and concurrent paid-request reuse",
              "server_sha256": hashlib.sha256(server.read_bytes()).hexdigest(), "inputs": source_inputs(), "engines": [], "fault_cases": []}
    for path in ("scripts/database_llm_e2e.py", "scripts/database_fixture.py", "scripts/llm_suggestions_e2e.py",
                 "scripts/word_samples_e2e.py", "examples/agent_llm_suggestions.py", "scripts/llm_database_faults.py"):
        report["inputs"][path] = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
    stage = "sqlite"
    try:
        result = anyio.run(workflow, server)
        need(result["provider_calls"] == 1, "SQLite LLM baseline provider calls")
        report["engines"].append({"engine": "sqlite", "real_mcp_preview_and_confirm": True,
                                  "local_provider_calls": 1, "exact_job_and_daily_charge": 10})
        for case in CASES:
            stage = "sqlite-" + case
            report["fault_cases"].append({**anyio.run(fault_workflow, server, None, case), "engine": "sqlite"})
        for engine, container in (("postgresql", args.postgres_container), ("mariadb", args.mariadb_container)):
            stage = engine
            report["engines"].append(exercise(engine, container, server))
            for case in CASES:
                stage = engine + "-" + case
                report["fault_cases"].append(exercise(engine, container, server, case))
        for path, digest in report["inputs"].items():
            need(hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest, "LLM source changed during acceptance")
        need(hashlib.sha256(server.read_bytes()).hexdigest() == report["server_sha256"], "LLM binary changed during acceptance")
        report["status"] = "passed"
    except Exception as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest(),
                      failure_locations=failure_locations(error))
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "llm-result.json").write_text(encoded)
    print("database private LLM workflow: " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
