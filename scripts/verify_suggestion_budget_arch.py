#!/usr/bin/env python3
"""Execute static cost-ledger/migration tests on x64 and ARM QEMU; kill/restart on native x64."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

from offline_release import ROOT, ARCHES, check_toolchain, verify_elf, need, sha

TESTS = {
    "suggestion_budget",
    "schema_migration",
    "suggestion_process_recovery",
    "private_audit",
    "private_receipts",
    "private_cache",
    "private_fill",
    "private_preview",
}


def inputs():
    paths = [ROOT / name for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
             "scripts/verify_suggestion_budget_arch.py", "scripts/offline_release.py", "deploy/offline/parent-toolchain.json")]
    for directory in ("crates/job-store", "crates/workspace"):
        paths += [p for p in (ROOT / directory).rglob("*") if p.is_file() and
                  (p.suffix in {".rs", ".sql"} or p.name == "Cargo.toml")]
    return {str(p.relative_to(ROOT)): sha(p) for p in sorted(set(paths))}


def run(args):
    provenance = check_toolchain(args.parent, args.builder, args.host_gcc)
    sources = inputs()
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(ROOT / "test-runtime/llm-component-target"),
               CC=str(args.host_gcc / "bin/gcc"), CXX=str(args.host_gcc / "bin/g++"),
               RUSTC=provenance["compilers"]["rustc"]["path"])
    env.setdefault("CARGO_HOME", str(ROOT / "test-runtime/cargo-home"))
    env.setdefault("CCACHE_DIR", str(ROOT / "test-runtime/ccache"))
    for name in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(name, None)
    index = ROOT / "test-results/llm-suggestions/durable-budget-architectures.json"
    if index.is_file():
        old = json.loads(index.read_text())
        history = index.parent / 'durable-budget/history' / sha(index)
        history.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(index, history / 'result.json')
        for architecture in old.get('architectures', []):
            for test in architecture['tests']:
                if 'log' in test and (ROOT/test['log']).is_file():
                    shutil.copyfile(ROOT/test['log'], history / Path(test['log']).name)
    revision = hashlib.sha256(json.dumps(sources, sort_keys=True).encode()).hexdigest()
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%f')
    output = index.parent / 'durable-budget/verifications' / revision / stamp / 'result.json'
    output.parent.mkdir(parents=True, exist_ok=False)
    record = {"schema_version": 1, "status": "running", "production_release": False,
              "scope": "durable ledger, private suggestion cache/claims, final fill authorization and strict schema migration; no MCP, paid cloud or full offline application claim",
              "source_sha256": sources, "source_revision": revision,
              "architectures": [], "toolchain": provenance}
    output.write_text(json.dumps(record, indent=2) + "\n")
    try:
        for arch in list(ARCHES) if args.arch == "all" else [args.arch]:
            target, _, triple = ARCHES[arch]
            prefix = args.builder / triple / "bin" / triple
            key = target.replace("-", "_")
            env.update({"CC_" + key: str(prefix) + "-gcc", "CXX_" + key: str(prefix) + "-g++",
                        "AR_" + key: str(prefix) + "-ar", "CARGO_TARGET_" + key.upper() + "_LINKER": str(prefix) + "-gcc",
                        "RUSTFLAGS": "-C target-feature=+crt-static"})
            command = ["cargo", "+1.98.1", "test", "-p", "lomcp-job-store", "--no-run", "--release", "--offline", "--locked",
                       "--jobs", "2", "--target", target, "--message-format=json"]
            for test in sorted(TESTS):
                command += ["--test", test]
            architecture = {"architecture": arch, "executor": "native" if arch == "x86_64" else "qemu-user-aarch64",
                            "build_command": command, "tests": []}
            record['architectures'].append(architecture)
            completed = subprocess.run(command, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, check=True)
            artifacts = {}
            for line in completed.stdout.splitlines():
                item = json.loads(line)
                if item.get("reason") != "compiler-artifact" or not item.get("executable") or item["target"]["name"] not in TESTS:
                    continue
                name = item["target"]["name"]
                need(name not in artifacts, "duplicate ledger executable")
                binary = Path(item["executable"])
                artifact = verify_elf(binary, arch, Path(str(prefix) + "-readelf"))
                digest = sha(binary)
                fixed = ROOT / 'test-runtime/acceptance-binaries' / digest / 'test-program'
                fixed.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                if not fixed.exists():
                    shutil.copyfile(binary, fixed)
                    fixed.chmod(0o700)
                need(sha(fixed) == digest, 'fixed ledger test program changed')
                artifact.update(test=name, binary=str(fixed), status="compiled")
                artifacts[name] = artifact
                architecture['tests'].append(artifact)
                # A guest subprocess cannot re-exec its ARM ELF through a host
                # kernel without binfmt. SIGKILL/restart is therefore native x64
                # evidence; ARM executes actual SQLite/concurrency/migrations.
                if arch == "aarch64" and name == "suggestion_process_recovery":
                    artifact["execution"] = "not executed: native process re-exec test"
                    continue
                invocation = [str(fixed)]
                if arch == "aarch64":
                    need(args.qemu.is_file(), "reviewed ARM QEMU emulator missing")
                    invocation.insert(0, str(args.qemu))
                    # qemu-user has intermittently crashed before libtest emits
                    # a test line when several independent SQLite test cases
                    # start at once. Individual concurrency cases still create
                    # their own threads; serializing the outer harness removes
                    # emulator-only scheduler noise without reducing coverage.
                    invocation.append("--test-threads=1")
                executed = subprocess.run(invocation, cwd=ROOT, env=env, text=True, capture_output=True, timeout=180)
                log = output.parent / f"durable-budget-{arch}-{name}.log"
                log.write_text(executed.stdout + executed.stderr)
                print(executed.stdout, end="", flush=True)
                artifact.update(status="passed" if executed.returncode == 0 else "failed", command=invocation,
                                exit_code=executed.returncode, log=str(log.relative_to(ROOT)), log_sha256=sha(log))
                need(executed.returncode == 0, "ledger target tests failed; inspect " + str(log.relative_to(ROOT)))
                counts = re.search(r"test result: ok\. (\d+) passed; 0 failed; (\d+) ignored;", executed.stdout)
                need(counts and int(counts[1]) > 0, "missing actual ledger test completion")
                artifact.update(status="passed", command=invocation, passed_tests=int(counts[1]), ignored_tests=int(counts[2]),
                                log=str(log.relative_to(ROOT)), log_sha256=sha(log))
            need(set(artifacts) == TESTS, "missing real ledger test executable")
            architecture['tests'].sort(key=lambda item: item['test'])
            output.write_text(json.dumps(record, indent=2) + "\n")
        need(inputs() == sources, "ledger inputs changed during verification")
        record.update(status="passed", paid_cloud_calls=0, arm_hardware_required=False,
                      qemu=None if args.arch == "x86_64" else {"sha256": sha(args.qemu), "version": subprocess.check_output([str(args.qemu), "--version"], text=True).splitlines()[0]})
    except Exception:
        record["status"] = "failed"
        raise
    finally:
        record["recorded_at"] = datetime.now(timezone.utc).isoformat()
        output.write_text(json.dumps(record, indent=2) + "\n")
        index.write_text(json.dumps(record, indent=2) + "\n")
    print("durable suggestion ledger target gate: passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--parent", type=Path, default=Path(os.environ.get("LOMCP_DOC_GRAPH_SOURCE", str(ROOT.parent))))
    parser.add_argument("--builder", type=Path, default=Path("/base-devp/rust-builder-linux-musl-14.2.0"))
    parser.add_argument("--host-gcc", type=Path, default=Path("/usr/local/gcc-14.2.0"))
    parser.add_argument("--qemu", type=Path, default=Path(os.environ.get("LOMCP_QEMU_AARCH64", str(ROOT / "test-runtime/tools/qemu-aarch64-static"))))
    parser.add_argument("--arch", choices=["all", *ARCHES], default="all")
    run(parser.parse_args())
