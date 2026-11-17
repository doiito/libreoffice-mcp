#!/usr/bin/env python3
"""Build the actual TLS client tests with the parent multiarch toolchain.

ARM runs as real AArch64 machine code under QEMU user emulation, including TLS
and filesystem behavior. This is neither a VM/LO backend nor ARM hardware proof.
"""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess

from offline_release import ROOT, ARCHES, check_toolchain, verify_elf, need, sha
from verify_document_client import rust_inputs


def run(args):
    provenance = check_toolchain(args.parent, args.builder, args.host_gcc)
    source = rust_inputs()
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(ROOT/"test-runtime/document-client-target"),
               CC=str(args.host_gcc/"bin/gcc"), CXX=str(args.host_gcc/"bin/g++"), RUSTC=provenance["compilers"]["rustc"]["path"])
    env.setdefault("CARGO_HOME", str(ROOT/"test-runtime/cargo-home"))
    env.setdefault("CCACHE_DIR", str(ROOT/"test-runtime/ccache"))
    for name in ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP", "CARGO_ENCODED_RUSTFLAGS"]:
        env.pop(name, None)
    records = []
    for arch in list(ARCHES) if args.arch == "all" else [args.arch]:
        target, _, triple = ARCHES[arch]
        prefix = args.builder/triple/"bin"/triple
        key = target.replace("-", "_")
        env.update({"CC_"+key:str(prefix)+"-gcc", "CXX_"+key:str(prefix)+"-g++", "AR_"+key:str(prefix)+"-ar",
                    "CARGO_TARGET_"+key.upper()+"_LINKER":str(prefix)+"-gcc", "RUSTFLAGS":"-C target-feature=+crt-static"})
        command = ["cargo", "+1.98.1", "test", "-p", "lo-bridge", "--tests", "--no-run", "--release", "--offline", "--locked", "--jobs", "2", "--target", target, "--message-format=json"]
        completed = subprocess.run(command, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, check=True)
        binaries = []
        for line in completed.stdout.splitlines():
            row = json.loads(line)
            if row.get("reason") == "compiler-artifact" and row.get("executable") and row["target"]["name"] in {"document_contract", "document_transport"}:
                path = Path(row["executable"])
                artifact = verify_elf(path, arch, Path(str(prefix)+"-readelf"))
                invocation = [str(path)]
                if arch == "aarch64":
                    need(args.qemu.is_file(), "provide the reviewed QEMU user emulator path")
                    invocation.insert(0, str(args.qemu))
                result = subprocess.run(invocation, cwd=ROOT, env=env, text=True, capture_output=True, timeout=120)
                print(result.stdout, end="")
                need(result.returncode == 0, "client architecture tests failed: "+result.stderr[-2000:])
                artifact.update({"test":row["target"]["name"],"binary":str(path),"command":invocation,"status":"passed"})
                binaries.append(artifact)
        need(len(binaries) == 2, "missing actual contract/TLS test executables")
        records.append({"architecture":arch,"executor":"native" if arch == "x86_64" else "qemu-user-aarch64","tests":binaries,"build_command":command})
    need(rust_inputs() == source, "client sources changed during architecture verification")
    result = {"schema_version":1,"status":"passed","scope":"static client contract and real TLS/HTTP tests; no Firecracker/LO/ARM hardware claim", "recorded_at":datetime.now(timezone.utc).isoformat(),
              "rust_client_source_sha256":source,"cargo_lock_sha256":sha(ROOT/"Cargo.lock"),"toolchain":provenance,"architectures":records,
              "qemu":None if args.arch == "x86_64" else {"sha256":sha(args.qemu),"version":subprocess.check_output([str(args.qemu),"--version"],text=True).splitlines()[0]},
              "production_release":False,"arm_hardware_required":False}
    output = args.result if args.result.is_absolute() else ROOT / args.result
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(result, indent=2)+"\n")
    print("client dual architecture result: "+str(output.relative_to(ROOT)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--parent", type=Path, default=Path(os.environ.get("LOMCP_DOC_GRAPH_SOURCE", str(ROOT.parent))))
    parser.add_argument("--builder", type=Path, default=Path("/base-devp/rust-builder-linux-musl-14.2.0"))
    parser.add_argument("--host-gcc", type=Path, default=Path("/usr/local/gcc-14.2.0"))
    parser.add_argument("--qemu", type=Path, default=Path(os.environ.get("LOMCP_QEMU_AARCH64", str(ROOT/"test-runtime/tools/qemu-aarch64-static"))))
    parser.add_argument("--arch", choices=["all", *ARCHES], default="all")
    parser.add_argument("--result", type=Path, default=ROOT/"test-results/document-client/architectures.json")
    run(parser.parse_args())
