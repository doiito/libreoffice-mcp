#!/usr/bin/env python3
"""Reproduce the locked sandbox document-channel component checks.

This never boots agent-init, starts a VM, or changes the original sandbox tree.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from apply_sandbox_overlay import reusable_materialization, verify_materialized, verify_upstream_if_present

ROOT = Path(__file__).resolve().parents[1]


def run(args):
    stage = "materialize"
    completed = []
    lock = None
    try:
        go_version = subprocess.check_output(["go", "version"], text=True).split()
        if len(go_version) < 3 or go_version[2] != "go1.24.2":
            raise ValueError("sandbox release component replay requires Go 1.24.2")
        directory,lock = reusable_materialization()
        stage = "upstream-initial"
        upstream_checked = False if args.component_only else verify_upstream_if_present(lock)
        guest = directory/"linux-guest/Cargo.toml"
        env = dict(os.environ, GOTOOLCHAIN="local", GOFLAGS="-mod=vendor -buildvcs=false",
                   PYTHONDONTWRITEBYTECODE="1",
                   GOMODCACHE=str(ROOT/"test-runtime/go-mod-cache"), GOPROXY="off",
                   CARGO_TARGET_DIR=str(ROOT/"test-runtime/sandbox-channel-target"),
                   GOCACHE=str(ROOT/"test-runtime/go-cache"),
                   CCACHE_DIR=str(ROOT/"test-runtime/ccache"),
                   LOMCP_TEST_RUNTIME=str(ROOT/"test-runtime"))
        env.setdefault("CARGO_HOME",str(ROOT/"test-runtime/cargo-home"))
        if args.allow_dependency_downloads:
            stage = "dependency-fetch-go"
            fetch_env = dict(env, GOFLAGS="-mod=mod -buildvcs=false",
                             GOPROXY=os.environ.get("GOPROXY", "https://proxy.golang.org"),
                             GOSUMDB=os.environ.get("GOSUMDB", "sum.golang.org"))
            # go mod download may append transitive checksums to go.sum. Fetch
            # through an isolated manifest copy so the locked source stays exact.
            with tempfile.TemporaryDirectory(prefix="sandbox-go-mod-", dir=ROOT/"test-runtime") as temporary:
                module = Path(temporary)
                shutil.copyfile(directory/"go.mod", module/"go.mod")
                shutil.copyfile(directory/"go.sum", module/"go.sum")
                subprocess.run(["go", "mod", "download", "all"], cwd=module,
                               env=fetch_env, check=True)
            stage = "dependency-fetch-cargo"
            subprocess.run(["cargo", "+1.98.1", "fetch", "--locked", "--manifest-path", str(guest)], env=env, check=True)
        commands = [
            ["go", "mod", "verify"],
            ["python3", "-B", "scripts/check-api-contract.py"],
            ["python3", "-B", "scripts/check-grpc-contract.py"],
            ["go", "test", "-race", "-trimpath", "./..."],
            ["go", "vet", "./..."],
            ["go", "build", "-buildvcs=false", "-trimpath", "./cmd/..."],
            ["rustfmt", "+1.98.1", "--edition", "2024", "--check",
             "linux-guest/src/main.rs", "linux-guest/src/lib.rs"],
            ["cargo", "+1.98.1", "clippy", "--manifest-path", str(guest),
             "--lib", "--bin", "agent-init", "--locked", "--offline", "--", "-D", "warnings"],
            ["cargo", "+1.98.1", "test", "--manifest-path", str(guest),
             "--lib", "--bin", "agent-init", "--locked", "--offline"],
        ]
        for command in commands:
            stage = "component-" + command[0] + "-" + command[1]
            subprocess.run(command, cwd=directory, env=env, check=True)
            completed.append(stage)
        stage = "materialized-final"
        verify_materialized(directory)
        stage = "upstream-final"
        if not args.component_only:
            verify_upstream_if_present(lock)
    except Exception as error:
        record = {"schema_version": 1, "status": "failed", "failed_stage": stage,
                  "error_type": type(error).__name__, "error": str(error)[:500],
                  "completed_checks": completed,
                  "component_only": args.component_only,
                  "source_tree_sha256": lock.get("source_tree_sha256") if lock else None,
                  "original_tree_modified": False, "real_kvm_verified": False}
        args.result.parent.mkdir(parents=True, exist_ok=True)
        args.result.write_text(json.dumps(record, indent=2)+"\n")
        raise
    record = {"schema_version":1, "status":"passed", "scope":"frozen sandbox base plus durable broker, Unix/HTTP streaming and guest document channel components; no real Firecracker/LO E2E claim", "base_archive_sha256":lock["base_archive_sha256"], "patch_sha256":lock["patch_sha256"], "source_tree_sha256":lock.get("source_tree_sha256"), "upstream_checked":upstream_checked, "component_only":args.component_only, "reusable_source_directory":str(directory.relative_to(ROOT)), "test_runtime":"test-runtime", "go":subprocess.check_output(["go", "version"], text=True).strip(), "rust":subprocess.check_output(["rustc", "+1.98.1", "-V"], text=True).strip(), "checks":commands, "original_tree_modified":False, "real_kvm_verified":False}
    args.result.parent.mkdir(parents=True, exist_ok=True)
    args.result.write_text(json.dumps(record, indent=2)+"\n")
    print(json.dumps(record))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-dependency-downloads", action="store_true")
    parser.add_argument("--component-only", action="store_true", help="test the frozen snapshot without asserting it is still the live upstream; never use this for the latest-source gate")
    parser.add_argument("--result", type=Path, default=ROOT/"test-results/sandbox-channel/result.json")
    run(parser.parse_args())
