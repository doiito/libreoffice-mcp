#!/usr/bin/env python3
"""Adopt a reviewed latest-source snapshot and its merged development copy.

All writes stay in this project. The specified sandbox remains unchanged;
superseded inputs are preserved as historical integration artifacts.
"""
import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import io
import json
from pathlib import Path
import shutil
import tarfile

from refresh_sandbox_overlay import ROOT, refresh, need
from snapshot_sandbox import selected_paths


def adopt(snapshot, worktree):
    manifest_path = snapshot/"lomcp-source-snapshot.json"
    manifest = json.loads(manifest_path.read_text())
    source = Path(manifest["source_directory"])
    expected = manifest["sha256"]
    if source.is_dir():
        actual_names = {p.relative_to(source).as_posix() for p in selected_paths(source)}
        need(actual_names == set(expected), "upstream source set changed; capture and review a new snapshot")
    for name, digest in expected.items():
        path = snapshot/name
        need(path.is_file() and not path.is_symlink() and hashlib.sha256(path.read_bytes()).hexdigest() == digest, "snapshot changed: "+name)
        need((worktree/name).is_file(), "merged copy is missing upstream file: "+name)
        if source.is_dir():
            need(hashlib.sha256((source/name).read_bytes()).hexdigest() == digest, "upstream changed since capture: "+name)
    tree = hashlib.sha256(json.dumps(expected, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    current = json.loads((ROOT/"document-channel-lock.json").read_text())
    if current.get("source_tree_sha256") == tree:
        return {**refresh(worktree), "source_tree_sha256":tree, "base_files":len(expected), "reused_base":True, "original_directory_modified":False}
    manifest["source_tree_sha256"] = tree
    manifest["captured_at"] = datetime.now(timezone.utc).isoformat()
    manifest_path.write_text(json.dumps(manifest, indent=2)+"\n")
    raw = io.BytesIO()
    modes = {}
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as archive:
        for name in sorted([*expected, "lomcp-source-snapshot.json"]):
            data = (snapshot/name).read_bytes()
            mode = (snapshot/name).stat().st_mode & 0o777
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.mtime, info.uid, info.gid = len(data), mode, 0, 0, 0
            archive.addfile(info, io.BytesIO(data))
            modes[name] = mode
    data = gzip.compress(raw.getvalue(), mtime=0)
    old = json.loads((ROOT/"document-channel-lock.json").read_text())
    history = ROOT/"history"/old["base_archive_sha256"][:16]
    history.mkdir(parents=True, exist_ok=True)
    history_files = ["document-channel-base.tar.gz", "document-channel-lock.json", "document-channel.patch"]
    if old.get("extra_archive_sha256"):
        history_files.append("document-channel-extra.tar.gz")
    for name in history_files:
        target = history/name
        if target.exists():
            # Multiple reviewed overlays may share the same base; retain each
            # precise patch+lock rather than overwrite previous evidence.
            target = history/(old["patch_sha256"][:16]+"-"+name)
        if not target.exists():
            shutil.copyfile(ROOT/name, target)
    source_kind = ("clean published release source snapshot" if "RELEASE-QUALIFICATION.json" in expected
                   else "latest consistent working-tree snapshot of the user-specified sandbox")
    lock = {"schema_version":1, "source":source_kind+"; original directory unchanged", "source_directory":str(source), "source_tree_sha256":tree, "captured_at":manifest["captured_at"], "head":manifest["head"], "base_archive_sha256":hashlib.sha256(data).hexdigest(), "patch_sha256":hashlib.sha256(b"").hexdigest(), "base_files":expected, "base_modes":modes, "modified_files":{}, "scope":"latest sandbox base awaiting reviewed overlay generation"}
    (ROOT/"document-channel-base.tar.gz").write_bytes(data)
    (ROOT/"document-channel-lock.json").write_text(json.dumps(lock, indent=2)+"\n")
    result = refresh(worktree)
    return {**result, "source_tree_sha256":tree, "base_files":len(expected), "original_directory_modified":False}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--snapshot", type=Path, required=True)
    parser.add_argument("--worktree", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(adopt(args.snapshot, args.worktree), indent=2))
