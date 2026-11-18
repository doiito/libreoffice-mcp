#!/usr/bin/env python3
"""Select core regression conservatively; unknown changes require core checks."""
import subprocess
import sys

SANDBOX_SCRIPTS = {"scripts/apply_sandbox_overlay.py", "scripts/verify_sandbox_overlay.py", "scripts/snapshot_sandbox.py", "scripts/refresh_sandbox_overlay.py", "scripts/adopt_sandbox_snapshot.py", "scripts/rebase_sandbox_overlay.py", "scripts/sync_sandbox_contract.py", "scripts/extend_sandbox_openapi.py", "scripts/record_latest_sandbox_merge.py", "scripts/verify_document_client.py", "scripts/check_sandbox_github_source.py"}


def sandbox_source(path):
    return path.startswith("integration/osv-sandbox/") or path in SANDBOX_SCRIPTS


def classify(files):
    core = any(not sandbox_source(p) and (p.startswith("docs/contracts/") or p == "docs/testing/agent-gates.json" or not (p.startswith(("docs/", "proposal/", "skills/")) or p == "README.md")) for p in files)
    agent = core or any(p.startswith(("skills/", "examples/agent", "examples/tests/", "docs/contracts/")) or p == "docs/testing/agent-gates.json" for p in files)
    sandbox = any(sandbox_source(p) or p.startswith((".github/", "crates/lo-bridge/")) for p in files)
    return {"core":core, "agent":agent, "sandbox":sandbox}


if __name__ == "__main__":
    base, head = sys.argv[1:3]
    try:
        files = subprocess.check_output(["git", "diff", "--name-only", base, head], text=True).splitlines()
        scopes = classify(files)
    except subprocess.CalledProcessError:
        scopes = {"core":True, "agent":True, "sandbox":True}
    for scope, enabled in scopes.items():
        print(f"{scope}={str(enabled).lower()}")
