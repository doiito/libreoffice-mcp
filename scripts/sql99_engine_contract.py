#!/usr/bin/env python3
"""Execute production shared SQL on real SQLite, MariaDB and PostgreSQL.

Uses isolated disposable namespaces; not a full application/backend E2E.
Container credentials stay inside containers and never enter argv/reports.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import uuid

from sql99_gate import ROOT, CATALOG, TOKEN, check, need

FIXTURE = Path('tests/fixtures/sql99-contract.sql')


def literal(value,engine='sqlite'):
    if type(value) is bytes:
        from sql99_schema_contract import binary
        return binary(engine,value)
    if type(value) is int:
        return str(value)
    if type(value) is str:
        return "'" + value.replace("'", "''") + "'"
    if value is None:
        return 'NULL'
    raise ValueError('unsupported contract fixture parameter')


def render(sql, values, engine='sqlite'):
    """Only fixture SQL for CLI clients; actual Rust uses bound parameters."""
    values = iter(values)
    parts = []
    start = 0
    for token in TOKEN.finditer(sql):
        if token[0] == '?':
            parts += [sql[start:token.start()], literal(next(values),engine)]
            start = token.end()
    parts.append(sql[start:])
    sentinel = object()
    need(next(values, sentinel) is sentinel, 'extra fixture parameter')
    return ''.join(parts)


def steps():
    result = []

    def direct(sql):
        result.append((None, sql, (), None, None))

    def shared(name, values, case=None, expected=None):
        sql = (ROOT / CATALOG / (name + '.sql')).read_text().strip().rstrip(';')
        result.append((case, sql, values, expected, name))

    def inspect(case, sql, expected):
        result.append((case, sql, (), expected, None))

    from sql99_audit_cases import steps as audit_steps
    audit_steps(direct,shared,inspect)

    direct("INSERT INTO lomcp_schema(singleton,schema_version,state) VALUES(1,10,'active')")
    shared('inspect_schema', (), 'inspect_schema_active', (10, 'active'))

    for name in ('active_jobs', 'fence_counts', 'call_counts'):
        shared(name, ('A',), name + '_empty', (0, 0))
    shared('call_states', ('absent',), 'call_states_empty', (0, 0))
    direct("INSERT INTO jobs (id,tenant,state) VALUES ('1','A','queued'),('2','A','running'),('3','A','failed'),('4','a','queued'),('5','租户甲','running')")
    for tenant, expected, suffix in [('A', (4, 2), 'upper'), ('a', (4, 1), 'lower'), ('租户甲', (4, 1), 'unicode'), ('absent', (4, 0), 'absent')]:
        shared('active_jobs', (tenant,), 'active_jobs_' + suffix, expected)
    direct("INSERT INTO object_fences (id,tenant) VALUES ('1','A'),('2','A'),('3','a')")
    shared('fence_counts', ('A',), 'fence_counts_isolated', (3, 2))
    for i, state in enumerate(('reserved', 'sent', 'settled', 'unknown', 'released')):
        direct('INSERT INTO llm_calls(id,job_id,tenant,state) VALUES (' + ','.join(literal(x) for x in (str(i), 'jobA', 'A', state)) + ')')
    direct("INSERT INTO llm_calls(id,job_id,tenant,state) VALUES ('6','jobB','a','reserved')")
    shared('call_counts', ('A',), 'call_counts_isolated', (6, 5))
    shared('call_states', ('jobA',), 'call_states_all', (2, 1))
    shared('call_states', ('jobB',), 'call_states_other_job', (1, 0))
    direct("INSERT INTO llm_jobs (job_id,charged,token_limit,preview_only,updated_at) VALUES ('jobA',0,4000000000,0,0),('jobB',0,4000000000,0,0)")
    direct("INSERT INTO llm_days VALUES ('A',1,0,4000000000,0,0),('a',1,0,4000000000,0,0),('A',2,0,4000000000,0,0)")
    for index, (charged, flag, name) in enumerate(((4000000000, 0, 'exact_limit'), (4000000001, 1, 'over_limit'), (0, 1, 'sticky_after_refund')), 1):
        now = 4000000000 + index
        shared('job_charge', (charged, charged, now, 'jobA'))
        inspect('job_' + name, "SELECT charged,preview_only,updated_at FROM llm_jobs WHERE job_id='jobA'", (charged, flag, now))
        shared('day_charge', (charged, charged, now, 'A', 1))
        inspect('day_' + name, "SELECT charged,over_budget,updated_at FROM llm_days WHERE tenant='A' AND day=1", (charged, flag, now))
    inspect('job_update_isolation', "SELECT charged,preview_only,updated_at FROM llm_jobs WHERE job_id='jobB'", (0, 0, 0))
    inspect('day_tenant_isolation', "SELECT charged,over_budget,updated_at FROM llm_days WHERE tenant='a' AND day=1", (0, 0, 0))
    inspect('day_date_isolation', "SELECT charged,over_budget,updated_at FROM llm_days WHERE tenant='A' AND day=2", (0, 0, 0))
    from sql99_storage_cases import extend
    extend(direct, shared, inspect)
    from sql99_document_cases import extend as document_cases
    document_cases(direct, shared, inspect)
    return result


def verify_rows(rows, cases):
    expected = [step for step in cases if step[0] is not None]
    need(len(rows) == len(expected), 'engine contract returned incomplete case results')
    result = []
    for row, (name, _, _, want, _) in zip(rows, expected):
        need(tuple(row) == want, 'engine contract mismatch: ' + name)
        result.append({'case': name, 'expected': list(want), 'actual': list(row)})
    return result


def sqlite_run(cases):
    with sqlite3.connect(':memory:') as connection:
        connection.executescript((ROOT / FIXTURE).read_text())
        from sql99_audit_cases import projection,output_sql
        connection.executescript(projection('sqlite'))
        rows = []
        for name, sql, values, _, shared in cases:
            sql=output_sql(sql,shared)
            cursor = connection.execute(sql, values)
            if name is not None:
                found = cursor.fetchall()
                need(len(found) == 1, 'SQLite case row count mismatch')
                rows.append(found[0])
        return {'engine': 'sqlite', 'version': sqlite3.sqlite_version, 'cases': verify_rows(rows, cases)}


def command(argv, sql=None):
    completed = subprocess.run(argv, input=sql, text=True, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, timeout=60, check=False)
    if completed.returncode:
        digest = hashlib.sha256(completed.stderr.encode()).hexdigest()
        raise ValueError('database CLI failed; exit=' + str(completed.returncode) + '; stderr_sha256=' + digest)
    return completed.stdout


def client(engine, container, namespace=None):
    need(re.fullmatch('[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}', container), 'invalid database container name')
    if engine == 'postgresql':
        auth = '''if [ -n "${POSTGRES_PASSWORD_FILE:-}" ]; then
IFS= read -r PGPASSWORD < "$POSTGRES_PASSWORD_FILE" || test -n "$PGPASSWORD" || exit 1
else
PGPASSWORD="${PGPASSWORD:-${POSTGRES_PASSWORD:-}}"
fi
export PGPASSWORD
exec psql -X -w -qAt -F "\t" -v ON_ERROR_STOP=1 -v VERBOSITY=sqlstate -U "${POSTGRES_USER:-postgres}" -d "${LOMCP_SQL99_DB:-${POSTGRES_DB:-postgres}}"'''
        prefix = "SET standard_conforming_strings=on;\n"
    else:
        auth = '''if [ -n "${MARIADB_ROOT_PASSWORD_FILE:-${MYSQL_ROOT_PASSWORD_FILE:-}}" ]; then
IFS= read -r MYSQL_PWD < "${MARIADB_ROOT_PASSWORD_FILE:-$MYSQL_ROOT_PASSWORD_FILE}" || test -n "$MYSQL_PWD" || exit 1
else
MYSQL_PWD="${MARIADB_ROOT_PASSWORD:-${MYSQL_ROOT_PASSWORD:-}}"
fi
export MYSQL_PWD
exec mariadb --user=root --default-character-set=utf8mb4 --batch --raw --skip-column-names --database="${LOMCP_SQL99_DB:-${MARIADB_DATABASE:-${MYSQL_DATABASE:-mysql}}}"'''
        prefix = "SET SESSION sql_mode='ANSI,STRICT_ALL_TABLES,NO_BACKSLASH_ESCAPES';\n"
    argv = ['docker', 'exec', '-i']
    if namespace is not None:
        validate_namespace(namespace)
        argv += ['-e', 'LOMCP_SQL99_DB=' + namespace]
    return [*argv, container, 'sh', '-c', auth], prefix


def validate_namespace(namespace):
    need(re.fullmatch('lomcp_sql99_[a-f0-9]{32}', namespace), 'invalid test namespace')


def database_exists(engine, container, namespace):
    validate_namespace(namespace)
    argv, prefix = client(engine, container)
    if engine == 'postgresql':
        sql = "SELECT COUNT(*) FROM pg_database WHERE datname=" + literal(namespace)
    else:
        sql = "SELECT COUNT(*) FROM information_schema.schemata WHERE schema_name=" + literal(namespace)
    return int(command(argv, prefix + sql + ';\n').strip()) != 0


def in_database(engine, container, script, callback=None):
    """Own one random database, always clean it and verify deletion.

    Only a successful absence probe grants cleanup ownership. Never drop a
    pre-existing namespace, even if a future caller supplies a colliding name.
    """
    namespace = 'lomcp_sql99_' + uuid.uuid4().hex
    validate_namespace(namespace)
    need(not database_exists(engine, container, namespace), 'test namespace collision')
    control, prefix = client(engine, container)
    try:
        command(control, prefix + 'CREATE DATABASE ' + namespace + ';\n')
        argv, prefix = client(engine, container, namespace)
        if callback is not None:
            return callback(argv, prefix + script)
        return command(argv, prefix + script)
    finally:
        # This is test-control adapter SQL, never shared business SQL. Closing
        # the data client first releases its connections in both engines.
        command(control, prefix + 'DROP DATABASE IF EXISTS ' + namespace + ';\n')
        need(not database_exists(engine, container, namespace), 'test namespace cleanup failed')


def fixture_sql(engine):
    fixture = (ROOT / FIXTURE).read_text()
    from sql99_audit_cases import projection
    if engine != 'mariadb':
        return fixture+projection(engine)
    statements = re.sub(r'--[^\n]*', '', fixture).split(';')
    result = []
    for statement in statements:
        statement = statement.strip()
        if not statement:
            continue
        if statement.startswith('CREATE TABLE '):
            statement += ' CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin'
        result.append(statement + ';')
    return '\n'.join(result)+projection(engine)


def fault_cleanup(engine, container):
    def fail(argv, sql):
        completed = subprocess.run(argv, input=sql, text=True, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, timeout=60, check=False)
        need(completed.returncode != 0 and completed.stdout.splitlines() == ['engine-fault-entry'],
             'expected actual SQL failure was not observed')
        return {'actual_sql_failure_observed': True, 'namespace_removed': True,
                'stderr_sha256': hashlib.sha256(completed.stderr.encode()).hexdigest()}
    # Framing proves the authenticated session entered OUR database before the
    # deliberate missing-column error; transport/auth errors cannot pass.
    script = "CREATE TABLE fault_probe (id INTEGER); SELECT 'engine-fault-entry'; SELECT missing_column FROM fault_probe;"
    return in_database(engine, container, script, fail)


def container_run(engine, container, cases):
    client(engine, container)  # validate before any Docker call
    identity = json.loads(command(['docker', 'inspect', '--format', '{{json .Id}}', container]))
    image = json.loads(command(['docker', 'inspect', '--format', '{{json .Image}}', container]))
    script = fixture_sql(engine) + "\nSELECT 'engine-version';\nSELECT version();\n"
    expected = []
    from sql99_audit_cases import output_sql
    for name, sql, values, want, shared in cases:
        sql=output_sql(sql,shared)
        if name is not None:
            script += "SELECT 'case:" + name + "';\n"
            expected.append((name, want))
        script += render(sql, values,engine) + ';\n'
    output = in_database(engine, container, script).splitlines()
    need(len(output) >= 2 and output[0] == 'engine-version', 'database CLI version framing failed')
    version = output[1]
    need((engine == 'postgresql' and version.startswith('PostgreSQL 16.')) or
         (engine == 'mariadb' and version.startswith('10.11.') and 'MariaDB' in version), 'unreviewed database engine version')
    output = output[2:]
    need(len(output) == 2 * len(expected), 'database CLI framing failed')
    rows = []
    for index, (name, want) in enumerate(expected):
        need(output[2*index] == 'case:' + name, 'database CLI case framing failed')
        actual = output[2*index+1].split('\t')
        need(len(actual) == len(want), 'database CLI column count mismatch')
        def decode(value, expected_value):
            if expected_value is None:
                need(value == ('' if engine == 'postgresql' else 'NULL'),
                     'database CLI NULL representation mismatch')
                return None
            return int(value) if type(expected_value) is int else value
        rows.append(tuple(decode(value, w) for value, w in zip(actual, want)))
    return {'engine': engine, 'version': version, 'container_id': identity,
            'image_id': image, 'cases': verify_rows(rows, cases),
            'namespace_kind': 'isolated disposable database', 'namespace_removed': True,
            'failure_cleanup': fault_cleanup(engine, container)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--postgres-container', default='udkp-postgres')
    parser.add_argument('--mariadb-container', default='dqc-mariadb')
    args = parser.parse_args()
    directory = ROOT / 'test-results/sql99'
    directory.mkdir(parents=True, exist_ok=True)
    report = {'scope': 'production shared SQL statements in isolated databases, not full backend integration',
              'full_backend_compatibility': False, 'status': 'running',
              'started_at': datetime.now(timezone.utc).isoformat(), 'engines': []}
    # Content-addressed immutable runs keep earlier failure/success evidence.
    stage = 'source'
    try:
        report['source'] = check()
        report['inputs'] = {p: hashlib.sha256((ROOT/p).read_bytes()).hexdigest()
                            for p in ('scripts/sql99_gate.py', 'scripts/sql99_engine_contract.py', 'scripts/sql99_storage_cases.py', 'scripts/sql99_document_cases.py', 'scripts/sql99_audit_cases.py','scripts/sql99_schema.py',str(FIXTURE), 'docs/testing/sql99-legacy.json')}
        cases = steps()
        exercised = {step[4] for step in cases if step[4] is not None}
        need(exercised == set(report['source']['shared_statements']), 'shared SQL has no real engine contract')
        stage = 'sqlite'
        report['engines'].append(sqlite_run(cases))
        stage = 'postgresql'
        report['engines'].append(container_run('postgresql', args.postgres_container, cases))
        stage = 'mariadb'
        report['engines'].append(container_run('mariadb', args.mariadb_container, cases))
        report['status'] = 'passed'
    except (ValueError, OSError, subprocess.SubprocessError, sqlite3.Error, StopIteration) as error:
        # Never include raw DB diagnostics, SQL or credential-related values.
        report['status'] = 'failed'
        report['failed_stage'] = stage
        report['error_type'] = type(error).__name__
        report['error_sha256'] = hashlib.sha256(str(error).encode()).hexdigest()
        diagnostic = re.fullmatch(r'database CLI failed; exit=(-?[0-9]+); stderr_sha256=([a-f0-9]{64})', str(error))
        if diagnostic:
            report['cli_exit_code'] = int(diagnostic[1])
            report['cli_stderr_sha256'] = diagnostic[2]
    report['finished_at'] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, ensure_ascii=False, indent=2) + '\n'
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    (directory / (digest + '.json')).write_text(encoded)
    (directory / 'result.json').write_text(encoded)
    print('SQL99 real engine contract: ' + report['status'] + '; test-results/sql99/' + digest + '.json')
    return 0 if report['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())
