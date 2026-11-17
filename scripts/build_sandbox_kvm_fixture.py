#!/usr/bin/env python3
"""Build a reproducible, isolated x64 Firecracker document-channel fixture.

This creates an acceptance candidate only. The LO/provider release gate stays
separate, and this script never touches the upstream sandbox or remote host.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
from pathlib import PurePosixPath
import shutil
import subprocess
import tarfile

from apply_sandbox_overlay import ROOT as INTEGRATION, reusable_materialization

ROOT = INTEGRATION.parents[1]
FIXTURE = ROOT / "integration/osv-sandbox/fixtures/document_kvm_acceptance_test.go"
DEFAULT_OUTPUT = ROOT / "test-runtime/kvm-acceptance/current"


def sha(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def run(*argv: str, cwd: Path | None = None, env: dict[str, str] | None = None) -> None:
    subprocess.run(argv, cwd=cwd, env=env, check=True, timeout=600)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--rootfs", type=Path, required=True)
    parser.add_argument("--remote-base", type=PurePosixPath, default=PurePosixPath("/var/tmp/lomcp-acceptance"))
    args = parser.parse_args()
    output = args.output.resolve()
    if not output.is_relative_to((ROOT / "test-runtime").resolve()):
        parser.error("output must be under project test-runtime")
    if output.exists() and any(output.iterdir()):
        parser.error("output is not empty; choose a new test-runtime directory to preserve the prior candidate")
    if not args.remote_base.is_absolute() or ".." in args.remote_base.parts:
        parser.error("remote base must be an absolute path without traversal")
    source, lock = reusable_materialization()
    for path in (FIXTURE, args.kernel, args.rootfs):
        if not path.is_file() or path.is_symlink():
            parser.error(f"required regular input is unavailable: {path}")
    output.mkdir(parents=True, exist_ok=True)
    artifacts = output / "artifacts"
    artifacts.mkdir(exist_ok=True)
    kernel = artifacts / "kernel"
    rootfs = artifacts / "rootfs.ext4"
    shutil.copyfile(args.kernel, kernel)
    shutil.copyfile(args.rootfs, rootfs)

    cargo_target = output / "cargo-target"
    run(
        "cargo", "+1.98.1", "build", "--manifest-path", str(source / "linux-guest/Cargo.toml"),
        "--locked", "--offline", "--release", "--features", "mimalloc", "--target",
        "x86_64-unknown-linux-musl", "--target-dir", str(cargo_target),
    )
    guest = cargo_target / "x86_64-unknown-linux-musl/release/agent-init"
    run("debugfs", "-w", "-R", "rm /sbin/agent-init", str(rootfs))
    run("debugfs", "-w", "-R", f"write {guest} /sbin/agent-init", str(rootfs))
    run("debugfs", "-w", "-R", "set_inode_field /sbin/agent-init mode 0100755", str(rootfs))
    run("e2fsck", "-fn", str(rootfs))
    embedded = output / "embedded-agent-init"
    run("debugfs", "-R", f"dump /sbin/agent-init {embedded}", str(rootfs))
    if sha(embedded) != sha(guest):
        raise ValueError("rootfs guest bytes differ from the locked build")
    embedded.unlink()

    remote = str(args.remote_base / f"osv-offline-validation-lomcp-{lock['source_tree_sha256'][:8]}")
    config = {
        "listen": "127.0.0.1:18591",
        "artifact_root": f"{remote}/artifacts",
        "run_root": f"{remote}/run",
        "backend": "firecracker-linux",
        "hypervisor_path": "/usr/local/bin/firecracker",
        "jailer": {
            "path": "/usr/local/bin/jailer", "uid": 65534, "gid": 65534,
            "cgroup_version": 2, "parent_cgroup": f"lomcp-acceptance-{lock['source_tree_sha256'][:8]}",
            "memory_overhead_mib": 128, "no_file_limit": 128,
        },
        "linux_guest": {"scratch_mib": 256, "vsock_port": 5000, "mkfs_path": "/usr/sbin/mkfs.ext4"},
        "kernel": {"path": "kernel", "sha256": sha(kernel)},
        "image": {"path": "rootfs.ext4", "sha256": sha(rootfs), "format": "raw"},
        "allowed_entrypoints": ["/bin/sh", "/bin/echo", "/bin/cat"],
        "defaults": {"memory_mib": 256, "vcpus": 1, "timeout_ms": 30000},
        "limits": {"max_concurrent": 4, "min_memory_mib": 128, "max_memory_mib": 1024,
                   "max_vcpus": 2, "max_timeout_ms": 60000, "max_output_bytes": 1048576},
    }
    config_path = output / "config.json"
    config_path.write_text(json.dumps(config, indent=2) + "\n")
    overlay = output / "go-overlay.json"
    overlay.write_text(json.dumps({"Replace": {
        str(source / "internal/sandbox/document_kvm_acceptance_test.go"): str(FIXTURE)
    }}, indent=2) + "\n")
    binary = output / "sandbox-document.test"
    env = os.environ.copy()
    env["GOTOOLCHAIN"] = "local"
    env["GOFLAGS"] = "-buildvcs=false"
    env["GOMODCACHE"] = str(ROOT / "test-runtime/go-mod-cache")
    env["GOPROXY"] = "off"
    env.setdefault("GOCACHE", str(ROOT / "test-runtime/go-cache"))
    run("go", "test", "-c", "-overlay", str(overlay), "-o", str(binary), "./internal/sandbox",
        cwd=source, env=env)
    bundle = output / "upload.tar.gz"
    with tarfile.open(bundle, "w:gz") as archive:
        for name in ("config.json", "sandbox-document.test", "artifacts/kernel", "artifacts/rootfs.ext4"):
            archive.add(output / name, arcname=name)
    report = {
        "schema_version": 1, "scope": "remote KVM component fixture; no LO or production release",
        "source_tree_sha256": lock["source_tree_sha256"], "patch_sha256": lock["patch_sha256"],
        "fixture_sha256": sha(FIXTURE), "guest_sha256": sha(guest),
        "kernel_sha256": sha(kernel), "rootfs_sha256": sha(rootfs),
        "test_binary_sha256": sha(binary), "bundle_sha256": sha(bundle),
        "remote_directory": remote, "production_release": False,
    }
    (output / "build-report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
