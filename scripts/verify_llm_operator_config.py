#!/usr/bin/env python3
"""Verify strict operator LLM configuration and its startup secret boundary."""
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "test-results/llm-operator-config/local.json"
INPUTS = [
    "Cargo.lock",
    "config/lomcp.example.toml",
    "crates/lomcp-config/Cargo.toml",
    "crates/lomcp-config/src/lib.rs",
    "crates/lomcp-runtime/src/service.rs",
    "crates/lomcp-suggest/src/provider.rs",
    "crates/lomcp-suggest/tests/provider_http.rs",
    "crates/mcp-server/src/server.rs",
    "docs/adr/0046-operator-llm-configuration.md",
    "scripts/verify_llm_operator_config.py",
]
COMMANDS = [
    ["cargo", "test", "-p", "lomcp-config", "--all-targets", "--locked"],
    [
        "cargo", "test", "-p", "lomcp-suggest", "--test", "provider_http",
        "non_secret_configuration_validation_never_requires_a_key_source", "--locked",
    ],
    [
        "cargo", "test", "-p", "lomcp-runtime", "--lib",
        "provider_secret_is_resolved_before_workspace_mutation_and_stays_private", "--locked",
    ],
]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    sources = {name: digest(ROOT / name) for name in INPUTS}
    server = (ROOT / "crates/mcp-server/src/server.rs").read_text()
    if '"llm":false' not in server:
        raise RuntimeError("MCP must not advertise LLM before durable routes are complete")
    record = {
        "schema_version": 1,
        "status": "running",
        "scope": "strict operator LLM configuration, secret resolution before workspace mutation, and closed MCP capability",
        "source_sha256": sources,
        "source_revision": hashlib.sha256(
            json.dumps(sources, sort_keys=True).encode()
        ).hexdigest(),
        "mcp_llm_capability": False,
        "paid_cloud_calls": 0,
        "commands": [],
    }
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(json.dumps(record, indent=2) + "\n")
    environment = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_INCREMENTAL="0")
    environment.setdefault("CCACHE_DIR", str(ROOT / "test-runtime/ccache"))
    try:
        for command in COMMANDS:
            result = subprocess.run(
                command,
                cwd=ROOT,
                env=environment,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            record["commands"].append(
                {
                    "command": command,
                    "status": "passed" if result.returncode == 0 else "failed",
                    "exit_code": result.returncode,
                    "output_sha256": hashlib.sha256(result.stdout.encode()).hexdigest(),
                }
            )
            print(result.stdout, end="")
            if result.returncode != 0:
                raise RuntimeError("operator LLM configuration gate failed")
        if {name: digest(ROOT / name) for name in INPUTS} != sources:
            raise RuntimeError("operator configuration inputs changed during verification")
        record["status"] = "passed"
    except Exception:
        record["status"] = "failed"
        raise
    finally:
        record["recorded_at"] = datetime.now(timezone.utc).isoformat()
        OUTPUT.write_text(json.dumps(record, indent=2) + "\n")
    print("operator LLM configuration: passed")


if __name__ == "__main__":
    main()
