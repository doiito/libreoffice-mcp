#!/usr/bin/env python3
"""Create self-contained target-native application installers, without downloads.

Production release remains controlled by the complete delivery gate. A package
of the currently implemented application is explicitly marked as a snapshot.
"""
import argparse
import email.parser
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile

from offline_release import ROOT, ARCHES, need, sha, verify_build
from verify_musl_allocator import check_report as check_allocator_report

MAGIC = b"LOMCP_BUNDLE_V1!"
METADATA_SCHEMA = ROOT / "deploy/offline/metadata-schema.json"


def metadata_schema_version():
    policy = json.loads(METADATA_SCHEMA.read_text())
    need(set(policy) == {"schema_version", "metadata_schema_version"}
         and policy["schema_version"] == 1
         and type(policy["metadata_schema_version"]) is int
         and 1 <= policy["metadata_schema_version"] <= 1000,
         "invalid pinned metadata schema declaration")
    source = (ROOT / "crates/job-store/src/store.rs").read_text()
    versions = re.findall(r"^const SCHEMA_VERSION: i64 = ([0-9]+);$", source, re.M)
    need(versions == [str(policy["metadata_schema_version"])],
         "metadata schema declaration differs from current JobStore")
    return policy["metadata_schema_version"]


def encoded(value):
    return (json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2)+"\n").encode()


APPLICATION_FILES = [
    ("examples/agent_mcp.py", "agent/agent_mcp.py"),
    ("examples/agent_document_edit.py", "agent/agent_document_edit.py"),
    ("examples/agent_io_diagnostics.py", "agent/agent_io_diagnostics.py"),
    ("examples/lomcp_io_diagnostics.py", "agent/lomcp_io_diagnostics.py"),
    ("examples/agent-block-edit.example.json", "agent/agent-block-edit.example.json"),
    ("examples/agent-inline-edit.example.json", "agent/agent-inline-edit.example.json"),
    ("examples/agent-requirements.txt", "agent/requirements.txt"),
    ("examples/agent-block-records.example.json", "agent/agent-block-records.example.json"),
    ("examples/agent-image-records.example.json", "agent/agent-image-records.example.json"),
    ("examples/agent-list-records.example.json", "agent/agent-list-records.example.json"),
    ("config/lomcp.example.toml", "config/lomcp.example.toml"),
    ("config/lomcp.s3.example.toml", "config/lomcp.s3.example.toml"),
    ("docs/contracts/document-storage.md", "docs/contracts/document-storage.md"),
    ("docs/contracts/io-activity.md", "docs/contracts/io-activity.md"),
    ("docs/contracts/musl-allocator.md", "docs/contracts/musl-allocator.md"),
    ("docs/contracts/document-operations.md", "docs/contracts/document-operations.md"),
    ("docs/contracts/block-edit.md", "docs/contracts/block-edit.md"),
    ("docs/contracts/inline-edit.md", "docs/contracts/inline-edit.md"),
    ("docs/contracts/mcp-native-v1.md", "docs/contracts/mcp-native-v1.md"),
    ("docs/contracts/template-blocks.md", "docs/contracts/template-blocks.md"),
    ("docs/contracts/images.md", "docs/contracts/images.md"),
    ("docs/contracts/template-lists.md", "docs/contracts/template-lists.md"),
    ("deploy/offline/INSTALL.zh-CN.md", "INSTALL.zh-CN.md"),
    ("Cargo.lock", "provenance/Cargo.lock"),
]


