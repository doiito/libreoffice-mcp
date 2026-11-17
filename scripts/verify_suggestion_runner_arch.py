#!/usr/bin/env python3
"""Run the actual journalled HTTP/SQLite executor on static x64 and ARM QEMU."""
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

RECEIPT_BRIDGE_TEST = 'suggestions::tests::private_receipt_bridge::same_observed_http_receipt_is_settled_then_saved_without_network_replay_after_sql_failure'
AUDITED_SUCCESS_TEST = 'suggestions::tests::real_protocols_settle_single_authoritative_account_and_bind_identity'
AUDITED_FAILURE_TEST = 'suggestions::tests::production_receipt_save_failure_keeps_fee_and_never_replays_http_or_returns_candidates'
UNOBSERVED_REJECTION_TEST = 'suggestions::tests::unknown_provider_identity_and_exhausted_execution_slots_never_call_http'
CACHE_SINGLE_FLIGHT_TEST = 'suggestions::tests::concurrent_identical_jobs_make_one_paid_request_and_waiter_uses_verified_cache'
CACHE_REVALIDATION_TEST = 'suggestions::tests::cache_hit_ignores_old_adoption_record_and_recomputes_current_policy_without_http'
CACHE_CANCEL_TEST = 'suggestions::tests::cancelling_a_cache_waiter_creates_no_call_fee_or_second_http_request'


def inputs():
    paths = [ROOT / name for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "scripts/verify_suggestion_runner_arch.py", "scripts/offline_release.py", "deploy/offline/parent-toolchain.json")]
    for name in ("lomcp-runtime", "lomcp-suggest", "job-store", "workspace", "lomcp-config", "docx-template"):
        paths += [p for p in (ROOT / "crates" / name).rglob("*") if p.is_file() and (p.suffix in {".rs", ".sql", ".json", ".txt"} or p.name == "Cargo.toml")]
    paths += [p for p in (ROOT / "prompts").rglob("*") if p.is_file()]
    return {str(p.relative_to(ROOT)): sha(p) for p in sorted(set(paths))}


