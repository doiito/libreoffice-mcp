"""Narrow real-engine inspection and TTL advancement for owned S3 fault tests."""
import re

from database_fixture import DatabaseFixture
from sql99_engine_contract import command, need, render


class S3DatabaseFixture(DatabaseFixture):
    def __init__(self, *args, foreign=None):
        super().__init__(*args)
        self.foreign = foreign

    def row(self, sql, parameters=()):
        need(re.match(r"SELECT (?:count\(\*\)|phase|digest|escrow_bytes(?:,size)?) FROM (?:jobs|cas_import_sources|storage_publications|template_aliases|object_fences|documents)\b", sql, re.I)
             and ";" not in sql, "S3 fixture query outside reviewed projection")
        rows = command(self.argv, self.prefix + render(sql, parameters, self.engine) + ";\n").splitlines()
        need(len(rows) <= 1, "S3 fixture returned multiple rows")
        if not rows:
            return None
        result = []
        for value in rows[0].split("\t"):
            if re.fullmatch(r"-?[0-9]+", value):
                result.append(int(value))
            else:
                need(value in {"ready", "committed", "staging"} or re.fullmatch("[a-f0-9]{64}", value),
                     "S3 fixture value outside fixed metadata vocabulary")
                result.append(value)
        return tuple(result)

    def expire_artifact(self, identifier):
        need(re.fullmatch(r"out_[0-7][0-9A-HJKMNP-TV-Z]{25}", identifier), "owned artifact fixture ID")
        command(self.argv, self.prefix + render("UPDATE artifacts SET expires_at=0 WHERE id=?", (identifier,), self.engine) + ";\n")

    def configure_foreign(self, path):
        need(self.foreign is not None, "foreign authority must have its own empty owned database")
        self.foreign.configure(path)

    def assert_relationships(self):
        for sql in (
            "SELECT COUNT(*) FROM artifacts a LEFT JOIN jobs j ON j.id=a.job_id WHERE j.id IS NULL",
            "SELECT COUNT(*) FROM documents d LEFT JOIN artifacts a ON a.id=d.artifact_id AND a.tenant=d.tenant WHERE a.id IS NULL",
            "SELECT COUNT(*) FROM storage_publications p LEFT JOIN jobs j ON j.id=p.job_id WHERE p.kind='artifact' AND j.id IS NULL",
        ):
            need(self.scalar(sql) == 0, "S3 fault recovery left an orphan metadata relationship")
