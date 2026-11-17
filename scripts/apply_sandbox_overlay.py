#!/usr/bin/env python3
"""Materialize the locked sandbox fork in a NEW private build directory."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import subprocess
import tarfile

ROOT = Path(__file__).resolve().parents[1] / "integration/osv-sandbox"


def need(condition, message):
    if not condition:
        raise ValueError(message)


def locked_extra(lock):
    expected = lock.get("extra_files", {})
    if not expected:
        need("extra_archive_sha256" not in lock, "orphaned binary overlay digest")
        return {}
    path = ROOT / "document-channel-extra.tar.gz"
    compressed = path.read_bytes()
    need(len(compressed) <= 128 * 1024 * 1024 and
         hashlib.sha256(compressed).hexdigest() == lock.get("extra_archive_sha256"),
         "binary overlay archive digest mismatch")
    contents = {}
    total = 0
    with tarfile.open(fileobj=io.BytesIO(compressed), mode="r:gz") as archive:
        for member in archive:
            name = PurePosixPath(member.name)
            need(member.isfile() and not name.is_absolute() and name.parts and
                 all(part not in {".", ".."} for part in name.parts),
                 "unsafe binary overlay path/type")
            need(member.name in expected and member.name not in contents and member.size >= 0,
                 "unlisted or duplicate binary overlay file")
            total += member.size
            need(total <= 256 * 1024 * 1024 and member.size <= 64 * 1024 * 1024,
                 "binary overlay expansion limit")
            data = archive.extractfile(member).read()
            row = expected[member.name]
            need(hashlib.sha256(data).hexdigest() == row["sha256"] and
                 row["sha256"] == lock["modified_files"][member.name]["patched_sha256"] and
                 member.mode == row["mode"] and row["mode"] in {0o600, 0o700},
                 "binary overlay file digest/mode mismatch")
            contents[member.name] = data
    need(set(contents) == set(expected), "binary overlay files missing")
    return contents


def locked_inputs():
    lock = json.loads((ROOT / "document-channel-lock.json").read_text())
    source = (ROOT / "document-channel-base.tar.gz").read_bytes()
    patch = ROOT / "document-channel.patch"
    need(hashlib.sha256(source).hexdigest() == lock["base_archive_sha256"], "sandbox source archive digest mismatch")
    need(hashlib.sha256(patch.read_bytes()).hexdigest() == lock["patch_sha256"], "sandbox patch digest mismatch")
    locked_extra(lock)
    entries = set()
    contents = {}
    with tarfile.open(fileobj=io.BytesIO(source), mode="r:gz") as archive:
        total = 0
        for member in archive:
            name = PurePosixPath(member.name)
            need(member.isfile() and not name.is_absolute() and name.parts and all(part not in {".",".."} for part in name.parts), "unsafe sandbox archive path/type")
            need(member.name not in entries and member.size >= 0, "duplicate sandbox source path")
            entries.add(member.name)
            total += member.size
            need(total <= 128 * 1024 * 1024, "sandbox source archive expansion limit")
            need(member.name in lock["base_files"] or member.name == "lomcp-source-snapshot.json", "unlisted sandbox source file")
            data = archive.extractfile(member).read()
            expected = lock["base_files"].get(member.name)
            if expected:
                need(hashlib.sha256(data).hexdigest() == expected, "sandbox source file digest mismatch")
            contents[member.name] = data
    need(entries == set(lock["base_files"]) | {"lomcp-source-snapshot.json"}, "missing sandbox source file")
    return lock,contents,patch


def verify_materialized(destination):
    lock,contents,_ = locked_inputs()
    expected = {name:hashlib.sha256(data).hexdigest() for name,data in contents.items()}
    expected.update({name:row["patched_sha256"] for name,row in lock["modified_files"].items()})
    actual = set()
    need(destination.is_dir() and not destination.is_symlink(), "sandbox materialization missing or symlinked")
    for path in destination.rglob("*"):
        need(not path.is_symlink(), "symlink in cached sandbox source")
        if path.is_file():
            name = path.relative_to(destination).as_posix()
            need(name in expected and hashlib.sha256(path.read_bytes()).hexdigest() == expected[name], "cached sandbox source changed: "+name)
            actual.add(name)
    need(actual == set(expected), "cached sandbox source is incomplete")
    return lock


def materialize(destination):
    need(not destination.exists(), "destination already exists; refusing overwrite")
    lock,contents,patch = locked_inputs()
    destination.parent.mkdir(parents=True,exist_ok=True,mode=0o700)
    destination.mkdir(mode=0o700)
    for name, data in contents.items():
        path = destination / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        path.chmod(lock.get("base_modes", {}).get(name, 0o700 if name.endswith(".sh") else 0o600))
    subprocess.run(["patch", "--batch", "--forward", "--fuzz=0", "-p1", "-i", str(patch)], cwd=destination, check=True)
    for name, data in locked_extra(lock).items():
        path = destination / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        path.chmod(lock["extra_files"][name]["mode"])
    for name, digests in lock["modified_files"].items():
        need(hashlib.sha256((destination / name).read_bytes()).hexdigest() == digests["patched_sha256"], "patched sandbox digest mismatch")
    return verify_materialized(destination)


def reusable_materialization():
    lock,_,_ = locked_inputs()
    key = hashlib.sha256((lock["base_archive_sha256"]+lock["patch_sha256"]+
                          lock.get("extra_archive_sha256", "")).encode()).hexdigest()
    destination = ROOT.parents[1]/"test-runtime/sandbox-overlays"/key/"source"
    lock = verify_materialized(destination) if destination.exists() else materialize(destination)
    return destination,lock


def verify_upstream_if_present(lock):
    location = os.environ.get("LOMCP_SANDBOX_RELEASE_SOURCE") or lock.get("source_directory")
    if not location:
        return False
    source = Path(location)
    if not source.is_dir():
        return False
    from snapshot_sandbox import selected_paths
    names = {path.relative_to(source).as_posix() for path in selected_paths(source)}
    need(names == set(lock["base_files"]), "upstream sandbox source set changed; review/rebase the captured latest baseline")
    for name,digest in lock["base_files"].items():
        need(hashlib.sha256((source/name).read_bytes()).hexdigest() == digest, "upstream sandbox changed: "+name)
    return True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, required=True)
    args = parser.parse_args()
    materialize(args.destination)
    print("sandbox overlay materialized; original working tree was not modified")
