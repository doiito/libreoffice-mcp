#!/usr/bin/env python3
"""Stage a latest-sandbox three-way merge under project test-runtime.

Never changes upstream or adopts conflicts automatically. Review the report,
resolve conflicts, test, then call adopt_sandbox_snapshot.py with these paths.
"""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import uuid

from apply_sandbox_overlay import locked_inputs, reusable_materialization
from snapshot_sandbox import snapshot

ROOT = Path(__file__).resolve().parents[1]


def merge_file(edited, original, latest):
    result = subprocess.run(["git", "merge-file", "-p", str(edited), str(original), str(latest)], capture_output=True)
    # git-merge-file returns the number of conflict regions, capped at 127.
    # Errors (including wrapped negative exit values) are outside that range.
    # https://git-scm.com/docs/git-merge-file
    if not 0 <= result.returncode <= 127:
        raise ValueError("three-way merge failed: "+str(latest))
    return result.stdout, result.returncode != 0


def stage(source):
    parent = ROOT/"test-runtime/sandbox-updates"
    parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    directory = parent/uuid.uuid4().hex[:16]
    directory.mkdir(mode=0o700)
    baseline = directory/"base"
    manifest = snapshot(source, baseline)
    work = directory/"work"
    shutil.copytree(baseline, work)
    current, lock = reusable_materialization()
    _, original, _ = locked_inputs()
    before = directory/"previous-base"
    before.mkdir(mode=0o700)
    conflicts = []
    for name, item in lock["modified_files"].items():
        old = original.get(name)
        edited = current/name
        latest = baseline/name
        target = work/name
        target.parent.mkdir(parents=True, exist_ok=True)
        if old is None:
            if latest.exists() and latest.read_bytes() != edited.read_bytes():
                conflicts.append(name)
                (target.parent/(target.name+".overlay-conflict")).write_bytes(edited.read_bytes())
            else:
                shutil.copy2(edited, target)
        elif not latest.exists():
            conflicts.append(name)
            (target.parent/(target.name+".overlay-conflict")).write_bytes(edited.read_bytes())
        elif latest.read_bytes() == old:
            shutil.copy2(edited, target)
        else:
            path = before/name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(old)
            merged, conflicted = merge_file(edited, path, latest)
            target.write_bytes(merged)
            if conflicted:
                conflicts.append(name)
    report = {"snapshot":str(baseline.relative_to(ROOT)), "worktree":str(work.relative_to(ROOT)), "source_directory":str(source), "head":manifest["head"], "base_files":len(manifest["sha256"]), "conflicts":conflicts, "original_directory_modified":False}
    (directory/"rebase.json").write_text(json.dumps(report, indent=2)+"\n")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    print(json.dumps(stage(parser.parse_args().source), indent=2))
