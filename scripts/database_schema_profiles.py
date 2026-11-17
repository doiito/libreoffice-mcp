#!/usr/bin/env python3
"""Capture independent reviewed schema profiles in disposable real databases.

Candidates go to test-results only. Adopting a profile into production source
requires a separate explicit review; this program never refreshes an allowlist.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

from database_schema_contract import FILES
from database_core_schema import statements
from sql99_engine_contract import ROOT, command, in_database, need
from sql99_gate import rust_strings

QUERY_SOURCE = Path("crates/job-store/src/database/schema_queries.rs")
PROFILES = {
    "postgresql": (Path("crates/job-store/sql/profiles/postgresql-v10.json"),
                   "55015598b97c8c818a35f0bd15e2f93220de490bef21f9bc7d07d3227145d3e6"),
    "mariadb": (Path("crates/job-store/sql/profiles/mariadb-v10.json"),
                "e26a885db18eb2d41f5122f23205c0c85cd0ecd89f50ee3a2116d11fa26ab74b"),
}


def queries(engine, root=ROOT):
    source = (root / QUERY_SOURCE).read_text()
    if engine == "postgresql":
        section = source.split("const POSTGRESQL:", 1)[1].split("const MARIADB:", 1)[0]
        count = 7
    else:
        section = source.split("const MARIADB:", 1)[1]
        count = 9
    values = list(rust_strings(section))
    need(len(values) == count and all(value.startswith("SELECT ") and
         "\\" not in value and ";" not in value for value in values), "profile query source drift")
    return values


def schema_statements(engine):
    result = []
    for path in FILES[engine]:
        source = "\n".join(line for line in (ROOT / path).read_text().splitlines()
                           if not line.lstrip().startswith("--"))
        result.extend(statements(source))
    return result


def schema_source_digest(engine, root=ROOT):
    digest = hashlib.sha256(b"lomcp-external-schema/v10\0")
    for path in FILES[engine]:
        body = (root / path).read_bytes()
        digest.update(len(body).to_bytes(8, "big"))
        digest.update(body)
    return digest.hexdigest()


def check(root=ROOT):
    directory = root / "crates/job-store/sql/profiles"
    expected = {path for path, _ in PROFILES.values()}
    actual = {path.relative_to(root) for path in directory.rglob("*") if path.is_file()}
    need(actual == expected, "unknown/missing reviewed schema profile")
    result = {}
    for engine, (path, digest) in PROFILES.items():
        target = root / path
        need(not target.is_symlink() and target.resolve().is_relative_to(root.resolve()),
             "redirected schema profile")
        body = target.read_bytes()
        need(hashlib.sha256(body).hexdigest() == digest, "reviewed schema profile changed")
        profile = json.loads(body)
        need(profile["engine"] == engine and profile["source_sha256"] == schema_source_digest(engine, root)
             and profile["catalog_queries_sha256"] == hashlib.sha256("\0".join(queries(engine, root)).encode()).hexdigest(),
             "schema profile source/catalog query drift")
        result[path.as_posix()] = digest
    return result


def physical_digest(engine, argv, prefix):
    digest = hashlib.sha256(b"lomcp-physical-schema/v1\0")
    for query in queries(engine):
        digest.update(len(query.encode()).to_bytes(8, "big"))
        expression, tail = query.removeprefix("SELECT ").split(" FROM ", 1)
        # Hex transport preserves embedded newlines/tabs and Unicode exactly.
        # Transform only the projection; the original ORDER BY remains intact.
        projection = ("encode(convert_to(" + expression + ",'UTF8'),'hex')"
                      if engine == "postgresql" else "HEX(" + expression + ")")
        encoded = command(argv, prefix + "SELECT " + projection + " FROM " + tail + ";\n")
        for row in encoded.splitlines():
            body = bytes.fromhex(row)
            digest.update(len(body).to_bytes(8, "big"))
            digest.update(body)
    return digest.hexdigest()


def capture(engine, container):
    def run(argv, prefix):
        version = command(argv, prefix + "SELECT version();\n").strip()
        need((engine == "postgresql" and version.startswith("PostgreSQL 16.")) or
             (engine == "mariadb" and version.startswith("10.11.") and "MariaDB" in version),
             "unreviewed database version")
        steps = [physical_digest(engine, argv, prefix)]
        for statement in schema_statements(engine):
            command(argv, prefix + statement + ";\n")
            steps.append(physical_digest(engine, argv, prefix))
        return {
            "schema_version": 1,
            "engine": engine,
            "engine_series": "16" if engine == "postgresql" else "10.11",
            "source_sha256": schema_source_digest(engine),
            "catalog_queries_sha256": hashlib.sha256("\0".join(queries(engine)).encode()).hexdigest(),
            "steps": steps,
        }
    return in_database(engine, container, "", run)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    parser.add_argument("--check", action="store_true", help="check frozen profiles without database I/O")
    args = parser.parse_args()
    if args.check:
        check()
        print("reviewed external schema profiles: passed")
        return
    profiles = {engine: capture(engine, container) for engine, container in (
        ("postgresql", args.postgres_container), ("mariadb", args.mariadb_container),
    )}
    directory = ROOT / "test-results/database-backends/profile-candidates"
    directory.mkdir(parents=True, exist_ok=True)
    for engine, profile in profiles.items():
        encoded = json.dumps(profile, indent=2) + "\n"
        digest = hashlib.sha256(encoded.encode()).hexdigest()
        path = directory / (engine + "-" + digest + ".json")
        path.write_text(encoded)
        print(json.dumps({"engine": engine, "candidate": str(path.relative_to(ROOT)),
                          "sha256": digest, "steps": len(profile["steps"]),
                          "namespace_removed": True, "captured_at": datetime.now(timezone.utc).isoformat()}))


if __name__ == "__main__":
    main()
