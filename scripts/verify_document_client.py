#!/usr/bin/env python3
"""Real Rust mTLS client against the locked Go HTTP/Unix/durable broker.

The execution fixture is explicitly named. No KVM/LibreOffice success claim.
Reusable programs and source copies live under this project's test-runtime.
"""
import hashlib
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from datetime import datetime, timezone

from apply_sandbox_overlay import reusable_materialization, verify_materialized, verify_upstream_if_present, need

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT/"integration/osv-sandbox/fixtures/rust_client_fixture_test.go"


def rust_inputs():
    paths = [ROOT/"Cargo.lock", ROOT/"Cargo.toml", ROOT/"crates/lo-bridge/Cargo.toml", ROOT/"rust-toolchain.toml",
             ROOT/"docs/contracts/sandbox-document-v1.catalog.json"]
    for folder in ["crates/lo-bridge/src", "crates/lo-bridge/examples", "crates/lo-bridge/tests"]:
        paths.extend(path for path in (ROOT/folder).rglob("*") if path.is_file())
    files = {path.relative_to(ROOT).as_posix():hashlib.sha256(path.read_bytes()).hexdigest() for path in sorted(paths)}
    return hashlib.sha256(json.dumps(files, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def run(*, frozen_snapshot=False, result_path=None):
    if result_path is None:
        result_path = ROOT/"test-results/document-client/result.json"
    rust_source = rust_inputs()
    original, lock = reusable_materialization()
    upstream = False if frozen_snapshot else verify_upstream_if_present(lock)
    go = subprocess.check_output(["go", "version"], text=True).strip()
    fixture_sha = hashlib.sha256(FIXTURE.read_bytes()).hexdigest()
    key = hashlib.sha256((lock["base_archive_sha256"]+lock["patch_sha256"]+
                          lock.get("extra_archive_sha256", "")+fixture_sha+go+
                          "go-test-race-trimpath-v1").encode()).hexdigest()
    directory = ROOT/"test-runtime/document-client"/key
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    source = directory/"source"
    target = source/"internal/sandbox/rust_client_fixture_test.go"
    if not source.exists():
        shutil.copytree(original, source)
        shutil.copy2(FIXTURE, target)
    expected = {p.relative_to(original).as_posix():hashlib.sha256(p.read_bytes()).hexdigest() for p in original.rglob("*") if p.is_file()}
    expected["internal/sandbox/rust_client_fixture_test.go"] = fixture_sha
    def source_check():
        actual = {}
        for path in source.rglob("*"):
            need(not path.is_symlink(), "symlink in client fixture source")
            if path.is_file():
                actual[path.relative_to(source).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
        need(actual == expected, "client fixture source changed; refusing stale executable reuse")
    source_check()
    env = dict(os.environ, GOTOOLCHAIN="local", GOFLAGS="-mod=vendor -buildvcs=false",
               RUSTUP_TOOLCHAIN="1.98.1",
               PYTHONDONTWRITEBYTECODE="1",
               GOMODCACHE=str(ROOT/"test-runtime/go-mod-cache"), GOPROXY="off",
               GOCACHE=str(ROOT/"test-runtime/go-cache"), LOMCP_TEST_RUNTIME=str(ROOT/"test-runtime"))
    env.setdefault("CARGO_HOME", str(ROOT/"test-runtime/cargo-home"))
    env.setdefault("CCACHE_DIR", str(ROOT/"test-runtime/ccache"))
    target_directory = Path(env.get("CARGO_TARGET_DIR", str(ROOT/"target")))
    probe_binary = target_directory/"debug/examples/document_contract_probe"
    binary = directory/"broker-fixture"
    metadata = directory/"build.json"
    if not binary.exists():
        subprocess.run(["go", "test", "-race", "-trimpath", "-c", "-o", str(binary), "./internal/sandbox"], cwd=source, env=env, check=True)
        source_check()
        metadata.write_text(json.dumps({"key":key,"binary_sha256":hashlib.sha256(binary.read_bytes()).hexdigest()}, indent=2)+"\n")
    saved = json.loads(metadata.read_text())
    need(saved["key"] == key and hashlib.sha256(binary.read_bytes()).hexdigest() == saved["binary_sha256"], "client fixture executable changed")
    # Go-only changes select this gate without the full native workspace job.
    # Compile and execute the Rust/Go public-field comparison here as well.
    subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "lo-bridge", "--test", "document_contract"], cwd=ROOT, env=env, check=True)
    subprocess.run(["cargo", "build", "--locked", "--offline", "-p", "lo-bridge", "--example", "document_contract_probe"], cwd=ROOT, env=env, check=True)
    run_root = ROOT/"test-runtime/document-client-runs"
    run_root.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.TemporaryDirectory(dir=run_root, prefix="run-") as temporary:
        work = Path(temporary)
        certificates = ROOT/"crates/lo-bridge/tests/fixtures/tls"
        fixture_env = dict(env, LOMCP_RUST_CLIENT_FIXTURE=str(work), LOMCP_RUST_CLIENT_CERTIFICATES=str(certificates))
        log_path = (ROOT/"test-results/document-client/broker.log" if
                    result_path.name == "result.json" else
                    result_path.with_name(result_path.stem+"-broker.log"))
        log_path.parent.mkdir(parents=True, exist_ok=True)
        with log_path.open("w") as log:
            server = subprocess.Popen([str(binary), "-test.run=^TestRustDocumentClientFixture$", "-test.timeout=100s"], cwd=source, env=fixture_env, stdout=log, stderr=subprocess.STDOUT)
            try:
                ready = work/"ready.json"
                deadline = time.monotonic()+20
                while not ready.exists():
                    need(server.poll() is None, "broker fixture exited before readiness; see project log")
                    need(time.monotonic()<deadline, "broker fixture readiness deadline")
                    time.sleep(0.02)
                endpoint = json.loads(ready.read_text())["endpoint"]
                paths = {}
                for filename in ["ca.pem", "client.pem", "client-key.pem"]:
                    target = work/filename
                    shutil.copyfile(certificates/filename, target)
                    target.chmod(0o600)
                    paths[filename] = str(target)
                token = work/"token"
                token.write_text("doc-token\n")
                token.chmod(0o600)
                config = work/"config.toml"
                config.write_text("[sandbox]\n"+"\n".join(name+" = "+json.dumps(value) for name,value in {
                    "endpoint":endpoint,"ca_file":paths["ca.pem"],"client_cert_file":paths["client.pem"],"client_key_file":paths["client-key.pem"],"bearer_token_file":str(token)}.items())+"\n")
                completed = subprocess.run([str(probe_binary), str(config)], cwd=ROOT, env=env, capture_output=True, text=True, timeout=60)
                need(completed.returncode == 0, "Rust contract probe failed: "+completed.stderr[-1500:])
                result = json.loads(completed.stdout)
                (work/"stop").touch(mode=0o600)
                need(server.wait(timeout=10) == 0, "broker fixture reported a failure; see project log")
            finally:
                if server.poll() is None:
                    (work/"stop").touch(mode=0o600)
                    try:
                        server.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait(timeout=5)
    source_check()
    verify_materialized(original)
    if not frozen_snapshot:
        verify_upstream_if_present(lock)
    need(rust_inputs() == rust_source, "Rust client inputs changed during contract validation")
    result.update({"schema_version":1,"compiled_contract_models":True,"recorded_at":datetime.now(timezone.utc).isoformat(),"source_tree_sha256":lock["source_tree_sha256"],
        "sandbox_patch_sha256":lock["patch_sha256"],"go_fixture_sha256":fixture_sha,"go_fixture_binary_sha256":saved["binary_sha256"],
        "cargo_lock_sha256":hashlib.sha256((ROOT/"Cargo.lock").read_bytes()).hexdigest(),"rust_client_source_sha256":rust_source,
        "rust_probe_binary_sha256":hashlib.sha256(probe_binary.read_bytes()).hexdigest(),
        "rustc":subprocess.check_output(["rustc", "-V"], env=env, text=True).strip(),
        "upstream_checked":upstream,"frozen_snapshot":frozen_snapshot,"go":go,"reusable_fixture":str(directory.relative_to(ROOT)),"production_release":False})
    result_path.parent.mkdir(parents=True, exist_ok=True)
    result_path.write_text(json.dumps(result, indent=2)+"\n")
    print(json.dumps(result))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frozen-snapshot", action="store_true", help="test the locked source without asserting current upstream freshness; never use this for the latest-source gate")
    parser.add_argument("--result", type=Path, default=ROOT/"test-results/document-client/result.json")
    options = parser.parse_args()
    run(frozen_snapshot=options.frozen_snapshot, result_path=options.result)
