#!/usr/bin/env python3
"""Create a reviewable GitHub source snapshot without local acceptance data.

The destination must be new and remain under this project's test-runtime. The
snapshot is intentionally separate from the working tree: raw reports and user
templates never enter a Git index, even if a caller later runs `git add .`.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import tarfile

ROOT = Path(__file__).resolve().parents[1]
PRIVATE_DIRS = {
    ".git", ".agents", ".aws", ".codex", ".venv-agent", "target",
    "test-runtime", "test-results", "node_modules", "__pycache__",
    "docs/testing/evidence", "docs/testing/reference", "docs/testing/history",
    "integration/osv-sandbox/history", "tests/word_samples",
}
PRIVATE_FILES = {"tests/word_samples.manifest.json"}
PRIVATE_SUFFIXES = {".docx", ".odt", ".xlsx", ".pdf", ".p12", ".pfx",
                    ".sqlite", ".db", ".log", ".run", ".pyc", ".tmp"}
IPV4 = re.compile(rb"(?<![0-9.])(?:\d{1,3}\.){3}\d{1,3}(?![0-9.])")
PRIVATE_KEY = re.compile(rb"-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----")
LOCAL_PATH = re.compile(rb"/dev" + rb"-data/ai-test/project_report/|/home/[A-Za-z][A-Za-z0-9_-]*/")
PRIVATE_HOST = re.compile(rb"(?i)\b(?:nas|intranet)\.[A-Za-z0-9.-]+\b")


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def public_test_certificate(path: str) -> bool:
    return path.startswith("crates/lo-bridge/tests/fixtures/tls/") and path.endswith(".pem")


def excluded(path: str, directory: bool) -> bool:
    if any(part in {"node_modules", "__pycache__", "target"} or part.startswith(".venv")
           for part in Path(path).parts):
        return True
    if path in PRIVATE_DIRS or path in PRIVATE_FILES:
        return True
    if any(path == prefix or path.startswith(prefix + "/") for prefix in PRIVATE_DIRS):
        return True
    if directory:
        return False
    name = Path(path).name
    if name.startswith(".env") or Path(name).suffix.lower() in PRIVATE_SUFFIXES:
        return True
    if Path(name).suffix.lower() in {".pem", ".key"} and not public_test_certificate(path):
        return True
    return False


def copy_source(destination: Path) -> int:
    count = 0
    for current, dirs, files in os.walk(ROOT, followlinks=False):
        base = Path(current)
        dirs[:] = sorted(d for d in dirs
                         if not excluded((base / d).relative_to(ROOT).as_posix(), True))
        for name in sorted(files):
            source = base / name
            relative = source.relative_to(ROOT).as_posix()
            if excluded(relative, False):
                continue
            if source.is_symlink() or not source.is_file():
                raise ValueError("publication source contains a symlink or special file: " + relative)
            target = destination / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, target)
            count += 1
    return count


def public_evidence(destination: Path) -> int:
    source = ROOT / "docs/testing/evidence"
    target = destination / "docs/testing/evidence"
    target.mkdir(parents=True, exist_ok=True)
    count = 0
    for report in sorted(source.glob("*.json")):
        raw = report.read_bytes()
        json.loads(raw)
        summary = {
            "schema_version": 1,
            "publication": "redacted-local-evidence-digest",
            "full_report_sha256": sha(raw),
            "note": "Local acceptance details are withheld; this digest is not independent test proof.",
        }
        (target / report.name).write_text(json.dumps(summary, indent=2) + "\n")
        count += 1
    return count


def sanitize_sandbox_archive(destination: Path) -> None:
    integration = destination / "integration/osv-sandbox"
    archive_path = integration / "document-channel-base.tar.gz"
    lock_path = integration / "document-channel-lock.json"
    lock = json.loads(lock_path.read_text())
    members = []
    with tarfile.open(archive_path, "r:gz") as original:
        for item in original:
            if not item.isfile():
                raise ValueError("sandbox archive contains non-file")
            data = original.extractfile(item).read()
            if item.name == "docs/contracts/preview-v1.md":
                data = PRIVATE_HOST.sub(b"example.invalid", data)
                lock["base_files"][item.name] = sha(data)
            elif PRIVATE_HOST.search(data) and b"\x00" not in data:
                raise ValueError("private host in sandbox source: " + item.name)
            members.append((item.name, item.mode, data))
    tree = sha(json.dumps(lock["base_files"], sort_keys=True, separators=(",", ":")).encode())
    lock["source_tree_sha256"] = tree
    lock["source"] = "publicly redacted source snapshot; see docs/testing/PUBLICATION.md"
    raw = io.BytesIO()
    seen = False
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as revised:
        for name, mode, data in members:
            if name == "lomcp-source-snapshot.json":
                snapshot = json.loads(data)
                snapshot["source_directory"] = ""
                snapshot["sha256"] = lock["base_files"]
                snapshot["source_tree_sha256"] = tree
                data = (json.dumps(snapshot, indent=2) + "\n").encode()
                seen = True
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.mtime = len(data), mode, 0
            info.uid = info.gid = 0
            revised.addfile(info, io.BytesIO(data))
    if not seen:
        raise ValueError("sandbox snapshot manifest missing")
    compressed = gzip.compress(raw.getvalue(), mtime=0)
    archive_path.write_bytes(compressed)
    lock["source_directory"] = ""
    lock.pop("development_worktree", None)
    lock["base_archive_sha256"] = sha(compressed)
    lock_path.write_text(json.dumps(lock, indent=2) + "\n")
    catalogue_path = destination / "docs/contracts/sandbox-document-v1.catalog.json"
    catalogue = json.loads(catalogue_path.read_text())
    if catalogue["base_archive_sha256"] != sha((ROOT / "integration/osv-sandbox/document-channel-base.tar.gz").read_bytes()):
        raise ValueError("sandbox source catalogue was stale before publication")
    catalogue["base_archive_sha256"] = lock["base_archive_sha256"]
    catalogue["source_tree_sha256"] = tree
    catalogue_path.write_text(json.dumps(catalogue, ensure_ascii=False, indent=2) + "\n")


def inspect(destination: Path) -> tuple[int, int]:
    files = 0
    total = 0
    for path in destination.rglob("*"):
        if path.is_symlink():
            raise ValueError("publication contains symlink: " + str(path.relative_to(destination)))
        if not path.is_file():
            continue
        relative = path.relative_to(destination).as_posix()
        data = path.read_bytes()
        files += 1
        total += len(data)
        if PRIVATE_KEY.search(data) and not public_test_certificate(relative):
            raise ValueError("private key material outside deterministic public test fixture: " + relative)
        if LOCAL_PATH.search(data):
            raise ValueError("private local path in publication: " + relative)
        if PRIVATE_HOST.search(data):
            raise ValueError("private host name in publication: " + relative)
        for match in IPV4.finditer(data):
            try:
                address = ipaddress.ip_address(match.group().decode("ascii"))
            except ValueError:
                continue
            if address.is_global:
                raise ValueError("public IP address in publication: " + relative)
    return files, total


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, required=True)
    args = parser.parse_args()
    destination = args.destination.resolve()
    runtime = (ROOT / "test-runtime").resolve()
    if not destination.is_relative_to(runtime) or destination == runtime:
        parser.error("destination must be a new subdirectory of project test-runtime")
    if destination.exists():
        parser.error("destination already exists")
    destination.mkdir(parents=True, mode=0o700)
    copied = copy_source(destination)
    redacted = public_evidence(destination)
    sanitize_sandbox_archive(destination)
    files, size = inspect(destination)
    print(json.dumps({"destination": str(destination), "copied_files": copied,
                      "redacted_evidence": redacted, "public_files": files,
                      "public_bytes": size}, indent=2))


if __name__ == "__main__":
    main()
