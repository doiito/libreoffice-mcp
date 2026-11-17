#!/usr/bin/env python3
"""Run meaningful gates once per input fingerprint; retain exact result evidence."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from datetime import datetime, timezone

ROOT = Path(__file__).resolve().parents[1]


def fingerprint(scope):
    digest = hashlib.sha256()
    paths = [ROOT / "Cargo.lock", ROOT / "Cargo.toml", ROOT / "rust-toolchain.toml"]
    if scope == "core":
        for parent in ("crates", "scripts", ".github", "tests", "config", "integration", "examples", "deploy", "prompts"):
            paths += [p for p in (ROOT / parent).rglob("*") if p.is_file() and "__pycache__" not in p.parts and p.suffix != ".md"]
        for command in (["rustc", "-vV"], ["cargo", "-V"]):
            digest.update(subprocess.check_output(command))
        digest.update(sys.platform.encode())
        for key in ("RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_BUILD_TARGET", "RUSTUP_TOOLCHAIN", "PROPTEST_CASES", "PROPTEST_RNG_SEED"):
            digest.update(key.encode())
            digest.update(os.environ.get(key, "").encode())
    else:
        paths += [p for p in (ROOT / "docs").rglob("*") if p.is_file()]
        paths += [ROOT / "scripts/traceability.py", ROOT / "scripts/agent_delivery_gate.py", ROOT / "tests/test_delivery_gates.py", ROOT / "README.md"]
        paths += [p for p in (ROOT / "skills").rglob("*") if p.is_file()]
    for path in sorted(set(paths)):
        if path.exists():
            digest.update(path.relative_to(ROOT).as_posix().encode())
            digest.update(path.read_bytes())
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("scope", choices=("docs", "core"), default="core", nargs="?")
    parser.add_argument("--force", action="store_true", help="explicit CI/release gate even if previously successful")
    parser.add_argument("--public-source", action="store_true",
                        help="allow only deliberately withheld local evidence links in a public source checkout")
    args = parser.parse_args()
    os.chdir(ROOT)
    os.environ.setdefault("CCACHE_DIR", str(ROOT/"test-runtime/ccache"))
    # Always validate current ledger, even when core source inputs did not change.
    traceability = [sys.executable, "scripts/traceability.py", "--check"]
    if args.public_source:
        traceability.append("--public-source")
    subprocess.run(traceability, check=True)
    subprocess.run([sys.executable, "scripts/agent_delivery_gate.py"], check=True)
    subprocess.run([sys.executable, "scripts/sql99_gate.py"], check=True)
    key = fingerprint(args.scope)
    output = ROOT / "test-results" / f"{args.scope}-{key}.json"
    if not args.force and output.is_file() and json.loads(output.read_text()).get("status") == "passed":
        print(f"verified unchanged inputs: {key}; {output.relative_to(ROOT)}")
        return 0
    commands = [
        traceability,
        [sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", "test_*.py"],
    ] if args.scope == "docs" else [
        [sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", "test_*.py"],
        ["cargo", "fmt", "--all", "--check"],
        ["cargo", "clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings"],
        ["cargo", "test", "--workspace", "--locked"],
    ]
    evidence = {"scope": args.scope, "fingerprint": key, "started_at": datetime.now(timezone.utc).isoformat(), "platform": sys.platform, "status": "running", "checks": []}
    output.parent.mkdir(exist_ok=True)
    for command in commands:
        print("+ " + " ".join(command), flush=True)
        completed = subprocess.run(command, check=False)
        evidence["checks"].append({"command": command, "exit_code": completed.returncode})
        if completed.returncode:
            evidence["status"] = "failed"
            break
    else:
        evidence["status"] = "passed"
    evidence["finished_at"] = datetime.now(timezone.utc).isoformat()
    output.write_text(json.dumps(evidence, indent=2) + "\n")
    print(f"{evidence['status']}: {output.relative_to(ROOT)}")
    return 0 if evidence["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