def application_files():
    destinations = {(ROOT/source).resolve(): destination for source,destination in APPLICATION_FILES}
    result = {}
    for source,destination in APPLICATION_FILES:
        path = ROOT/source
        data = path.read_bytes()
        if path.suffix == '.md':
            def link(match):
                label, target = match.groups()
                if target.startswith('#') or re.match(r'^[a-zA-Z][a-zA-Z0-9+.-]*:', target):
                    return match.group(0)
                relative, separator, fragment = target.partition('#')
                included = destinations.get((path.parent/relative).resolve())
                if included:
                    rewritten = os.path.relpath(included, str(Path(destination).parent))
                    return '['+label+']('+rewritten+separator+fragment+')'
                # Development evidence/source is not an installation input.
                # Keep it identifiable without shipping a broken offline link.
                return label+'（源码参考：'+target+'）'
            data = re.sub(r'\[([^\]\n]+)\]\(([^)\n]+)\)', link, data.decode()).encode()
        result[destination] = (data, 0o600)
    return result


def license_material(directory, explicit=None):
    found = []
    for entry in directory.iterdir():
        if entry.name.lower().startswith(("license", "licence", "copying", "notice", "unlicense", "copyright")):
            need(not entry.is_symlink(), "license symlink forbidden")
            found.extend(entry.rglob("*") if entry.is_dir() else [entry])
    if explicit is not None:
        found.append(directory / explicit)
    files = set()
    for path in found:
        need(not path.is_symlink() and path.resolve().is_relative_to(directory.resolve()), "unsafe license path")
        relative = path.relative_to(directory)
        need(".." not in relative.parts, "license path traversal")
        parent = directory
        for part in relative.parts:
            parent = parent / part
            need(not parent.is_symlink(), "license parent symlink forbidden")
        if path.is_file():
            need(path.stat().st_size <= 4*1024*1024, "unsafe license material")
            files.add(path)
    need(len(files) <= 256, "license material count exceeds bound")
    return sorted(files)


def verified_notice(path, directory, archive, label):
    body = path.read_bytes()
    if archive is not None:
        with tarfile.open(archive, "r:gz") as package:
            name = label + "/" + path.relative_to(directory).as_posix()
            entries = [member for member in package.getmembers() if member.name == name]
            need(len(entries) == 1 and entries[0].isfile() and entries[0].size <= 4*1024*1024,
                 "notice missing/unsafe in locked crate archive")
            source = package.extractfile(entries[0])
            need(source is not None, "notice archive entry unreadable")
            with source:
                need(source.read(4*1024*1024+1) == body, "extracted notice differs from locked crate archive")
    return body


def collect_notices(target):
    metadata = json.loads(subprocess.check_output(["cargo", "+1.98.1", "metadata", "--format-version", "1", "--locked", "--offline", "--filter-platform", target], cwd=ROOT))
    packages = {row["id"]:row for row in metadata["packages"]}
    nodes = {row["id"]:row for row in metadata["resolve"]["nodes"]}
    pending = [row["id"] for row in packages.values() if row["name"] in {"lomcp-cli", "lomcp-installer"}]
    selected = set()
    while pending:
        identity = pending.pop()
        if identity in selected:
            continue
        selected.add(identity)
        pending.extend(edge["pkg"] for edge in nodes[identity]["deps"] if any(kind["kind"] != "dev" for kind in edge["dep_kinds"]))
    payload, components = {}, []
    locked = {(row["name"], row["version"]):row.get("checksum") for row in tomllib.loads((ROOT/"Cargo.lock").read_text())["package"]}
    for identity in sorted(selected):
        package = packages[identity]
        directory = Path(package["manifest_path"]).parent if package["source"] else ROOT
        licenses = license_material(directory, package["license_file"])
        if package['name']=='libmimalloc-sys':
            need('v2' in nodes[identity]['features'], 'mimalloc release must use the reviewed v2 implementation')
            licenses.append(directory/'c_src/mimalloc/v2/LICENSE')
        need(licenses and package["license"], "dependency license material missing: "+package["name"])
        label = package["name"]+"-"+package["version"]
        checksum = None
        archive = None
        if package["source"]:
            checksum = locked[(package["name"], package["version"])]
            archive = directory.parents[1].parent/"cache"/directory.parent.name/(label+".crate")
            need(archive.is_file() and sha(archive) == checksum, "dependency archive is absent from the Cargo checksum lock")
        notices = []
        for path in sorted(set(licenses)):
            need(not path.is_symlink() and path.stat().st_size <= 4*1024*1024, "unsafe license material")
            name = "licenses/crates/"+re.sub(r"[^a-zA-Z0-9_.-]", "_", label)+"/"+path.relative_to(directory).as_posix()
            need(name not in payload, "duplicate crate notice path")
            payload[name] = (verified_notice(path, directory, archive, label), 0o600)
            notices.append({"file":name, "sha256":sha(path)})
        components.append({"name":package["name"], "version":package["version"], "license_expression":package["license"], "source":package["source"] or "workspace", "registry_checksum":checksum, "notices":notices})
    rustc = Path(subprocess.check_output(["rustup", "which", "--toolchain", "1.98.1", "rustc"], text=True).strip())
    rust_docs = rustc.parent.parent/"share/doc/rust"
    for path in [rust_docs/"COPYRIGHT-library.html", *sorted((rust_docs/"licenses").glob("*.txt"))]:
        need(path.is_file(), "Rust runtime notice missing")
        payload["licenses/rust/"+path.name] = (path.read_bytes(), 0o600)
    for path in sorted((ROOT/"deploy/offline/licenses").iterdir()):
        if path.is_file():
            payload["licenses/runtime/"+path.name] = (path.read_bytes(), 0o600)
    need("licenses/runtime/MUSL-COPYRIGHT" in payload, "musl notice missing")
    for name in ["COPYING3", "COPYING.RUNTIME"]:
        path = Path("/base-devp/gcc-14.2.0")/name
        need(path.is_file(), "GCC runtime notice missing")
        payload["licenses/gcc/"+name] = (path.read_bytes(), 0o600)
    return payload, components


