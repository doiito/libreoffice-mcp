#!/usr/bin/env python3
"""Real TLS engines and observed COMMIT-ack loss; never alter existing services."""
import argparse
from contextlib import contextmanager
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
import uuid

from database_backends_e2e import ROOT, command, need, owned_runtime, source_inputs
from database_fault_proxy import CommitCutProxy


def private_file(path, value):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as stream:
        stream.write(value)
        stream.flush()
        os.fsync(stream.fileno())


def certificates(parent, guest=False):
    bundle = parent / "server-certificates"
    bundle.mkdir(mode=0o700)
    for name in ("ca", "wrong-ca"):
        command(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                 "-days", "7", "-sha256", "-subj", "/CN=lomcp-disposable-" + name,
                 "-keyout", str(parent / (name + ".key")), "-out", str(parent / (name + ".crt"))])
    command(["openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes", "-sha256",
             "-subj", "/CN=lomcp-disposable-server", "-keyout", str(bundle / "server.key"),
             "-out", str(parent / "server.csr")])
    extension = parent / "server.ext"
    extension.write_text("subjectAltName=IP:127.0.0.1" + (",IP:10.0.2.100" if guest else "") + "\nbasicConstraints=critical,CA:FALSE\n"
                         "keyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n")
    command(["openssl", "x509", "-req", "-in", str(parent / "server.csr"),
             "-CA", str(parent / "ca.crt"), "-CAkey", str(parent / "ca.key"),
             "-set_serial", str(int(uuid.uuid4().hex, 16)), "-days", "7", "-sha256",
             "-extfile", str(extension), "-out", str(bundle / "server.crt")])
    (bundle / "ca.crt").write_bytes((parent / "ca.crt").read_bytes())
    os.chmod(bundle / "server.key", 0o600)
    return bundle


@contextmanager
def tls_container(engine, original, parent, guest=False):
    image = json.loads(command(["docker", "inspect", "--format", "{{json .Image}}", original]))
    need(len(image) == 71 and image.startswith("sha256:"), "immutable image ID unavailable")
    name = "lomcp-db-tls-" + uuid.uuid4().hex
    namespace = "lomcp_sql99_" + uuid.uuid4().hex
    password = uuid.uuid4().hex + uuid.uuid4().hex
    username = "lomcp_test" if engine == "postgresql" else "root"
    credentials = parent / "credentials.json"
    private_file(credentials, json.dumps({"username": username, "password": password}))
    environment = parent / "container.env"
    if engine == "postgresql":
        values = {"POSTGRES_USER": username, "POSTGRES_PASSWORD": password, "POSTGRES_DB": namespace,
                  "POSTGRES_HOST_AUTH_METHOD": "scram-sha-256"}
        user, port = "postgres", 5432
        server = "exec docker-entrypoint.sh postgres -c ssl=on -c ssl_ca_file=/run/lomcp-certs/ca.crt -c ssl_cert_file=/run/lomcp-certs/server.crt -c ssl_key_file=/run/lomcp-certs/server.key"
    else:
        values = {"MARIADB_ROOT_PASSWORD": password, "MARIADB_ROOT_HOST": "%", "MARIADB_DATABASE": namespace}
        user, port = "mysql", 3306
        server = "exec docker-entrypoint.sh mariadbd --ssl-ca=/run/lomcp-certs/ca.crt --ssl-cert=/run/lomcp-certs/server.crt --ssl-key=/run/lomcp-certs/server.key --character-set-server=utf8mb4 --collation-server=utf8mb4_general_ci --default-storage-engine=InnoDB"
    private_file(environment, "".join(key + "=" + value + "\n" for key, value in values.items()))
    bundle = certificates(parent, guest)
    # The root entrypoint copies only the server bundle into a private runtime
    # directory for the database user; CA private keys are never mounted.
    entry = ("set -eu\nmkdir -m 700 /run/lomcp-certs\n"
             "cp /run/lomcp-input/ca.crt /run/lomcp-input/server.crt /run/lomcp-input/server.key /run/lomcp-certs/\n"
             "chmod 600 /run/lomcp-certs/server.key\nchown -R " + user + ":" + user + " /run/lomcp-certs\n" + server)
    created = False
    try:
        need(not command(["docker", "ps", "-aq", "--filter", "name=^/" + name + "$"]).strip(),
             "test container collision")
        command(["docker", "create", "--name", name, "--user", "0", "--env-file", str(environment),
                 "--mount", "type=bind,src=" + str(bundle) + ",dst=/run/lomcp-input,readonly",
                 "-p", "127.0.0.1::" + str(port), "--entrypoint", "sh", image, "-c", entry])
        created = True
        command(["docker", "start", name])
        ports = json.loads(command(["docker", "inspect", "--format", "{{json .NetworkSettings.Ports}}", name]))
        bindings = ports[str(port) + "/tcp"]
        need(len(bindings) == 1 and bindings[0]["HostIp"] == "127.0.0.1", "test endpoint not loopback-only")
        host_port = int(bindings[0]["HostPort"])
        if engine == "postgresql":
            ready = ["docker", "exec", name, "sh", "-c",
                     'PGPASSWORD="$POSTGRES_PASSWORD" PGSSLMODE=require psql -X -w -qAt --host=127.0.0.1 --username="$POSTGRES_USER" --dbname="$POSTGRES_DB" -c "SELECT 1"']
        else:
            ready = ["docker", "exec", name, "sh", "-c",
                     'MYSQL_PWD="$MARIADB_ROOT_PASSWORD" mariadb --host=127.0.0.1 --user=root --ssl --ssl-verify-server-cert --ssl-ca=/run/lomcp-certs/ca.crt --batch --skip-column-names --database="$MARIADB_DATABASE" -e "SELECT 1"']
        deadline = time.monotonic() + 90
        while True:
            try:
                need(command(ready).strip() == "1", "authenticated TLS readiness failed")
                break
            except ValueError:
                need(time.monotonic() < deadline, "TLS database startup deadline")
                time.sleep(0.2)
        yield namespace, credentials, host_port, image
    finally:
        if created:
            command(["docker", "rm", "-fv", name])
            need(not command(["docker", "ps", "-aq", "--filter", "name=^/" + name + "$"]).strip(),
                 "test container cleanup failed")