def run(args):
    provenance = check_toolchain(args.parent, args.builder, args.host_gcc)
    sources = inputs()
    output = ROOT / "test-results/llm-runner/architectures.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    if output.exists():
        previous = json.loads(output.read_text())
        history = output.parent / "history" / (sha(output)[:16])
        history.mkdir(parents=True, exist_ok=True)
        for path in [output, *output.parent.glob("target-*.log")]:
            shutil.copyfile(path, history / path.name)
    record = {"schema_version": 1, "status": "running", "production_release": False,
              "scope": "production Runtime audited Provider dispatch with durable Prompt/receipt/evaluation, fee-first persistence and private cache single-flight/current-policy revalidation; final authorization code is compiled but its functional test is in the ledger gate; no MCP/full-offline-release claim",
              "audited_runtime_dispatch": True,
              "source_sha256": sources, "source_revision": hashlib.sha256(json.dumps(sources, sort_keys=True).encode()).hexdigest(),
              "architectures": [], "toolchain": provenance}
    output.write_text(json.dumps(record, indent=2) + "\n")
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(ROOT / "test-runtime/llm-component-target"),
               CC=str(args.host_gcc / "bin/gcc"), CXX=str(args.host_gcc / "bin/g++"), RUSTC=provenance["compilers"]["rustc"]["path"])
    env.setdefault("CARGO_HOME", str(ROOT / "test-runtime/cargo-home"))
    env.setdefault("CCACHE_DIR", str(ROOT / "test-runtime/ccache"))
    for name in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(name, None)
    try:
        for arch in list(ARCHES) if args.arch == "all" else [args.arch]:
            target, _, triple = ARCHES[arch]
            prefix = args.builder / triple / "bin" / triple
            key = target.replace("-", "_")
            env.update({"CC_" + key: str(prefix) + "-gcc", "CXX_" + key: str(prefix) + "-g++", "AR_" + key: str(prefix) + "-ar",
                        "CARGO_TARGET_" + key.upper() + "_LINKER": str(prefix) + "-gcc", "RUSTFLAGS": "-C target-feature=+crt-static"})
            command = ["cargo", "+1.98.1", "test", "-p", "lomcp-runtime", "--lib", "--no-run", "--release", "--offline", "--locked", "--jobs", "2", "--target", target, "--message-format=json"]
            compiled = subprocess.run(command, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, check=True)
            binaries = [json.loads(line) for line in compiled.stdout.splitlines()]
            binaries = [row for row in binaries if row.get("reason") == "compiler-artifact" and row.get("executable") and row["target"]["name"] == "lomcp_runtime"]
            need(len(binaries) == 1, "missing actual executor test binary")
            binary = Path(binaries[0]["executable"])
            artifact = verify_elf(binary, arch, Path(str(prefix) + "-readelf"))
            digest = sha(binary)
            fixed = ROOT / 'test-runtime/acceptance-binaries' / digest / 'test-program'
            fixed.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            if not fixed.exists():
                shutil.copyfile(binary, fixed)
                fixed.chmod(0o700)
            need(sha(fixed) == digest, 'fixed Runner program changed')
            invocation = [str(fixed), "suggestions::tests::"]
            if arch == "aarch64":
                need(args.qemu.is_file(), "reviewed QEMU emulator missing")
                invocation.insert(0, str(args.qemu))
            artifact.update(binary=str(fixed), command=invocation, status="compiled")
            record["architectures"].append({"architecture": arch, "executor": "native" if arch == "x86_64" else "qemu-user-aarch64", "build_command": command, "tests": artifact})
            listed = subprocess.run([*invocation, '--list'], cwd=ROOT, env=env, text=True, capture_output=True, timeout=30)
            discovered = set(re.findall(r'^(suggestions::tests::\S+): test$', listed.stdout, re.M))
            required = {
                RECEIPT_BRIDGE_TEST,
                AUDITED_SUCCESS_TEST,
                AUDITED_FAILURE_TEST,
                UNOBSERVED_REJECTION_TEST,
                CACHE_SINGLE_FLIGHT_TEST,
                CACHE_REVALIDATION_TEST,
                CACHE_CANCEL_TEST,
            }
            need(listed.returncode == 0 and len(discovered) >= 20 and required <= discovered,
                 'actual Runner/receipt test discovery is incomplete')
            artifact['discovered_tests'] = sorted(discovered)
            result = subprocess.run(invocation, cwd=ROOT, env=env, text=True, capture_output=True, timeout=180)
            log = output.parent / ("target-" + arch + ".log")
            log.write_text(result.stdout + result.stderr)
            print(result.stdout, end="", flush=True)
            artifact.update(status="passed" if result.returncode == 0 else "failed", exit_code=result.returncode,
                            log=str(log.relative_to(ROOT)), log_sha256=sha(log))
            counts = re.search(r"test result: ok\. (\d+) passed; 0 failed; 0 ignored;", result.stdout)
            executed = set(re.findall(r'^test (\S+) \.\.\. ok$', result.stdout, re.M))
            need(result.returncode == 0 and counts and int(counts[1]) == len(discovered) and executed == discovered,
                 "actual executor tests failed or a discovered test was skipped; inspect " + str(log.relative_to(ROOT)))
            artifact.update(binary=str(fixed), command=invocation, log=str(log.relative_to(ROOT)), log_sha256=sha(log), passed_tests=len(discovered), status="passed")
            output.write_text(json.dumps(record, indent=2) + "\n")
        need(inputs() == sources, "executor inputs changed during target verification")
        record.update(status="passed", paid_cloud_calls=0, arm_hardware_required=False,
                      qemu=None if args.arch == "x86_64" else {"sha256": sha(args.qemu), "version": subprocess.check_output([str(args.qemu), "--version"], text=True).splitlines()[0]})
    except Exception:
        record["status"] = "failed"
        raise
    finally:
        record["recorded_at"] = datetime.now(timezone.utc).isoformat()
        output.write_text(json.dumps(record, indent=2) + "\n")
    print("journalled suggestion Runner x64/ARM QEMU: passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--parent", type=Path, default=Path(os.environ.get("LOMCP_DOC_GRAPH_SOURCE", str(ROOT.parent))))
    parser.add_argument("--builder", type=Path, default=Path("/base-devp/rust-builder-linux-musl-14.2.0"))
    parser.add_argument("--host-gcc", type=Path, default=Path("/usr/local/gcc-14.2.0"))
    parser.add_argument("--qemu", type=Path, default=Path(os.environ.get("LOMCP_QEMU_AARCH64", str(ROOT / "test-runtime/tools/qemu-aarch64-static"))))
    parser.add_argument("--arch", choices=["all", *ARCHES], default="all")
    run(parser.parse_args())
