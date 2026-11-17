#!/usr/bin/env python3
"""Observe one owned database LLM MCP startup without retaining secret data."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

import database_llm_e2e
import llm_database_faults
from database_backends_e2e import ROOT, select_server
from observed_sdk import error_kinds, observed_client_factory


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=["postgresql", "mariadb"], required=True)
    parser.add_argument("--case", choices=llm_database_faults.CASES, required=True)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--server", type=Path)
    args = parser.parse_args()
    server = select_server(args.server, True)
    container = args.postgres_container if args.engine == "postgresql" else args.mariadb_container
    observations = []
    original = llm_database_faults.Client
    llm_database_faults.Client = observed_client_factory(
        observations, lambda params: Path(params.args[-1]).parent / "workspace"
    )
    try:
        try:
            database_llm_e2e.exercise(args.engine, container, server, args.case)
            status = "passed"
            error = None
        except Exception as caught:
            status = "failed"
            error = {"kinds": error_kinds(caught), "locations": database_llm_e2e.failure_locations(caught)}
    finally:
        llm_database_faults.Client = original
    report = {
        "status": status,
        "engine": args.engine,
        "case": args.case,
        "server_sha256": hashlib.sha256(server.read_bytes()).hexdigest(),
        "sdk_mode": "legacy",
        "observations": [item.summary() for item in observations],
        "error": error,
        "recorded_at": datetime.now(timezone.utc).isoformat(),
    }
    encoded = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    directory = ROOT / "test-results/database-backends/startup-diagnostics"
    directory.mkdir(parents=True, exist_ok=True)
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    (directory / (digest + ".json")).write_text(encoded)
    print(f"database LLM startup observation: {status}; {digest}")
    return 0 if status == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
