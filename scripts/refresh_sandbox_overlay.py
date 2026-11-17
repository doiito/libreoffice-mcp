#!/usr/bin/env python3
"""Refresh a reviewed sandbox overlay against its immutable captured base.

The user-specified original sandbox directory is never read or modified here.
Only the explicit development copy and the already locked source archive enter
the patch. Deleting baseline files is refused to preserve unrelated features.
"""
import argparse
import difflib
import gzip
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import tarfile

ROOT = Path(__file__).resolve().parents[1]/"integration/osv-sandbox"


def need(condition, message):
    if not condition:
        raise ValueError(message)


def refresh(worktree):
    worktree = worktree.resolve(strict=True)
    need(worktree.is_relative_to(ROOT.parents[1]), "reusable sandbox development copy must be inside this project")
    lock = json.loads((ROOT/"document-channel-lock.json").read_text())
    archive = (ROOT/"document-channel-base.tar.gz").read_bytes()
    need(hashlib.sha256(archive).hexdigest() == lock["base_archive_sha256"], "base archive changed")
    before = {}
    total = 0
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as source:
        for member in source:
            parts = PurePosixPath(member.name)
            need(member.isfile() and not parts.is_absolute() and all(p not in {".", ".."} for p in parts.parts), "unsafe baseline entry")
            if member.name == "lomcp-source-snapshot.json":
                continue
            need(member.name in lock["base_files"] and member.name not in before, "unexpected baseline file")
            total += member.size
            need(0 <= member.size and total <= 128*1024*1024, "baseline expansion limit")
            data = source.extractfile(member).read()
            need(hashlib.sha256(data).hexdigest() == lock["base_files"][member.name], "baseline source digest changed")
            before[member.name] = data
    need(set(before) == set(lock["base_files"]), "baseline files missing")
    names = set(before)
    for prefix in ["internal/sandbox", "cmd/osv-sandboxd", "cmd/osv-sandbox-launcher", "cmd/osv-artifact-manifest", "cmd/osv-sbom", "linux-guest/src"]:
        for path in (worktree/prefix).rglob("*"):
            if path.is_file() and path.suffix in {".go", ".rs"}:
                names.add(path.relative_to(worktree).as_posix())
    # The document routes extend the upstream generated OpenAPI contract. The
    # extension is an input to its Go generator, so it must be present in a
    # materialized source tree even though it is neither Go nor Rust source.
    document_extension = worktree/"api/contracts/document-extension.json"
    need(document_extension.is_file() and not document_extension.is_symlink(),
         "document OpenAPI extension missing from development source")
    names.add(document_extension.relative_to(worktree).as_posix())
    # The release source vendors its build tools and dependencies. New crates
    # needed by the document channel must travel with the patch, while binary
    # generated protobuf descriptors cannot be represented by a text diff.
    vendor = worktree/"assets/build/cargo-vendor"
    for path in vendor.rglob("*"):
        if path.is_file():
            names.add(path.relative_to(worktree).as_posix())
    chunks, modified, extras = [], {}, {}
    for name in sorted(names):
        path = worktree/name
        need(path.is_file() and not path.is_symlink(), "missing/symlink development source: "+name)
        data = path.read_bytes()
        need(len(data) <= 64*1024*1024, "development source size limit")
        previous = before.get(name, b"")
        if previous == data:
            continue
        if name.startswith("assets/build/cargo-vendor/") and name not in before:
            extras[name] = data
        else:
            try:
                old_text, new_text = previous.decode("utf-8"), data.decode("utf-8")
                if b"\0" in previous or b"\0" in data:
                    raise UnicodeError("binary file")
            except UnicodeError:
                extras[name] = data
            else:
                chunks.extend(difflib.unified_diff(old_text.splitlines(keepends=True), new_text.splitlines(keepends=True), fromfile="a/"+name if name in before else "/dev/null", tofile="b/"+name, n=3))
        modified[name] = {"base_sha256":lock["base_files"].get(name), "patched_sha256":hashlib.sha256(data).hexdigest()}
    patch = "".join(chunks).encode()
    need(patch and modified, "empty overlay")
    extra_file = ROOT/"document-channel-extra.tar.gz"
    if extras:
        need(sum(map(len, extras.values())) <= 256*1024*1024,
             "binary overlay expansion limit")
        raw = io.BytesIO()
        extra_modes = {}
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as archive:
            for name, data in sorted(extras.items()):
                mode = 0o700 if (worktree/name).stat().st_mode & 0o111 else 0o600
                info = tarfile.TarInfo(name)
                info.size, info.mode, info.mtime, info.uid, info.gid = len(data), mode, 0, 0, 0
                archive.addfile(info, io.BytesIO(data))
                extra_modes[name] = mode
        compressed = gzip.compress(raw.getvalue(), mtime=0)
        need(len(compressed) <= 128*1024*1024, "binary overlay archive too large")
        extra_file.write_bytes(compressed)
        lock["extra_archive_sha256"] = hashlib.sha256(compressed).hexdigest()
        lock["extra_files"] = {name:{"sha256":hashlib.sha256(data).hexdigest(),"mode":extra_modes[name]}
                               for name,data in sorted(extras.items())}
    else:
        lock.pop("extra_archive_sha256", None)
        lock.pop("extra_files", None)
        extra_file.unlink(missing_ok=True)
    lock.update(patch_sha256=hashlib.sha256(patch).hexdigest(), modified_files=modified, development_worktree=worktree.relative_to(ROOT.parents[1]).as_posix(),
                scope="durable document broker, root-authenticated Unix/HTTP streaming API and guest artifact/cleanup channel; MCP provider and real Firecracker/LO acceptance pending")
    (ROOT/"document-channel.patch").write_bytes(patch)
    (ROOT/"document-channel-lock.json").write_text(json.dumps(lock, indent=2)+"\n")
    return {"patch_sha256":lock["patch_sha256"], "modified_files":len(modified), "extra_files":len(extras)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worktree", type=Path, required=True)
    print(json.dumps(refresh(parser.parse_args().worktree)))
