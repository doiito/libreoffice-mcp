#!/usr/bin/env python3
"""Pinned doc-graph toolchain checks and real dual-architecture application builds.

This command builds/verifies application ELF files. Full offline installation,
sandbox runtime closure, licenses and production release gates remain separate.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
BASELINE = ROOT / "deploy/offline/parent-toolchain.json"
ARCHES = {"x86_64":("x86_64-unknown-linux-musl",62,"x86_64-linux-musl"), "aarch64":("aarch64-unknown-linux-musl",183,"aarch64-linux-musl")}


def need(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def source_revision():
    digest = hashlib.sha256()
    paths = [ROOT/"Cargo.toml", ROOT/"Cargo.lock", BASELINE,
             ROOT/"deploy/offline/metadata-schema.json", ROOT/"scripts/offline_release.py"]
    paths += [path for path in (ROOT/"crates").rglob("*") if path.is_file() and (path.suffix in {".rs",".sql",".json"} or path.name == "Cargo.toml")]
    paths += [path for path in (ROOT/"prompts").rglob("*") if path.is_file()]
    for path in sorted(paths):
        digest.update(path.relative_to(ROOT).as_posix().encode()+b"\0")
        digest.update(bytes.fromhex(sha(path)))
    return digest.hexdigest()


def verify_build(manifest, arch):
    record = json.loads(manifest.read_text())
    need(record["source_revision"] == source_revision(), "application build is stale for current sources")
    need(record["cargo_lock_sha256"] == sha(ROOT/"Cargo.lock"), "application lock mismatch")
    artifact = next((row for row in record["artifacts"] if row["architecture"] == arch), None)
    need(artifact is not None and sha(Path(artifact["binary"])) == artifact["sha256"], "build artifact missing or changed")
    return artifact


def output(command, env=None):
    return subprocess.check_output([str(v) for v in command], text=True, env=env).strip()


def check_toolchain(parent, builder, host_gcc):
    baseline = json.loads(BASELINE.read_text())
    for relative, expected in baseline["reference_sha256"].items():
        path = parent / relative
        need(path.is_file() and sha(path) == expected, "parent toolchain reference changed or missing: " + relative)
    need(re.search(r'^channel\s*=\s*"1\.98\.1"', (parent / "udkp/rust-toolchain.toml").read_text(), re.M), "parent Rust version drift")
    rust_version = output(["rustc", "+1.98.1", "--version"])
    need(rust_version.startswith("rustc 1.98.1 "), "Rust 1.98.1 required")
    compilers = {}
    for name in ("rustc", "cargo"):
        path = Path(output(["rustup", "which", "--toolchain", "1.98.1", name]))
        compilers[name] = {"path":str(path), "sha256":sha(path)}
    for name in ("gcc", "g++"):
        path = host_gcc / "bin" / name
        need(path.is_file() and output([path,"-dumpfullversion"]) == "14.2.0", "host GCC 14.2.0 required")
        compilers["host_"+name] = {"path":str(path), "sha256":sha(path)}
    for arch, (target, _, triple) in ARCHES.items():
        prefix = builder / triple / "bin" / triple
        for name in ("gcc", "g++", "ar", "readelf", "strip"):
            path = Path(str(prefix) + "-" + name)
            need(path.is_file() and os.access(path, os.X_OK), "cross tool missing: " + str(path))
            compilers[arch+"_"+name] = {"path":str(path), "sha256":sha(path)}
        need(output([str(prefix)+"-gcc", "-dumpfullversion"]) == "14.2.0", "cross GCC version drift")
        need(output([str(prefix)+"-gcc", "-dumpmachine"]) == triple, "cross compiler architecture drift")
        libdir = Path(output(["rustc", "+1.98.1", "--target", target, "--print", "target-libdir"]))
        need(any(libdir.glob("libcore-*.rlib")) and any(libdir.glob("libstd-*.rlib")), "Rust target standard library missing: " + target)
    return {"schema_version":1, "rust":rust_version, "gcc":"14.2.0", "targets":[v[0] for v in ARCHES.values()], "compilers":compilers, "reference_sha256":baseline["reference_sha256"]}


def verify_elf(path, arch, readelf):
    with path.open("rb") as source:
        header = source.read(64)
    need(len(header) == 64 and header[:6] == b"\x7fELF\x02\x01", "expected little-endian ELF64")
    machine = struct.unpack_from("<H", header, 18)[0]
    need(machine == ARCHES[arch][1], "ELF architecture mismatch")
    env = dict(os.environ, LC_ALL="C")
    program = output([readelf,"-l",path], env)
    dynamic = output([readelf,"-d",path], env)
    need("INTERP" not in program and "NEEDED" not in dynamic, "application must be static with no runtime loader/dependency")
    need("libc.so.6" not in dynamic and "ld-linux" not in program, "glibc dependency forbidden")
    return {"architecture":arch, "machine":machine, "static":True, "sha256":sha(path), "size_bytes":path.stat().st_size}


def build(args, toolchain):
    revision = source_revision()
    arches = list(ARCHES) if args.arch == "all" else [args.arch]
    args.output.mkdir(parents=True, exist_ok=True)
    target_dir = args.output / "target"
    env = dict(os.environ)
    env.update({"CARGO_TARGET_DIR":str(target_dir.resolve()), "CC":str(args.host_gcc/"bin/gcc"), "CXX":str(args.host_gcc/"bin/g++"), "CARGO_NET_OFFLINE":"true"})
    env["RUSTC"] = toolchain["compilers"]["rustc"]["path"]
    for name in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(name, None)
    # Build-time networking is prohibited. Dependencies must already be supplied
    # by a reviewed Cargo cache/vendor tree; no automatic fetch fallback.
    records = []
    for arch in arches:
        target, _, triple = ARCHES[arch]
        prefix = args.builder / triple / "bin" / triple
        key = target.replace("-", "_")
        env.update({"CC_"+key:str(prefix)+"-gcc", "CXX_"+key:str(prefix)+"-g++", "AR_"+key:str(prefix)+"-ar", "CARGO_TARGET_"+key.upper()+"_LINKER":str(prefix)+"-gcc", "RUSTFLAGS":"-C target-feature=+crt-static"})
        need(1 <= args.jobs <= 16, "build jobs must be between 1 and 16")
        command = ["cargo", "+1.98.1", "build", "--manifest-path", str(ROOT/"Cargo.toml"), "--offline", "--locked", "--release", "--jobs", str(args.jobs), "--target", target, "-p", "lomcp-cli", "-p", "lomcp-installer"]
        subprocess.run(command, cwd=ROOT, env=env, check=True)
        binary = target_dir / target / "release/lomcp"
        result = verify_elf(binary, arch, Path(str(prefix)+"-readelf"))
        result.update({"binary":str(binary.resolve()), "target":target, "command":command})
        installer = binary.with_name("lomcp-install")
        result["installer"] = {**verify_elf(installer, arch, Path(str(prefix)+"-readelf")), "binary":str(installer.resolve())}
        records.append(result)
    need(source_revision() == revision, "sources changed during multi-architecture build")
    record = {"schema_version":1, "scope":"application-cross-build-only", "source_revision":revision, "started_from_parent_toolchain":toolchain, "artifacts":records, "full_offline_install_verified":False, "built_at":datetime.now(timezone.utc).isoformat(), "cargo_lock_sha256":sha(ROOT/"Cargo.lock")}
    manifest = args.output / "application-build.json"
    manifest.write_text(json.dumps(record, ensure_ascii=False, indent=2)+"\n")
    return record


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["check-toolchain", "build"])
    parser.add_argument("--parent", type=Path, default=Path(os.environ.get("LOMCP_DOC_GRAPH_SOURCE", str(ROOT.parent))))
    parser.add_argument("--builder", type=Path, default=Path("/base-devp/rust-builder-linux-musl-14.2.0"))
    parser.add_argument("--host-gcc", type=Path, default=Path("/usr/local/gcc-14.2.0"))
    parser.add_argument("--arch", choices=["all",*ARCHES], default="all")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--output", type=Path, default=ROOT/"test-results/offline-build")
    args = parser.parse_args()
    try:
        toolchain = check_toolchain(args.parent, args.builder, args.host_gcc)
        result = build(args, toolchain) if args.command == "build" else toolchain
        print(json.dumps(result, ensure_ascii=False, indent=2))
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print("offline release failed: " + str(error), file=sys.stderr)
        raise SystemExit(1)