def exercise(engine, original):
    original_ports = json.loads(command(["docker", "inspect", "--format", "{{json .NetworkSettings.Ports}}", original]))
    original_bindings = original_ports["5432/tcp" if engine == "postgresql" else "3306/tcp"]
    need(original_bindings, "original plaintext endpoint unavailable")
    no_tls_port = original_bindings[0]["HostPort"]
    with owned_runtime() as parent:
        with tls_container(engine, original, parent) as (namespace, secret, port, image):
            proxy = CommitCutProxy(engine, port, parent)
            wrong_host = CommitCutProxy(engine, port, parent, listen_host="127.0.0.2", opaque=True)
            try:
                environment = os.environ.copy()
                environment.update({
                    "LOMCP_TEST_DATABASE_BACKEND": engine, "LOMCP_TEST_DATABASE_HOST": "127.0.0.1",
                    "LOMCP_TEST_DATABASE_PORT": str(port), "LOMCP_TEST_DATABASE_NAME": namespace,
                    "LOMCP_TEST_DATABASE_CREDENTIALS": str(secret), "LOMCP_TEST_DATABASE_WORKSPACE_PARENT": str(parent),
                    "LOMCP_TEST_DATABASE_CA": str(parent / "ca.crt"),
                    "LOMCP_TEST_DATABASE_WRONG_CA": str(parent / "wrong-ca.crt"),
                    "LOMCP_TEST_DATABASE_PROXY_PORT": str(proxy.port),
                    "LOMCP_TEST_DATABASE_WRONG_HOST_PORT": str(wrong_host.port),
                    "LOMCP_TEST_DATABASE_NO_TLS_PORT": no_tls_port,
                })
                completed = subprocess.run(
                    ["cargo", "test", "-p", "lomcp-job-store", "--test", "external_faults", "--offline",
                     "--", "--ignored", "--nocapture"], cwd=ROOT, env=environment,
                    text=True, capture_output=True, timeout=240, check=False)
                if completed.returncode:
                    raise ValueError("real transport assertion failed: " + (completed.stdout + completed.stderr)[-4000:])
                need("test result: ok. 1 passed;" in completed.stdout, "transport test did not execute")
                need((parent / "commit-observed").read_text() == "server-commit-success/v1\n",
                     "successful server COMMIT was not observed")
                result = {"engine": engine, "image_id": image, "tls_session_confirmed": True,
                          "wrong_ca_rejected": True, "wrong_hostname_rejected": True,
                          "no_plaintext_tls_fallback": True,
                          "authentication_rejected": True, "stalled_handshake_bounded": True,
                          "statement_timeout_closes_connection": True,
                          "server_commit_observed_before_ack_loss": True,
                          "uncertain_commit_one_idempotent_job_after_restart": True,
                          "startup_row_lock_uses_remaining_budget": True,
                          "startup_cancellation_stops_sql_wait": True,
                          "failed_startup_preserves_existing_service": True,
                          "real_deadlock_one_winner_fixed_category": True,
                          "postgresql_serialization_one_winner_fixed_category": engine == "postgresql",
                          "conflict_rollback_preserves_connection": True,
                          "common_metadata_shutdown_interrupts_real_row_wait": True,
                          "common_metadata_shutdown_bounds_queued_mutex_wait": True,
                          "repeated_shutdown_cannot_extend_deadline": True,
                          "stdout_sha256": hashlib.sha256(completed.stdout.encode()).hexdigest(),
                          "stderr_sha256": hashlib.sha256(completed.stderr.encode()).hexdigest()}
            finally:
                try:
                    proxy.close()
                finally:
                    wrong_host.close()
        result["owned_container_and_volume_removed"] = True
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    args = parser.parse_args()
    report = {"status": "running", "scope": "real isolated TLS servers and observed committed-but-unacknowledged JobStore transaction",
              "started_at": datetime.now(timezone.utc).isoformat(), "engines": [], "inputs": source_inputs()}
    for path in ("scripts/database_transport_e2e.py", "scripts/database_fault_proxy.py"):
        report["inputs"][path] = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
    stage = "source"
    try:
        for engine, original in (("postgresql", args.postgres_container), ("mariadb", args.mariadb_container)):
            stage = engine
            report["engines"].append(exercise(engine, original))
        for path, digest in report["inputs"].items():
            need(hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest, "transport source changed during acceptance")
        report["status"] = "passed"
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest())
        # Only fixed Rust assertions/protocol messages can enter this direct
        # failure tail; no container environment, SQLx errors or credentials.
        if isinstance(error, ValueError) and str(error).startswith("real transport assertion failed:"):
            print(str(error))
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "transport-result.json").write_text(encoded)
    print("database transport: " + report["status"] + "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
