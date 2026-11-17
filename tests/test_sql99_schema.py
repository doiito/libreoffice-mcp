"""Semantic negative cases and tampering guards for new physical DDL."""
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'scripts'))
import sql99_schema as DDL
import sql99_schema_contract as CONTRACT
import sql99_gate as GATE


class SchemaParserTests(unittest.TestCase):
    def test_sqlite_nul_cannot_hide_unbounded_identifier_bytes(self):
        conn=sqlite3.connect(':memory:');self.addCleanup(conn.close)
        conn.executescript(CONTRACT.setup('sqlite'))
        # The logical VARCHAR is in characters. A valid UTF-8 value at that
        # boundary must still work; an embedded NUL must not hide a huge tail.
        conn.execute('UPDATE llm_private_blobs SET origin_job_id=?',('汉'*30,))
        with self.assertRaises(sqlite3.IntegrityError):
            conn.execute('UPDATE llm_private_blobs SET origin_job_id=?',('j\x00'+'x'*1000,))

    def test_http_error_or_unknown_status_cannot_retain_model_body(self):
        conn=sqlite3.connect(':memory:');self.addCleanup(conn.close)
        conn.executescript(CONTRACT.setup('sqlite'))
        for status in (401,None):
            with self.subTest(status=status),self.assertRaises(sqlite3.IntegrityError):
                conn.execute('UPDATE llm_private_blobs SET response_status=?',(status,))

    def test_unknown_syntax_types_columns_and_keys_fail(self):
        source=(ROOT/DDL.SOURCE).read_text()
        bad=[source.replace('VARCHAR(30)','TEXT',1),
             source.replace('DECIMAL(19,0)','DECIMAL(19,2)',1),
             source.replace('BINARY LARGE OBJECT(65536)','BINARY LARGE OBJECT(999999999)',1),
             source.replace('PRIMARY KEY(job_id,tenant)','PRIMARY KEY(job_id,absent)',1),
             source.replace('FOREIGN KEY(job_id,tenant) REFERENCES jobs(id,tenant)','FOREIGN KEY(job_id) REFERENCES jobs(id,tenant)',1),
             source.replace('CHECK(expires_at > created_at)','CHECK(expires_at > absent)',1),
             source.replace('CHECK(expires_at > created_at)','CHECK(expires_at > (SELECT COUNT(*) FROM jobs))',1),
             source.replace('job_id VARCHAR(30) NOT NULL','job_id VARCHAR(30)',1),
             source.replace('PRIMARY KEY(job_id,tenant),','PRIMARY KEY(job_id,tenant), PRIMARY KEY(job_id),',1),
             source+'DROP TABLE jobs;',
             source.replace('VARCHAR(30)','VARCHAR(030)',1)]
        for index,sql in enumerate(bad):
            with self.subTest(index=index),self.assertRaises(ValueError):DDL.parse(sql)

    def test_three_engine_exact_payload_and_referential_cases_are_real_sqlite(self):
        result=CONTRACT.sqlite_run()
        self.assertEqual(len(result['cases']),53)
        self.assertEqual(sum(row.get('constraint_rejected',False) for row in result['cases']),46)
        self.assertEqual(result['cases'][1]['bytes'],262144)
        self.assertTrue(result['cases'][-1]['passed'])

    def test_blob_size_limit_is_enforced_by_the_migration_ddl(self):
        conn=sqlite3.connect(':memory:')
        self.addCleanup(conn.close)
        conn.executescript(CONTRACT.setup('sqlite'))
        with self.assertRaises(sqlite3.IntegrityError):
            conn.execute('UPDATE llm_private_blobs SET prompt_body=?',(b'x'*65537,))
        self.assertEqual(conn.execute('SELECT length(prompt_body) FROM llm_private_blobs').fetchone()[0],65536)


class SchemaSourceGateTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory();self.addCleanup(temp.cleanup)
        self.root=Path(temp.name)
        for name in (*DDL.SOURCES,*DDL.generated()):
            target=self.root/name;target.parent.mkdir(parents=True,exist_ok=True)
            shutil.copyfile(ROOT/name,target)

    def test_mapped_constraints_cannot_be_edited_or_disabled(self):
        path=self.root/DDL.OUTPUTS['sqlite']
        original=path.read_text()
        for changed in (original.replace(' STRICT;',';'),original.replace('length(response_body)<=262144','length(response_body)<=999999'),
                        original+'CREATE TABLE surprise(id INTEGER);'):
            path.write_text(changed)
            with self.assertRaisesRegex(ValueError,'physical output drift'):DDL.check(self.root)

    def test_historical_schema_cannot_be_regenerated_to_bless_changes(self):
        path=self.root/DDL.SOURCE
        path.write_text(path.read_text().replace('expires_at > created_at','expires_at >= created_at'))
        for output,content in DDL.generated(self.root).items():
            (self.root/output).write_text(content)
        with self.assertRaisesRegex(ValueError,'frozen schema changed.*private_audit_v7'):DDL.check(self.root)

    def test_unknown_files_and_symlinks_fail_closed(self):
        unknown=self.root/'crates/job-store/sql/adapters/sqlite/unreviewed.sql'
        unknown.write_text('CREATE TABLE surprise(id INTEGER);')
        with self.assertRaisesRegex(ValueError,'unexpected/missing'):DDL.check(self.root)
        unknown.unlink()
        path=self.root/DDL.SOURCE
        # Windows CI does not require symlink-creation privilege. Exercise the
        # refusal before any read using the same standard Path boundary.
        with patch.object(Path,'is_symlink',autospec=True,side_effect=lambda item:item==path):
            with self.assertRaisesRegex(ValueError,'redirected logical source'):DDL.check(self.root)

    def test_schema_directory_is_not_a_blanket_source_gate_exception(self):
        # The inventory accepts only the exact files validated by the compiler;
        # an unrelated SQL file still appears as unreviewed debt.
        path=self.root/'crates/job-store/sql/schema/unreviewed.sql'
        path.write_text('CREATE TABLE surprise(id INTEGER);')
        inventory=GATE.inventory(self.root,{DDL.SOURCE.as_posix()})
        self.assertTrue(any(row['path']==path.relative_to(self.root).as_posix() for row in inventory))


if __name__=='__main__':unittest.main()
