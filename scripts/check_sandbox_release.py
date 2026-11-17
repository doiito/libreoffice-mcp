#!/usr/bin/env python3
"""Bind the derived document channel to the signed sandbox 2026.11.17 release.

The upstream archives are verified in place; this project never copies or
modifies their multi-gigabyte payloads. The result is component evidence, not
a LibreOffice MCP application release.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

from apply_sandbox_overlay import reusable_materialization, verify_upstream_if_present

ROOT = Path(__file__).resolve().parents[1]
VERSION = "2026.11.17"
EVIDENCE = ROOT / "docs/testing/evidence/b5-sandbox-release-integration.json"


def need(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read(path):
    return json.loads(path.read_text())


def verified_archive(release_dir, arch, declared, version, commit, public_key, verifier):
    archive = release_dir / Path(declared["archive"]).name
    bootstrap = release_dir / Path(declared["bootstrap"]).name
    need(archive.is_file() and bootstrap.is_file() and public_key.is_file(),
         "published release asset missing: " + arch)
    need(sha(bootstrap) == declared["bootstrap_sha256"],
         "published verification program changed: " + arch)
    result = subprocess.run(
        [str(verifier), "verify", "-archive", str(archive),
         "-public-key", str(public_key), "-arch", arch, "-json"],
        capture_output=True, text=True, check=True, timeout=300)
    verified = json.loads(result.stdout)
    signed = verified["manifest"]
    need(verified["archive_sha256"] == declared["sha256"] and
         archive.stat().st_size == declared["bytes"] and
         signed["version"] == version and signed["commit"] == commit and
         signed["arch"] == arch and len(signed["files"]) == declared["payload_files"],
         "signed release archive identity mismatch: " + arch)
    return {"architecture": arch, "archive_sha256": verified["archive_sha256"],
            "payload_files": len(signed["files"]), "signature_verified": True,
            "bootstrap_sha256": declared["bootstrap_sha256"]}


def generate(release_dir):
    manifest_path = release_dir / ("release-" + VERSION + ".json")
    release = read(manifest_path)
    need(release["protocol"] == "osv-public-release/v1" and
         release["version"] == VERSION and release["formal_release"] is True and
         release["release_tag"] == "v" + VERSION,
         "sandbox formal release identity changed")
    source, lock = reusable_materialization()
    need(verify_upstream_if_present(lock), "published release source unavailable")
    location = os.environ.get("LOMCP_SANDBOX_RELEASE_SOURCE") or lock.get("source_directory")
    need(bool(location), "set LOMCP_SANDBOX_RELEASE_SOURCE to the clean published source")
    original = Path(location)
    commit = subprocess.check_output(["git", "-C", str(original), "rev-parse", "HEAD"], text=True).strip()
    tag = subprocess.check_output(["git", "-C", str(original), "rev-parse", "refs/tags/v" + VERSION + "^{}"], text=True).strip()
    status = subprocess.check_output(["git", "-C", str(original), "status", "--porcelain"], text=True)
    need(commit == tag == release["source_commit"] == lock["head"] and not status,
         "sandbox release source commit/tag/cleanliness mismatch")
    qualification = read(original / "RELEASE-QUALIFICATION.json")
    completion = read(original / "RELEASE-SOURCE-COMPLETION.json")
    need(qualification["version"] == VERSION and completion["passed"] is True and
         qualification["source_identity"] == completion["source_identity"],
         "sandbox release source qualification mismatch")
    public_key = release_dir / ("release-" + VERSION + ".public.pem")
    verifier = release_dir / Path(release["architectures"]["amd64"]["bootstrap"]).name
    need(sha(verifier) == release["architectures"]["amd64"]["bootstrap_sha256"],
         "native release verifier changed")
    archives = [verified_archive(release_dir, arch, release["architectures"][arch],
                                 VERSION, commit, public_key, verifier)
                for arch in ("amd64", "arm64")]
    openapi = read(source / "api/contracts/openapi.json")
    registry = read(source / "api/control/v1/field-numbers.json")
    routes = sum(method in {"get", "post", "put", "patch", "delete", "head", "options", "trace"}
                 for methods in openapi["paths"].values() for method in methods)
    document_routes = sum(path.startswith("/v1/document-") for path in openapi["paths"])
    need(routes == openapi["x-source-route-count"] == 55 and document_routes == 7 and
         len(openapi["components"]["schemas"]) == 86 and len(registry["methods"]) == 48 and
         registry["messages"]["RunResultOutput"]["fields"]["cleanup_confirmed"]["number"] == 17,
         "derived REST/gRPC operation inventory changed")
    formal_path = ROOT / "test-results/sandbox-channel/release-2026.11.17.json"
    client_path = ROOT / "test-results/document-client/release-2026.11.17.json"
    arch_path = ROOT / "test-results/document-client/release-2026.11.17-architectures.json"
    formal, client, architectures = map(read, (formal_path, client_path, arch_path))
    need(formal["status"] == client["status"] == architectures["status"] == "passed" and
         formal["upstream_checked"] and client["upstream_checked"] and
         formal["source_tree_sha256"] == client["source_tree_sha256"] == lock["source_tree_sha256"] and
         formal["patch_sha256"] == client["sandbox_patch_sha256"] == lock["patch_sha256"] and
         client["rust_client_source_sha256"] == architectures["rust_client_source_sha256"] and
         {row["architecture"] for row in architectures["architectures"]} == {"x86_64", "aarch64"} and
         all(len(row["tests"]) == 2 and all(test["status"] == "passed" for test in row["tests"])
             for row in architectures["architectures"]) and
         not formal["real_kvm_verified"] and not client["real_firecracker"] and
         not client["real_libreoffice"],
         "release integration evidence is missing, stale, or overclaims completion")
    commands = [" ".join(command) for command in formal["checks"]]
    need(any("check-grpc-contract.py" in command for command in commands) and
         any("go test -race" in command for command in commands) and
         any("cargo +1.98.1 test" in command for command in commands),
         "formal source replay omitted a required contract or runtime check")
    return {
        "schema_version": 1, "status": "component_verified", "version": VERSION,
        "sandbox_formal_release": True, "derived_lomcp_application_release": False,
        "source_commit": commit, "source_tree_sha256": lock["source_tree_sha256"],
        "base_archive_sha256": lock["base_archive_sha256"],
        "patch_sha256": lock["patch_sha256"],
        "extra_archive_sha256": lock["extra_archive_sha256"],
        "source_file_count": len(lock["base_files"]),
        "derived_rest_routes": routes, "document_routes": 7,
        "native_grpc_methods": len(registry["methods"]),
        "grpc_append_only_field": "RunResultOutput.cleanup_confirmed=17",
        "signed_archives": archives,
        "formal_replay": {"path": str(formal_path.relative_to(ROOT)), "sha256": sha(formal_path)},
        "rust_go_mtls": {"path": str(client_path.relative_to(ROOT)), "sha256": sha(client_path)},
        "client_multiarch": {"path": str(arch_path.relative_to(ROOT)), "sha256": sha(arch_path)},
        "limitations": ["No LibreOffice MCP to real Firecracker end-to-end or parallel document acceptance on this derived source.",
                        "No derived x64/ARM64 offline application release has been issued."],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-dir", type=Path,
                        default=Path(os.environ.get("LOMCP_SANDBOX_RELEASE_DIR", ROOT.parents[3] / "osv_sandbox/dist")))
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--write", action="store_true")
    action.add_argument("--check", action="store_true")
    args = parser.parse_args()
    result = generate(args.release_dir)
    body = json.dumps(result, ensure_ascii=False, indent=2) + "\n"
    if args.write:
        EVIDENCE.write_text(body)
    else:
        need(EVIDENCE.is_file() and EVIDENCE.read_text() == body,
             "sandbox release evidence is stale")
    print("sandbox signed release and derived REST/gRPC component binding: passed")


if __name__ == "__main__":
    main()
