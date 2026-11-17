#!/usr/bin/env python3
"""Remove only reproducible project build caches, with a reviewable dry run."""

import argparse
import json
from datetime import datetime, timezone
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
REPORT_DIR = ROOT / "test-results/maintenance"

CACHES = [
    "target/debug/deps",
    "target/debug/incremental",
    "target/debug/examples",
    "target/debug/build",
    "target/debug/.fingerprint",
    "test-runtime/sandbox-channel-target",
    "test-runtime/document-client-target",
    "test-runtime/go-cache",
    "test-results/offline-build/target",
]


def candidates():
    paths = [ROOT / name for name in CACHES]
    parent = ROOT / "test-runtime/sandbox-updates"
    if parent.is_dir():
        for child in sorted(parent.iterdir()):
            if re.fullmatch(r"[0-9a-f]{16}", child.name) and child.is_dir() and not child.is_symlink():
                paths.append(child / "work/linux-guest/target")
    for path in paths:
        if not path.is_dir():
            continue
        if path.is_symlink() or any(part.is_symlink() for part in path.parents if part != ROOT):
            raise ValueError(f"refusing symlinked cache path: {path}")
        if not path.resolve().is_relative_to(ROOT):
            raise ValueError(f"cache path escaped project: {path}")
        yield path


def allocated_bytes(path):
    output = subprocess.check_output(["du", "-s", "-B1", str(path)], text=True)
    return int(output.split("\t", 1)[0])


def free_bytes():
    stat = shutil.disk_usage(ROOT)
    return stat.free


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", action="store_true", help="delete listed caches and save evidence")
    args = parser.parse_args()
    entries = [{"path": str(path.relative_to(ROOT)), "allocated_bytes": allocated_bytes(path)} for path in candidates()]
    if args.apply and not entries:
        print("no reproducible build caches to remove")
        return
    before = free_bytes()
    if args.apply:
        for entry in entries:
            shutil.rmtree(ROOT / entry["path"])
    report = {
        "schema_version": 1,
        "created_at_utc": datetime.now(timezone.utc).isoformat(),
        "applied": args.apply,
        "scope": "reproducible build caches only; sources, fixed acceptance binaries, installers, logs and evidence retained",
        "entries": entries,
        "total_allocated_bytes": sum(entry["allocated_bytes"] for entry in entries),
        "filesystem_free_bytes_before": before,
        "filesystem_free_bytes_after": free_bytes(),
    }
    if args.apply:
        REPORT_DIR.mkdir(parents=True, exist_ok=True)
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
        report_path = REPORT_DIR / f"build-cache-prune-{stamp}.json"
        report["report_path"] = str(report_path.relative_to(ROOT))
        with report_path.open("x") as handle:
            handle.write(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
