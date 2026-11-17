#!/usr/bin/env python3
"""Actual MCP EOF under a held external metadata writer, without SDK killing."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import time

import anyio

from database_backends_e2e import (
    ROOT, command, in_database, namespace_from, need, owned_runtime,
    prepare, private_credentials, source_inputs,
)
from s3_budget_cases import start, finish
from service_diagnostics import ServiceProcessFailure, observe_live_io


async def workflow(engine, container, argv, prefix, server, parent, secret):
    workspace, config = prepare(parent)
    text = config.read_text().replace("[server]\n", "[server]\nshutdown_timeout_secs=1\n")
    text += (f'\n[database]\nbackend={json.dumps(engine)}\nhost="127.0.0.1"\n'
             f'port={5432 if engine == "postgresql" else 3307}\n'
             f'database={json.dumps(namespace_from(argv))}\ncredentials_file={json.dumps(str(secret))}\n'
             'tls="disable"\nallow_insecure_loopback=true\nconnect_timeout_secs=5\n'
             'statement_timeout_secs=30\nmax_connections=4\n')
    config.write_text(text)
    gate_argv = list(argv)
    if engine == "mariadb":
        gate_argv[-1] = gate_argv[-1].replace("exec mariadb ", "exec mariadb --unbuffered ")
    gate = await anyio.open_process(gate_argv)
    process = peer = None
    try:
        process, peer = await start(server, config)
        await gate.stdin.send((prefix + "BEGIN;\nSELECT singleton FROM store_config WHERE singleton=1 FOR UPDATE;\nSELECT 'writer-held/v1';\n").encode())
        marker = bytearray()
        with anyio.fail_after(5):
            while b"writer-held/v1\n" not in marker:
                marker.extend(await gate.stdout.receive(1024))
                need(len(marker) <= 1024, "writer fixture framing exceeded bound")
        await peer.begin("tools/call", {"name": "lo_document", "arguments": {
            "op": "create", "name": "never-committed.docx", "mode": "async",
            "document": {"body": [{"kind": "paragraph", "runs": [{"text": "blocked"}]}]},
            "idempotency_key": "blocked-on-shutdown",
        }})
        sql = ("SELECT COUNT(*) FROM pg_catalog.pg_stat_activity WHERE datname=pg_catalog.current_database() AND wait_event_type='Lock'"
               if engine == "postgresql" else
               "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE DB=DATABASE() AND COMMAND='Execute' AND INFO='SELECT singleton FROM store_config WHERE singleton=1 FOR UPDATE' AND TIME>=1")
        deadline = time.monotonic() + 5
        while True:
            rows = await anyio.to_thread.run_sync(command, argv, prefix + sql + ";\n")
            if int(rows.strip()) > 0:
                break
            need(time.monotonic() < deadline, "MCP writer never entered the held database query")
            await anyio.sleep(0.02)
        for _ in range(2):
            await peer.begin("tools/call", {"name": "lo_document", "arguments": {"op": "list", "limit": 1}})
        # Wait for admission of both requests; writing two frames alone is not
        # proof that the service registered two actual blocking operations.
        with anyio.fail_after(3):
            while True:
                io = await observe_live_io(peer, seconds=1)
                need(io["status"] == "observed", "live metadata observation unavailable")
                if io["value"]["available"] and io["value"]["io"]["operations"].get("metadata_query", 0) >= 2:
                    break
                await anyio.sleep(0.02)
        try:
            await peer.eof(seconds=2.2)
        except ServiceProcessFailure as error:
            observed = error.observation
        else:
            raise ValueError("held external writer falsely reported a successful MCP drain")
        need(observed["event"] == "eof" and observed["exit_code"] == 1 and observed["elapsed_seconds"] < 2.2,
             "external database shutdown did not exit under the common deadline")
        need(not observed.get("terminated_by_fixture", False), "fixture killed a service that should have exited")
        records = observed["stderr"]["diagnostics"]
        need(records and not observed["stderr"]["collector_failed"], "missing bounded shutdown diagnostic")
        need(any(row["message"] in {"SHUTDOWN_TIMEOUT", "SHUTDOWN_METADATA_FAILED", "MCP_DRAIN_TIMEOUT"}
                 for row in records), "shutdown error lost its fixed deadline/drain category")
        await finish(process, peer)
        process = peer = None
        await gate.stdin.send(b"ROLLBACK;\n")
        await gate.stdin.aclose()
        with anyio.fail_after(3):
            need(await gate.wait() == 0, "writer fixture rollback failed")
        counts = command(argv, prefix + "SELECT COUNT(*) FROM jobs;\nSELECT COUNT(*) FROM documents;\n").splitlines()
        need(counts == ["0", "0"], "shutdown left an unacknowledged business commit")
        process, peer = await start(server, config)
        elapsed = await peer.eof(seconds=2.2)
        return {"engine": engine, "real_blocked_mcp_writer": True, "pending_queries": 2,
                "both_queries_observed_before_eof": True,
                "common_deadline_seconds": 1, "failure_observation": observed,
                "business_commit_absent": True, "restart_and_normal_eof_passed": True,
                "normal_eof_seconds": round(elapsed, 3)}
    finally:
        if process is not None:
            await finish(process, peer)
        if gate.returncode is None:
            gate.kill()
        await gate.wait()
        await gate.aclose()


def exercise(engine, container, server):
    with owned_runtime() as parent:
        secret = private_credentials(engine, container, parent)

        def run(argv, prefix):
            return anyio.run(workflow, engine, container, argv, prefix, server, parent, secret)

        result = in_database(engine, container, "", run)
        result["namespace_removed"] = True
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    report = {"status": "running", "started_at": datetime.now(timezone.utc).isoformat(),
              "inputs": source_inputs(), "server_sha256": hashlib.sha256(server.read_bytes()).hexdigest(), "engines": []}
    for path in ("scripts/database_shutdown_e2e.py", "scripts/s3_budget_cases.py", "scripts/service_diagnostics.py"):
        report["inputs"][path] = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
    stage = "source"
    try:
        for engine, container in (("postgresql", args.postgres_container), ("mariadb", args.mariadb_container)):
            stage = engine
            report["engines"].append(exercise(engine, container, server))
        for path, digest in report["inputs"].items():
            need(hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest, "shutdown source changed during acceptance")
        need(hashlib.sha256(server.read_bytes()).hexdigest() == report["server_sha256"], "shutdown binary changed during acceptance")
        report["status"] = "passed"
    except Exception as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest())
        if isinstance(error, ServiceProcessFailure):
            report["failure_observation"] = error.observation
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "shutdown-result.json").write_text(encoded)
    print("database MCP shutdown: " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
