#!/usr/bin/env python3
"""Capture reviewed sandbox build inputs without modifying its working tree."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess


def selected_paths(source):
    paths = [source / "go.mod", source / "LICENSE"]
    # linux-guest/Cargo.toml uses ../runtime-allocator as a local path crate.
    # Freeze its Rust source and lockfile with the guest, or the materialized
    # latest source cannot reproduce an offline build.
    for directory in ["internal", "cmd", "linux-guest", "runtime-allocator"]:
        paths += [path for path in (source / directory).rglob("*") if path.is_file() and "target" not in path.relative_to(source).parts and (path.suffix in {".go", ".rs", ".toml", ".lock"} or path.relative_to(source).as_posix().startswith("linux-guest/rootfs/"))]
    paths += [path for path in (source / "internal").rglob("*")
              if path.is_file() and "testdata" in path.relative_to(source).parts]
    # The SBOM and offline bundle verify these pinned trust roots at build
    # time. Capturing only Go/Rust sources leaves the staged tree untestable.
    paths += [path for path in (source / "assets/trust").rglob("*") if path.is_file()]
    paths += [path for path in (source / "tests/fixtures").rglob("*") if path.is_file()]
    # Go integration tests launch the Python/Node SDK probes and compile C
    # shims. Freeze those source files with the Go tests so the materialized
    # snapshot can run its full test suite without reading the live tree.
    for directory in (".cargo", "scripts", "sdk", "guest-sdk", "tests", "vendor",
                      "api/contracts", "api/control/v1", "docs/contracts", "osv-native/include",
                      "assets/build/schemas/openapi-3.1", "assets/build/protoc",
                      "assets/build/go-tools", "assets/build/cargo-vendor", "deploy/schemas"):
        paths += [path for path in (source / directory).rglob("*")
                  if path.is_file() and not {".git", "target", "__pycache__", "node_modules"}.intersection(path.relative_to(source).parts)
                  and path.suffix not in {".pyc", ".pyo"}]
    paths += [source / "deploy/linux-guest-rootfs.Dockerfile", source / "scripts/build-firecracker-linux-rootfs.sh"]
    # Include the non-Go payloads read by build-offline-release.sh. A source
    # freeze must remain sufficient to rebuild its signed offline bundle.
    for relative in ["go.sum", "RELEASE-QUALIFICATION.json", "RELEASE-SOURCE.json", "RELEASE-SOURCE-COMPLETION.json", "deploy/install-production.sh", "scripts/production-preflight.sh", "scripts/build-offline-release.sh", "deploy/offline-mkfs.Dockerfile", "deploy/osv-native-builder.Dockerfile",
                     "docs/PRODUCTION.zh-CN.md", "sdk/python/README.md", "sdk/python/osv_sandbox_client.py",
                     "sdk/node/README.md", "sdk/node/index.js", "sdk/node/index.d.ts", "sdk/node/package.json"]:
        if (source/relative).is_file():
            paths.append(source/relative)
    paths += [path for path in (source/"deploy/systemd").glob("*.service") if path.is_file()]
    return sorted(set(paths))


def snapshot(source, destination):
    source = source.resolve(strict=True)
    if destination.exists():
        raise ValueError("snapshot destination must not exist")
    paths = selected_paths(source)
    hashes = {}
    destination.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    destination.mkdir(mode=0o700)
    for path in sorted(set(paths)):
        if path.is_symlink():
            raise ValueError("symlink in sandbox build inputs")
        relative = path.relative_to(source)
        data = path.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        # Preserve executable tool bits, not source ownership or writable modes.
        target.chmod(0o644 if relative.as_posix().startswith("linux-guest/rootfs/")
                     else (0o700 if path.stat().st_mode & 0o111 else 0o600))
        hashes[relative.as_posix()] = digest
    for relative, expected in hashes.items():
        if hashlib.sha256((source / relative).read_bytes()).hexdigest() != expected:
            raise ValueError("sandbox changed while snapshotting; snapshot rejected")
    if selected_paths(source) != paths:
        raise ValueError("sandbox source set changed while snapshotting; snapshot rejected")
    commit = subprocess.check_output(["git", "-C", str(source), "rev-parse", "HEAD"], text=True).strip()
    manifest = {"schema_version":1, "source_directory":str(source), "head":commit, "working_tree_snapshot":True, "sha256":hashes}
    (destination / "lomcp-source-snapshot.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--destination", type=Path, required=True)
    args = parser.parse_args()
    manifest = snapshot(args.source, args.destination)
    print(json.dumps({"snapshot":str(args.destination), "files":len(manifest["sha256"]), "head":manifest["head"]}))
