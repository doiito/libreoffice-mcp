#!/usr/bin/env python3
"""Record the exact latest-sandbox component evidence without widening its scope."""

from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

from apply_sandbox_overlay import reusable_materialization, verify_upstream_if_present

ROOT = Path(__file__).resolve().parents[1]


def read(relative):
    path = ROOT / relative
    data = path.read_bytes()
    return json.loads(data), hashlib.sha256(data).hexdigest()


def record():
    lock_path = "integration/osv-sandbox/document-channel-lock.json"
    sandbox_path = "test-results/sandbox-channel/result.json"
    client_path = "test-results/document-client/result.json"
    architecture_path = "test-results/document-client/architectures.json"
    parent_path = "docs/testing/evidence/b8-parent-toolchain-review.json"
    cleanup_path = "test-results/maintenance/sandbox-merge-candidate-prune.json"
    kvm_path = "docs/testing/evidence/b5-document-kvm-component.json"
    current_kvm_path = "docs/testing/evidence/b5-document-kvm-current.json"
    lock, lock_hash = read(lock_path)
    sandbox, sandbox_hash = read(sandbox_path)
    client, client_hash = read(client_path)
    architectures, architecture_hash = read(architecture_path)
    parent, parent_hash = read(parent_path)
    baseline, _ = read("deploy/offline/parent-toolchain.json")
    cleanup, cleanup_hash = read(cleanup_path)
    kvm, kvm_hash = read(kvm_path)
    current_kvm, current_kvm_hash = read(current_kvm_path)
    kvm_build_path = current_kvm["build_report"]["path"]
    kvm_log_path = current_kvm["log"]["path"]
    kvm_build, kvm_build_hash = read(kvm_build_path)
    kvm_log_hash = hashlib.sha256((ROOT / kvm_log_path).read_bytes()).hexdigest()
    guest_path = current_kvm["retained_guest"]["path"]
    guest_hash = hashlib.sha256((ROOT / guest_path).read_bytes()).hexdigest()
    kvm_cleanup_path = current_kvm["build_intermediates_cleanup"]["path"]
    _, kvm_cleanup_hash = read(kvm_cleanup_path)
    materialized, materialized_lock = reusable_materialization()
    openapi = json.loads((materialized / "api/contracts/openapi.json").read_text())
    extension = json.loads((materialized / "api/contracts/document-extension.json").read_text())
    routes = sum(method in {"get", "post", "put", "patch", "delete", "head", "options", "trace"}
                 for methods in openapi["paths"].values() for method in methods)
    document_routes = sum(method in {"get", "post", "put", "patch", "delete", "head", "options", "trace"}
                          for path, methods in extension["paths"].items()
                          if path.startswith("/v1/document") for method in methods)
    try:
        upstream_current = verify_upstream_if_present(lock)
        upstream_error = None
    except ValueError as error:
        upstream_current = False
        upstream_error = str(error)
    source = lock["source_tree_sha256"]
    patch = lock["patch_sha256"]
    if not (
        sandbox["status"] == client["status"] == architectures["status"] == "passed"
        and sandbox["upstream_checked"]
        and client["upstream_checked"]
        and client["rustc"].startswith("rustc 1.98.1 ")
        and sandbox["source_tree_sha256"] == client["source_tree_sha256"] == source
        and sandbox["patch_sha256"] == client["sandbox_patch_sha256"] == patch
        and architectures["rust_client_source_sha256"] == client["rust_client_source_sha256"]
        and {row["architecture"] for row in architectures["architectures"]}
        == {"x86_64", "aarch64"}
        and all(len(row["tests"]) == 2 and all(test["status"] == "passed" for test in row["tests"])
                for row in architectures["architectures"])
        and parent["latest_drift"]["reviewed"]
        and parent["latest_drift"]["reviewed_sha256"]
        == baseline["reference_sha256"]["deploy/build-release.sh"]
        and architectures["toolchain"]["rust"].startswith("rustc 1.98.1 ")
        and all(row["path"] != lock["development_worktree"]
                and not lock["development_worktree"].startswith(row["path"] + "/")
                for row in cleanup["removed"])
        and not sandbox["real_kvm_verified"]
        and not client["real_firecracker"]
        and not client["real_libreoffice"]
        and kvm["sandbox_source_tree_sha256"] != source
        and current_kvm["status"] == "passed"
        and current_kvm["sandbox_source_tree_sha256"] == source
        and current_kvm["sandbox_patch_sha256"] == patch
        and current_kvm["build_report"]["sha256"] == kvm_build_hash
        and current_kvm["log"]["sha256"] == kvm_log_hash
        and current_kvm["exit_code"] == 0
        and current_kvm["real_kvm_verified"]
        and not current_kvm["real_libreoffice_verified"]
        and not current_kvm["mcp_to_broker_verified"]
        and kvm_build["source_tree_sha256"] == source
        and kvm_build["patch_sha256"] == patch
        and kvm_build["bundle_sha256"] == current_kvm["bundle_sha256"]
        and current_kvm["retained_guest"]["sha256"] == guest_hash == kvm_build["guest_sha256"]
        and current_kvm["build_intermediates_cleanup"]["sha256"] == kvm_cleanup_hash
        and "--- PASS: TestLOMCPDocumentChannelOnKVM" in (ROOT / kvm_log_path).read_text()
        and materialized_lock["patch_sha256"] == patch
        and routes == openapi["x-source-route-count"] == 52
        and len(openapi["components"]["schemas"]) == 82
        and document_routes == 7
    ):
        raise ValueError("latest sandbox evidence inputs disagree or overclaim validation")
    result = {
        "schema_version": 1,
        "status": "partial",
        "requirement": "USR-SANDBOX-LATEST",
        "recorded_at": datetime.now(timezone.utc).isoformat(),
        "production_release": False,
        "frozen_snapshot": {
            "base_files": len(lock["base_files"]),
            "source_tree_sha256": source,
            "base_archive_sha256": lock["base_archive_sha256"],
            "patch_sha256": patch,
            "lock_path": lock_path,
            "lock_sha256": lock_hash,
            "original_directory_modified": False,
        },
        "sandbox_replay_report": {
            "path": sandbox_path,
            "sha256": sandbox_hash,
            "status": "passed",
            "upstream_checked": True,
            "real_kvm_verified": False,
            "checks": sandbox["checks"],
        },
        "live_upstream_after_report": {
            "checked_at": datetime.now(timezone.utc).isoformat(),
            "status": "matched" if upstream_current else "changed_or_unavailable",
            "reason": upstream_error,
        },
        "openapi": {"actual_routes": routes, "schemas": len(openapi["components"]["schemas"]),
                    "extension": "api/contracts/document-extension.json",
                    "document_routes": document_routes},
        "rust_go_client_report": {
            "path": client_path,
            "sha256": client_hash,
            "status": "passed",
            "streamed_input_bytes": client["streamed_input_bytes"],
            "rustc": client["rustc"],
            "real_firecracker": False,
        },
        "dual_architecture_client_report": {
            "path": architecture_path,
            "sha256": architecture_hash,
            "status": "passed",
            "architectures": [row["architecture"] for row in architectures["architectures"]],
            "arm_executor": "qemu-user-aarch64",
        },
        "parent_toolchain_review": {"path": parent_path, "sha256": parent_hash,
                                    "reviewed_sha256": parent["latest_drift"]["reviewed_sha256"]},
        "cleanup_report": {"path": cleanup_path, "sha256": cleanup_hash,
                           "allocated_bytes_removed": cleanup["allocated_bytes_removed"]},
        "current_kvm_component": {"path": current_kvm_path, "sha256": current_kvm_hash,
                                  "status": "passed", "real_kvm_verified": True,
                                  "real_libreoffice_verified": False},
        "previous_kvm_component": {"path": kvm_path, "sha256": kvm_hash,
                                   "source_tree_sha256": kvm["sandbox_source_tree_sha256"],
                                   "latest_snapshot_verified_on_kvm": False},
        "limitations": [
            "The latest snapshot passed only the remote Go backend to Firecracker guest component test; persistent broker and MCP were outside its scope.",
            "No actual LibreOffice guest, MCP provider, durable remote binding, or parallel LO business acceptance has been verified.",
            "The complete dual-architecture offline application package and production deployment remain separate release gates.",
        ],
    }
    output = ROOT / "docs/testing/evidence/b5-latest-sandbox-merge.json"
    output.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({"path": str(output.relative_to(ROOT)), "status": result["status"],
                      "source_tree_sha256": source, "patch_sha256": patch}))


if __name__ == "__main__":
    record()