def wheels(directory, arch):
    lock = (ROOT/"examples/agent-requirements.txt").read_text()
    hashes = set(re.findall(r"--hash=sha256:([a-f0-9]{64})", lock))
    expected = dict(re.findall(r"^([a-z0-9-]+)==([^\s\\]+)", lock, re.M))
    result, components = {}, []
    observed = {}
    normalize = lambda name: re.sub(r"[-_.]+", "-", name).lower()
    for path in sorted(directory.glob("*.whl")):
        need(not path.is_symlink() and sha(path) in hashes, "wheel is absent from the hash lock")
        with zipfile.ZipFile(path) as archive:
            entries = [name for name in archive.namelist() if name.endswith(".dist-info/METADATA")]
            need(len(entries) == 1 and archive.getinfo(entries[0]).file_size <= 1024*1024, "wheel metadata missing or oversized")
            row = email.parser.BytesParser().parsebytes(archive.read(entries[0]))
        name = normalize(row["Name"])
        need(expected.get(name) == row["Version"] and name not in observed, "wheel name/version mismatch or duplicate")
        # The Agent companion requires CPython 3.11 and glibc >= 2.17. Service
        # and installer remain static musl and have no Python dependency.
        tag = path.stem.rsplit("-", 1)[-1]
        need(tag == "any" or (arch in tag and "manylinux" in tag), "wheel target architecture mismatch")
        observed[name] = row["Version"]
        result["agent/wheels/"+path.name] = (path.read_bytes(), 0o600)
        components.append({"name":name, "version":row["Version"], "file":path.name, "sha256":sha(path), "license_material":"embedded .dist-info/licenses or package notices"})
    need(observed == expected, "offline Agent dependency closure is incomplete")
    return result, components


