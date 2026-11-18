#!/usr/bin/env python3
"""Fail closed when the pinned public sandbox branch diverges from the signed release runtime."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from apply_sandbox_overlay import locked_inputs
from snapshot_sandbox import selected_paths

ROOT = Path(__file__).resolve().parents[1]
IDENTITY = ROOT / "integration/osv-sandbox/github-release-source.json"
DEFAULT_CHECKOUT = ROOT / "test-runtime/sandbox-github-v2026.11.17"
CRITICAL_PREFIXES = ("api/", "cmd/", "internal/", "linux-guest/", "runtime-allocator/")


def need(condition, message):
    if not condition:
        raise ValueError(message)


def git(checkout, *args):
    return subprocess.check_output(["git", "-C", str(checkout), *args], text=True).strip()


def check(checkout, public_source=False):
    identity = json.loads(IDENTITY.read_text())
    lock, _, _ = locked_inputs()
    need(identity["schema_version"] == 1 and checkout.is_dir(), "GitHub sandbox checkout missing")
    need(git(checkout, "rev-parse", "--show-toplevel") == str(checkout.resolve()),
         "sandbox checkout root mismatch")
    need(git(checkout, "remote", "get-url", "origin").removesuffix(".git") ==
         identity["repository_url"].removesuffix(".git"), "sandbox origin URL mismatch")
    need(git(checkout, "branch", "--show-current") == identity["branch"],
         "sandbox checkout is not on the pinned release branch")
    need(git(checkout, "rev-parse", "HEAD") == identity["github_commit"],
         "sandbox GitHub branch commit changed; review before upgrading")
    need(git(checkout, "status", "--porcelain") == "", "sandbox GitHub checkout is dirty")
    need(git(checkout, "rev-parse", "refs/tags/" + identity["tag"] + "^{}") ==
         identity["github_commit"], "sandbox published tag and branch differ")
    need(lock["head"] == identity["signed_release_commit"],
         "signed release source lock changed")
    changed = {}
    missing = []
    for name, expected in lock["base_files"].items():
        path = checkout / name
        if not path.is_file() or path.is_symlink():
            missing.append(name)
            continue
        actual = hashlib.sha256(path.read_bytes()).hexdigest()
        if actual != expected:
            changed[name] = actual
    allowed = identity["github_changed_files"]
    need(changed == allowed, "GitHub sandbox source differs from reviewed publication changes")
    need(all(name in identity["missing_from_github_allowed_files"] or
             any(name.startswith(prefix) for prefix in identity["missing_from_github_allowed_prefixes"])
             for name in missing), "GitHub sandbox omits a runtime or contract input")
    need(len(missing) == 1160 and not any(name.startswith(CRITICAL_PREFIXES) for name in missing),
         "GitHub sandbox supplemental input inventory changed")
    need(not any(name.startswith(CRITICAL_PREFIXES) for name in changed),
         "GitHub sandbox runtime or contract diverged from signed release")
    selected = {path.relative_to(checkout).as_posix() for path in selected_paths(checkout)}
    need(selected - set(lock["base_files"]) == set(identity["github_added_files"]),
         "GitHub sandbox added an unreviewed build input")
    need(set(lock["base_files"]) - selected == set(missing),
         "GitHub sandbox build input inventory differs from the locked comparison")
    # The public lomcp source redacts one base archive member. It is validated
    # independently by locked_inputs(); it may not weaken runtime parity.
    return {"schema_version": 1, "status": "runtime_compatible",
            "repository_url": identity["repository_url"], "branch": identity["branch"],
            "tag": identity["tag"], "github_commit": identity["github_commit"],
            "signed_release_commit": identity["signed_release_commit"],
            "common_identical_files": len(lock["base_files"]) - len(changed) - len(missing),
            "reviewed_publication_changes": len(changed),
            "reviewed_github_additions": len(identity["github_added_files"]),
            "supplemental_signed_release_inputs": len(missing),
            "public_source": public_source,
            "offline_rebuild_from_github_checkout_alone": False}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--checkout", type=Path, default=DEFAULT_CHECKOUT)
    parser.add_argument("--public-source", action="store_true")
    parser.add_argument("--write-evidence", action="store_true")
    args = parser.parse_args()
    result = check(args.checkout.resolve(), args.public_source)
    if args.write_evidence:
        path = ROOT / "docs/testing/evidence/b5-sandbox-github-compatibility.json"
        path.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
