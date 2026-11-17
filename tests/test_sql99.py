"""Adversarial checks for source/rule bypasses; real engines have a separate gate."""
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts'))
import sql99_gate as GATE
import sql99_engine_contract as CONTRACT


class SqlSubsetTests(unittest.TestCase):
    def test_integer_flags_cannot_be_bare_boolean_parameters(self):
        for sql in (
            "SELECT CASE WHEN ?3 THEN result ELSE NULL END FROM jobs",
            "SELECT id FROM jobs WHERE state='running' AND (?2 AND owner<>?3)",
        ):
            with self.subTest(sql=sql), self.assertRaisesRegex(ValueError, 'bare boolean'):
                GATE.reject_bare_boolean_markers(sql)
        for sql in (
            "SELECT CASE WHEN ?3=1 THEN result ELSE NULL END FROM jobs",
            "SELECT id FROM jobs WHERE state='running' AND (?2=1 AND owner<>?3)",
        ):
            GATE.reject_bare_boolean_markers(sql)

    def test_standard_case_strings_comments_and_parameters(self):
        self.assertEqual(GATE.Parser("INSERT INTO jobs(id,tenant,state) VALUES(?,?,'reserved')").parse(),2)
        self.assertEqual(GATE.Parser('DELETE FROM jobs WHERE tenant = ? AND state IS NOT NULL').parse(),1)
        sql = "-- LIMIT is a comment\nSELECT COALESCE(SUM(CASE WHEN tenant = ? THEN 1 ELSE 0 END),0), 'it''s ? ON CONFLICT' FROM jobs WHERE state IN ('a','b') /* PRAGMA */;"
        self.assertEqual(GATE.Parser(sql).parse(), 1)
        rendered = CONTRACT.render(sql, ("租户'甲",))
        self.assertIn("tenant = '租户''甲'", rendered)
        self.assertIn("'it''s ? ON CONFLICT'", rendered)
        with self.assertRaisesRegex(ValueError, 'extra fixture parameter'):
            CONTRACT.render('SELECT ?', (1, None))

    def test_vendor_syntax_implicit_boolean_arithmetic_and_interpolation_fail(self):
        bad = [
            'INSERT INTO jobs(id,tenant) VALUES(?)',
            'INSERT INTO jobs(id) VALUES(?,?)',
            'INSERT INTO jobs(id) VALUES(tenant = ?)',
            'INSERT INTO jobs(id) VALUES(?),(?)',
            'INSERT INTO jobs(id) VALUES(?) ON CONFLICT DO NOTHING',
            'DELETE FROM jobs',
            'DELETE FROM jobs WHERE tenant',
            'DELETE FROM jobs WHERE tenant = ? LIMIT 1',
            'DELETE FROM jobs WHERE tenant = ?; DELETE FROM jobs WHERE tenant = ?',
            'PRAGMA foreign_keys=OFF',
            'SELECT COUNT(*) FROM jobs LIMIT 1',
            'SELECT COUNT(*) FROM jobs FETCH FIRST 1 ROW ONLY',
            'SELECT SUM(tenant = ?) FROM jobs',
            'SELECT IFNULL(charged,0) FROM llm_jobs',
            'SELECT max(charged,0) FROM llm_jobs',
            'SELECT COUNT(*) FROM `jobs`',
            'SELECT COUNT(*) FROM {table}',
            'SELECT COUNT(*) FROM jobs WHERE tenant=$1',
            'SELECT COUNT(*) FROM jobs; DELETE FROM jobs',
            'UPDATE llm_jobs SET charged=? ON CONFLICT DO NOTHING',
            'SELECT COUNT(*) FROM jobs /* unterminated',
            'SELECT COUNT(*) FROM jobs WHERE id=?1',
            'SELECT COALESCE(tenant = ?,0) FROM jobs',
            'SELECT CASE WHEN tenant THEN 1 ELSE 0 END FROM jobs',
            'SELECT COUNT(*) FROM (SELECT tenant FROM jobs)',
            'INSERT INTO jobs (id) SELECT ? FROM jobs UNION ALL SELECT ?,? FROM jobs',
            'SELECT COUNT(*) FROM jobs WHERE id IS DISTINCT FROM ?',
            'SELECT COUNT(*) FROM jobs WHERE tenant != ?',
        ]
        for sql in bad:
            with self.subTest(sql=sql), self.assertRaises(ValueError):
                GATE.Parser(sql).parse()

    def test_rust_lexer_handles_raw_strings_chars_and_nested_comments(self):
        source = '''// "SELECT hidden"
/* "DELETE hidden" /* "UPDATE hidden" */ */
let quote = '"'; let slash = '\\';
let a = r###"SELECT visible"###;
let b = "UPDATE also_visible";
'''
        strings = list(GATE.rust_strings(source))
        self.assertEqual(strings, ['SELECT visible', 'UPDATE also_visible'])

    def test_missing_engine_cases_and_missing_rows_are_fail_closed(self):
        cases = CONTRACT.steps()
        with self.assertRaisesRegex(ValueError, 'incomplete'):
            CONTRACT.verify_rows([], cases)
        with self.assertRaisesRegex(ValueError, 'invalid database container'):
            CONTRACT.container_run('postgresql', 'bad;name', cases)
        exercised = {s[4] for s in cases if s[4] is not None}
        self.assertEqual(exercised, {p.stem for p in (ROOT/GATE.CATALOG).glob('*.sql')})
        self.assertFalse(GATE.check()['full_backend_compatibility'])

    def test_test_namespace_collision_never_grants_drop_permission(self):
        with patch.object(CONTRACT, 'database_exists', return_value=True), patch.object(CONTRACT, 'command') as execute:
            with self.assertRaisesRegex(ValueError, 'collision'):
                CONTRACT.in_database('postgresql', 'postgres-test', 'SELECT 1')
            execute.assert_not_called()
        with patch.object(CONTRACT, 'database_exists', side_effect=[False, False]), patch.object(CONTRACT, 'command') as execute:
            def fail(argv, script):
                raise RuntimeError('injected test failure')
            with self.assertRaisesRegex(RuntimeError, 'injected test failure'):
                CONTRACT.in_database('postgresql', 'postgres-test', 'SELECT 1', fail)
            self.assertIn('CREATE DATABASE lomcp_sql99_', execute.call_args_list[0].args[1])
            self.assertIn('DROP DATABASE IF EXISTS lomcp_sql99_', execute.call_args_list[1].args[1])

    def test_transport_failure_cannot_pass_the_real_sql_fault_check(self):
        def session(engine, container, script, callback):
            return callback(['fake-client'], script)
        with patch.object(CONTRACT, 'in_database', side_effect=session), patch.object(CONTRACT.subprocess, 'run', return_value=SimpleNamespace(returncode=1, stdout='', stderr='transport refused')):
            with self.assertRaisesRegex(ValueError, 'actual SQL failure'):
                CONTRACT.fault_cleanup('postgresql', 'postgres-test')


class SqlDebtGateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for source in (ROOT/'crates').rglob('*'):
            if source.is_file() and source.suffix in {'.rs', '.sql', '.json'}:
                target = self.root / source.relative_to(ROOT)
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, target)
        target = self.root / GATE.BASELINE
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT/GATE.BASELINE, target)
        shutil.copyfile(ROOT/GATE.ADAPTER_REVIEW, self.root/GATE.ADAPTER_REVIEW)
        requirements = self.root/'docs/requirements/requirements.json'
        requirements.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT/'docs/requirements/requirements.json', requirements)

    def test_current_source_passes(self):
        result = GATE.check(self.root)
        self.assertEqual(len(result['shared_statements']), 67)
        self.assertEqual(result['legacy_entries_remaining'], 137)
        self.assertEqual(result['legacy_occurrences_remaining'], 149)

    def test_verified_status_requires_zero_legacy_debt(self):
        path = self.root/'docs/requirements/requirements.json'
        data = json.loads(path.read_text())
        next(row for row in data['requirements'] if row['id'] == 'USR-SQL99')['status'] = 'verified'
        path.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, 'legacy debt remains'):
            GATE.check(self.root)

    def test_new_or_changed_inline_sql_fails(self):
        target = self.root/'crates/job-store/src/unreviewed.rs'
        for statement in ('SELECT COUNT(*) FROM jobs LIMIT 1', '-- comment\n/* PRAGMA */ SELECT COUNT(*) FROM jobs', '/* head */\nUPDATE jobs SET state=1'):
            target.write_text('const SQL: &str = r##"' + statement + '"##;')
            with self.assertRaisesRegex(ValueError, 'unreviewed'):
                GATE.check(self.root)

    def test_adapter_directory_is_not_an_sql_exemption(self):
        target = self.root/'crates/job-store/src/database/external.rs'
        original = target.read_text()
        for statement in ('SELECT secret FROM jobs', 'SET SESSION sql_mode = \'\'', 'COMMIT'):
            target.write_text(original + '\nconst UNREVIEWED: &str = "' + statement + '";\n')
            with self.subTest(statement=statement), self.assertRaisesRegex(ValueError, 'unreviewed'):
                GATE.check(self.root)

    def test_external_schema_and_review_cannot_drift(self):
        target = self.root/'crates/job-store/sql/adapters/mariadb/core_v10.sql'
        original = target.read_text()
        target.write_text(original.replace('id VARCHAR(64)', 'id VARCHAR(30)'))
        with self.assertRaisesRegex(ValueError, 'generated output drift'):
            GATE.check(self.root)
        target.write_text(original)
        review = self.root/GATE.ADAPTER_REVIEW
        review.write_text(review.read_text() + '\n')
        with self.assertRaisesRegex(ValueError, 'database SQL review changed'):
            GATE.check(self.root)

    def test_external_schema_must_remain_connected_to_runtime(self):
        target = self.root/'crates/job-store/src/database/schema.rs'
        target.write_text(target.read_text().replace(
            'include_str!("../../sql/adapters/mariadb/core_v10.sql")', '""'))
        with self.assertRaisesRegex(ValueError, 'not used by Rust migration'):
            GATE.check(self.root)

    def test_schema_profile_is_independent_and_pinned(self):
        target = self.root/'crates/job-store/sql/profiles/mariadb-v10.json'
        profile = json.loads(target.read_text())
        profile['steps'][-1] = '0' * 64
        target.write_text(json.dumps(profile))
        with self.assertRaisesRegex(ValueError, 'reviewed schema profile changed'):
            GATE.check(self.root)

    def test_profile_catalog_cannot_omit_engine_or_fk_actions(self):
        target = self.root/'crates/job-store/src/database/schema_queries.rs'
        original = target.read_text()
        for fragment in ('update_rule,delete_rule', "coalesce(engine,'')"):
            target.write_text(original.replace(fragment, "'omitted'"))
            with self.subTest(fragment=fragment), self.assertRaisesRegex(ValueError, 'catalog query drift'):
                GATE.check(self.root)

    def test_regenerating_debt_baseline_and_deleting_old_schema_fail(self):
        path = self.root/GATE.BASELINE
        original = path.read_bytes()
        data = json.loads(original)
        data['entries'].append({'path': 'new.rs', 'kind': 'inline-sql', 'sha256': '0'*64, 'count': 1})
        path.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, 'immutable SQL debt baseline'):
            GATE.check(self.root)
        path.write_bytes(original)
        (self.root/'crates/job-store/src/schema_v1.sql').unlink()
        with self.assertRaisesRegex(ValueError, 'frozen SQLite schema'):
            GATE.check(self.root)

    def test_portable_query_cannot_be_replaced_with_vendor_sql(self):
        (self.root/GATE.CATALOG/'active_jobs.sql').write_text('SELECT COUNT(*) FROM jobs LIMIT 1')
        with self.assertRaisesRegex(ValueError, 'unsupported syntax'):
            GATE.check(self.root)

    def test_unused_portable_query_is_not_evidence(self):
        (self.root/GATE.CATALOG/'unused.sql').write_text('SELECT COUNT(*) FROM jobs')
        with self.assertRaisesRegex(ValueError, 'not used by Rust'):
            GATE.check(self.root)


if __name__ == '__main__':
    unittest.main()
