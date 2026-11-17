#!/usr/bin/env python3
"""Validate the complete production metadata schema on real external engines.

The test owns a random database, applies the reviewed core and private adapters
in migration order, inspects physical identity/type/collation contracts, and
always removes the database.  It does not expose container credentials.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import subprocess

import database_core_schema as CORE
import sql99_schema as PRIVATE
from sql99_engine_contract import ROOT, client, command, fault_cleanup, in_database


FILES = {
    engine: tuple(
        Path("crates/job-store/sql/adapters") / engine / name
        for name in (
            "core_v10.sql",
            "private_audit_v7.sql",
            "private_receipt_v8.sql",
            "private_fill_v9.sql",
            "private_preview_v10.sql",
        )
    )
    for engine in ("postgresql", "mariadb")
}


def need(value, message):
    if not value:
        raise ValueError("database schema contract: " + message)


def source(engine):
    return "\n".join((ROOT / path).read_text() for path in FILES[engine])


def names(pattern, script):
    return sorted(set(re.findall(pattern, script, re.MULTILINE)))


def inspect(engine, container):
    script = source(engine)
    expected_tables = names(r"^CREATE TABLE ([a-z_]+)\b", script)
    expected_indexes = names(r"^CREATE (?:UNIQUE )?INDEX ([a-z_]+)\b", script)
    expected_foreign_keys = len(re.findall(r"\bREFERENCES\s+[a-z_]+\s*\(", script))
    need(len(expected_tables) == 30, "reviewed table inventory changed")
    need(len(expected_indexes) >= 25, "reviewed index inventory changed")
    need(expected_foreign_keys >= 25, "reviewed foreign-key inventory changed")

    identity = json.loads(command(["docker", "inspect", "--format", "{{json .Id}}", container]))
    image = json.loads(command(["docker", "inspect", "--format", "{{json .Image}}", container]))

    def verify(argv, prefix):
        for path in FILES[engine]:
            clean = "\n".join(
                line for line in (ROOT / path).read_text().splitlines()
                if not line.lstrip().startswith("--")
            )
            for index, statement in enumerate(CORE.statements(clean), 1):
                try:
                    command(argv, prefix + statement + ";\n")
                except ValueError as error:
                    label = " ".join(statement.split(None, 3)[:3])
                    raise ValueError(
                        "adapter failed: " + str(path) + "; statement=" + str(index) +
                        "; label=" + label + "; " + str(error)
                    ) from None

        def query(sql):
            return command(argv, prefix + sql.rstrip(";\n") + ";\n").splitlines()

        version = query("SELECT version()")
        need(len(version) == 1, "engine version framing failed")
        need(
            (engine == "postgresql" and version[0].startswith("PostgreSQL 16."))
            or (engine == "mariadb" and version[0].startswith("10.11.") and "MariaDB" in version[0]),
            "unreviewed engine version",
        )
        if engine == "postgresql":
            actual_tables = query(
                "SELECT tablename FROM pg_catalog.pg_tables "
                "WHERE schemaname='public' ORDER BY tablename"
            )
            actual_indexes = query(
                "SELECT indexname FROM pg_catalog.pg_indexes "
                "WHERE schemaname='public' ORDER BY indexname"
            )
            foreign_keys = query(
                "SELECT COUNT(*) FROM information_schema.table_constraints "
                "WHERE table_schema='public' AND constraint_type='FOREIGN KEY'"
            )
            collation = query(
                "SELECT collation_name FROM information_schema.columns "
                "WHERE table_schema='public' AND table_name='jobs' AND column_name='id'"
            )
            numeric = query(
                "SELECT numeric_precision,numeric_scale FROM information_schema.columns "
                "WHERE table_schema='public' AND table_name='jobs' AND column_name='created_at'"
            )
            publication_id_length = query(
                "SELECT character_maximum_length FROM information_schema.columns "
                "WHERE table_schema='public' AND table_name='storage_publications' AND column_name='id'"
            )
        else:
            actual_tables = query(
                "SELECT table_name FROM information_schema.tables "
                "WHERE table_schema=DATABASE() AND table_type='BASE TABLE' ORDER BY table_name"
            )
            actual_indexes = query(
                "SELECT DISTINCT index_name FROM information_schema.statistics "
                "WHERE table_schema=DATABASE() ORDER BY index_name"
            )
            foreign_keys = query(
                "SELECT COUNT(*) FROM information_schema.table_constraints "
                "WHERE table_schema=DATABASE() AND constraint_type='FOREIGN KEY'"
            )
            collation = query(
                "SELECT collation_name FROM information_schema.columns "
                "WHERE table_schema=DATABASE() AND table_name='jobs' AND column_name='id'"
            )
            numeric = query(
                "SELECT numeric_precision,numeric_scale FROM information_schema.columns "
                "WHERE table_schema=DATABASE() AND table_name='jobs' AND column_name='created_at'"
            )
            publication_id_length = query(
                "SELECT character_maximum_length FROM information_schema.columns "
                "WHERE table_schema=DATABASE() AND table_name='storage_publications' AND column_name='id'"
            )
        need(len(actual_tables) == len(expected_tables) and
             set(actual_tables) == set(expected_tables), "physical table inventory mismatch")
        need(set(expected_indexes).issubset(actual_indexes), "physical index inventory mismatch")
        need(foreign_keys == [str(expected_foreign_keys)], "foreign-key inventory mismatch")
        need(collation == (["C"] if engine == "postgresql" else ["utf8mb4_nopad_bin"]),
             "identity collation mismatch")
        need(numeric == ["19\t0"], "i64 numeric boundary mismatch")
        need(publication_id_length == ["64"], "CAS publication identity width mismatch")

        # Exercise case-sensitive identities, UTF-8, binary, and a real FK
        # rejection on the integrated schema rather than only inspecting DDL.
        command(argv, prefix + (
            "INSERT INTO store_config(singleton,policy) VALUES(1,'策略');\n"
            "INSERT INTO jobs(id,tenant,operation,input_digest,engine_revision,request_hash,state,"
            "created_at,updated_at,available_at,timeout_ms,reserved_bytes,stage) VALUES"
            "('job_11111111111111111111111111','A','analyze','" + "a" * 64 + "','r','" + "b" * 64 +
            "','queued',1,1,1,1000,0,'queued'),"
            "('job_22222222222222222222222222','a','analyze','" + "c" * 64 + "','r','" + "d" * 64 +
            "','queued',1,1,1,1000,0,'queued');\n"
            "INSERT INTO cas_objects(tenant,digest,size,created_at) VALUES('租户甲','" + "e" * 64 + "',4,1);\n"
        ))
        case_rows = query("SELECT tenant FROM jobs ORDER BY tenant")
        need(case_rows == ["A", "a"], "case-sensitive identity contract failed")
        utf8_rows = query("SELECT tenant FROM cas_objects")
        need(utf8_rows == ["租户甲"], "UTF-8 identity roundtrip failed")
        failed = subprocess.run(
            argv,
            input=prefix + "INSERT INTO attempts(job_id,attempt,token,owner,started_at) VALUES('missing',1,'t','o',1);\n",
            text=True,
            capture_output=True,
            timeout=60,
            check=False,
        )
        need(failed.returncode != 0, "foreign key rejection was not enforced")
        return {
            "engine": engine,
            "version": version[0],
            "container_id": identity,
            "image_id": image,
            "tables": len(actual_tables),
            "reviewed_indexes": len(expected_indexes),
            "foreign_keys": expected_foreign_keys,
            "identity_collation": collation[0],
            "i64_numeric": numeric[0],
            "cas_publication_identity_bytes": int(publication_id_length[0]),
            "case_sensitive_identity": True,
            "utf8_roundtrip": True,
            "foreign_key_rejection": True,
            "namespace_removed": True,
        }

    result = in_database(engine, container, "", verify)
    result["failure_cleanup"] = fault_cleanup(engine, container)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--postgres-container", default="udkp-postgres")
    parser.add_argument("--mariadb-container", default="dqc-mariadb")
    args = parser.parse_args()
    report = {
        "status": "running",
        "scope": "complete external physical schema v10 on real PostgreSQL and MariaDB",
        "started_at": datetime.now(timezone.utc).isoformat(),
        "engines": [],
    }
    stage = "source"
    try:
        CORE.check()
        PRIVATE.check()
        report["inputs"] = {
            str(path): hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
            for engine in FILES.values() for path in engine
        }
        for engine, container in (
            ("postgresql", args.postgres_container),
            ("mariadb", args.mariadb_container),
        ):
            stage = engine
            report["engines"].append(inspect(engine, container))
        report["status"] = "passed"
    except (ValueError, OSError, subprocess.SubprocessError, sqlite3.Error) as error:
        report.update(
            status="failed",
            failed_stage=stage,
            error_type=type(error).__name__,
            error_sha256=hashlib.sha256(str(error).encode()).hexdigest(),
        )
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, indent=2, ensure_ascii=False) + "\n"
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    directory = ROOT / "test-results/database-backends"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / (digest + ".json")).write_text(encoded)
    (directory / "schema-result.json").write_text(encoded)
    print("database physical schema contract: " + report["status"] +
          "; test-results/database-backends/" + digest + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