def write_bundle(installer, manifest, payload, destination):
    raw = encoded(manifest)
    need(len(raw) <= 4*1024*1024, "manifest too large")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=destination.parent, prefix=".bundle-", delete=False) as output:
        temporary = Path(output.name)
        try:
            output.write(installer.read_bytes())
            offset = output.tell()
            output.write(raw)
            for entry in manifest["files"]:
                data = payload[entry["path"]][0]
                need(len(data) == entry["size"] and hashlib.sha256(data).hexdigest() == entry["sha256"], "payload changed while packaging")
                output.write(data)
            output.write(MAGIC+struct.pack("<QQ", offset, len(raw))+hashlib.sha256(raw).digest())
            need(output.tell() <= 512*1024*1024, "bundle size limit")
            output.flush()
            os.fsync(output.fileno())
            os.fchmod(output.fileno(), 0o700)
            os.fsync(output.fileno())
            os.link(temporary, destination)  # Never silently overwrite a release.
        finally:
            temporary.unlink(missing_ok=True)
    return {"architecture":manifest["architecture"], "release":manifest["release"], "file":str(destination.resolve()), "sha256":sha(destination), "size_bytes":destination.stat().st_size, "production_release":False}


def package(args, arch):
    artifact = verify_build(args.build_report, arch)
    allocator_report = check_allocator_report(args.allocator_report, args.build_report, arch)
    installer = Path(artifact["installer"]["binary"])
    need(sha(installer) == artifact["installer"]["sha256"], "installer binary changed")
    payload, components = collect_notices(ARCHES[arch][0])
    companion, python_components = wheels(args.wheels/arch, arch)
    payload.update(companion)
    payload["bin/lomcp"] = (Path(artifact["binary"]).read_bytes(), 0o700)
    payload.update(application_files())
    for path in sorted((ROOT/"skills/lomcp").rglob("*")):
        if path.is_file():
            need(not path.is_symlink(), "skill symlink forbidden")
            payload["skills/lomcp/"+path.relative_to(ROOT/"skills/lomcp").as_posix()] = (path.read_bytes(), 0o600)
    build = json.loads(args.build_report.read_text())
    payload["provenance/build.json"] = (encoded(build), 0o600)
    payload["provenance/allocator.json"] = (encoded(allocator_report), 0o600)
    payload["provenance/metadata-schema.json"] = (METADATA_SCHEMA.read_bytes(), 0o600)
    payload["sbom.json"] = (encoded({"schema":"lomcp-component-inventory/v1", "target":ARCHES[arch][0], "scope":"normal and build dependency closure; Rust runtime notices included", "cargo_lock_sha256":sha(ROOT/"Cargo.lock"), "rust_components":components, "agent_components":python_components}), 0o600)
    files = [{"path":name, "size":len(data), "sha256":hashlib.sha256(data).hexdigest(), "mode":mode} for name,(data,mode) in sorted(payload.items())]
    revision = hashlib.sha256(encoded(files)+bytes.fromhex(sha(installer))).hexdigest()[:20]
    version = "0.1.0"
    release = version+"-"+arch+"-"+revision
    manifest = {"schema_version":1, "kind":"lomcp-application", "release":release, "architecture":arch, "version":version, "state_format":1, "metadata_schema_version":metadata_schema_version(), "production_release":False, "files":files}
    return write_bundle(installer, manifest, payload, args.output/("lomcp-"+release+".run"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=["all",*ARCHES], default="all")
    parser.add_argument("--build-report", type=Path, default=ROOT/"test-results/offline-build/application-build.json")
    parser.add_argument("--allocator-report", type=Path, default=ROOT/"test-results/musl-allocator/result.json")
    parser.add_argument("--wheels", type=Path, default=ROOT/"test-runtime/assets/agent-wheels")
    parser.add_argument("--output", type=Path, default=ROOT/"test-results/offline-release")
    args = parser.parse_args()
    records = [package(args, arch) for arch in (ARCHES if args.arch == "all" else [args.arch])]
    record = {"schema_version":1, "scope":"application snapshot; complete Firecracker/LO production release remains gated", "packages":records}
    (args.output/"packages.json").write_bytes(encoded(record))
    (args.output/"SHA256SUMS").write_text("".join(row["sha256"]+"  "+Path(row["file"]).name+"\n" for row in records))
    print(json.dumps(record, ensure_ascii=False, indent=2))
