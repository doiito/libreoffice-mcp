#!/usr/bin/env python3
"""Conservative SQL:1999 subset gate; immutable, explicitly tracked legacy debt.

This is deliberately NOT a complete SQL standard parser/certification. New
syntax must expand the parser and the real three-engine contract together.
"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
CATALOG = Path('crates/job-store/sql/portable')
BASELINE = Path('docs/testing/sql99-legacy.json')
BASELINE_SHA256 = '14ac250f4c455609d8506c79aaf09789357f24247df34102ce87c7867ccae6b5'
ADAPTER_REVIEW = Path('docs/testing/database-adapter-sql.json')
# ADR-0049/0050 explicitly review only these statements and source locations.
# The immutable ADR-0036 legacy debt baseline is not expanded.
ADAPTER_REVIEW_SHA256 = '7ad6f62d13ef5ddc8f23ac801dd7f3c10a9075f11fecc1b3979c639d38cd5203'
SQL_START = re.compile(r'^\s*(?:SELECT\s+|INSERT\s+(?:OR\s+\w+\s+)?INTO\b|UPDATE\s+\w+\s+SET\b|DELETE\s+FROM\b|CREATE\s+(?:TABLE|TEMPORARY|TEMP|INDEX|UNIQUE|TRIGGER|VIEW)\b|DROP\s+(?:TABLE|INDEX|TRIGGER|VIEW)\b|ALTER\s+TABLE\b|PRAGMA\s+|WITH\s+\w+\s+AS\b|BEGIN\s+(?:TRANSACTION|IMMEDIATE|DEFERRED|EXCLUSIVE)\b|(?:COMMIT|ROLLBACK)\s*;|SAVEPOINT\s+|RELEASE\s+SAVEPOINT\b|VACUUM\b|REINDEX\s+|(?:ATTACH|DETACH)\s+DATABASE\b|REPLACE\s+INTO\b|EXPLAIN\s+|FROM\s+|WHERE\s+|ORDER\s+BY\b|AND\s+\w|OR\s+\w|\{DOC_SELECT\})', re.I)
TOKEN = re.compile(r"\s+|--[^\n]*|/\*.*?\*/|'(?:''|[^'])*'|<>|<=|>=|[A-Za-z_][A-Za-z_0-9]*|[0-9]+|[?(),.=<>*;+/-]", re.S)
WORDS = set('SELECT FROM WHERE UPDATE SET COUNT SUM MAX COALESCE CASE WHEN THEN ELSE END IN AND OR IS NOT NULL TRUE FALSE ALL UNION JOIN LEFT OUTER INNER ON AS INSERT INTO VALUES ORDER BY ASC DESC EXISTS'.split())


def need(ok, message):
    if not ok:
        raise ValueError(message)


def tokens(sql):
    result = []
    pos = 0
    while pos < len(sql):
        found = TOKEN.match(sql, pos)
        need(found is not None, 'SQL subset: unsupported token')
        word = found[0]
        pos = found.end()
        if word.isspace() or word.startswith(('--', '/*')):
            continue
        result.append(word)
    return result


class Parser:
    """Typed expression parser for the project's deliberately limited SQL99.

    Scalar/boolean separation rejects SQLite's permissive implicit coercions.
    It validates syntax/shape, not database column types or isolation.
    """
    def __init__(self, sql):
        need(len(sql.encode()) <= 65536, 'SQL subset: statement too large')
        self.items = tokens(sql)
        self.pos = 0

    def peek(self):
        return self.items[self.pos].upper() if self.pos < len(self.items) else ''

    def take(self, word):
        if self.peek() == word:
            self.pos += 1
            return True
        return False

    def expect(self, word):
        need(self.take(word), 'SQL subset: expected ' + word)

    def identifier(self):
        word = self.items[self.pos] if self.pos < len(self.items) else ''
        need(re.fullmatch('[a-z][a-z_0-9]*', word) and word.upper() not in WORDS,
             'SQL subset: expected unquoted identifier')
        self.pos += 1

    def require_kind(self, actual, expected):
        need(actual in {expected, 'null'}, 'SQL subset: expected ' + expected + ' expression')

    def atom(self):
        word = self.peek()
        if self.take('NOT'):
            self.require_kind(self.expression(3), 'boolean')
            return 'boolean'
        if self.take('EXISTS'):
            self.expect('(')
            self.query()
            self.expect(')')
            return 'boolean'
        if self.take('-'):
            self.require_kind(self.expression(6), 'scalar')
            return 'scalar'
        if self.take('('):
            if self.peek() == 'SELECT':
                need(self.query() == 1, 'SQL subset: scalar subquery column count')
                kind = 'scalar'
            else:
                kind = self.expression()
            self.expect(')')
            return kind
        if self.take('CASE'):
            kinds = set()
            self.expect('WHEN')
            while True:
                self.require_kind(self.expression(), 'boolean')
                self.expect('THEN')
                kinds.add(self.expression())
                if not self.take('WHEN'):
                    break
            self.expect('ELSE')
            kinds.add(self.expression())
            self.expect('END')
            kinds.discard('null')
            need(len(kinds) <= 1, 'SQL subset: mixed CASE types')
            return next(iter(kinds), 'null')
        if word in {'COUNT', 'SUM', 'MAX', 'COALESCE'}:
            self.pos += 1
            self.expect('(')
            if word == 'COUNT' and self.take('*'):
                kind = 'scalar'
            else:
                kind = self.expression()
                if word == 'COALESCE':
                    self.expect(',')
                    other = self.expression()
                    need(kind == other or 'null' in {kind, other}, 'SQL subset: mixed COALESCE types')
                    kind = other if kind == 'null' else kind
                    while self.take(','):
                        other = self.expression()
                        need(kind == other or 'null' in {kind, other}, 'SQL subset: mixed COALESCE types')
                        kind = other if kind == 'null' else kind
                else:
                    self.require_kind(kind, 'scalar')
                    kind = 'scalar'
            self.expect(')')
            return kind
        if word == 'NULL':
            self.pos += 1
            return 'null'
        if word in {'TRUE', 'FALSE'}:
            self.pos += 1
            return 'boolean'
        if word == '?' or word.isdigit() or word.startswith("'"):
            self.pos += 1
            return 'scalar'
        self.identifier()
        if self.take('.'):
            self.identifier()
        return 'scalar'

    def expression(self, minimum=0):
        left = self.atom()
        precedence = {'OR': 1, 'AND': 2, '=': 3, '<>': 3, '<': 3, '>': 3,
                      '<=': 3, '>=': 3, 'IS': 3, 'IN': 3, 'NOT': 3,
                      '+': 4, '-': 4, '*': 5, '/': 5}
        while self.peek() in precedence and precedence[self.peek()] >= minimum:
            op = self.peek()
            level = precedence[op]
            self.pos += 1
            if op == 'IS':
                self.take('NOT')
                self.expect('NULL')
                left = 'boolean'
            elif op in {'IN', 'NOT'}:
                self.require_kind(left, 'scalar')
                if op == 'NOT':
                    self.expect('IN')
                self.expect('(')
                if self.peek() == 'SELECT':
                    need(self.query() == 1, 'SQL subset: IN subquery column count')
                else:
                    self.require_kind(self.expression(), 'scalar')
                    while self.take(','):
                        self.require_kind(self.expression(), 'scalar')
                self.expect(')')
                left = 'boolean'
            else:
                right = self.expression(level+1)
                kind = 'boolean' if op in {'OR', 'AND'} else 'scalar'
                self.require_kind(left, kind)
                self.require_kind(right, kind)
                left = 'scalar' if op in {'+', '-', '*', '/'} else 'boolean'
        return left

    def alias(self, required=False):
        if self.take('AS'):
            self.identifier()
        elif self.pos < len(self.items) and re.fullmatch('[a-z][a-z_0-9]*', self.items[self.pos]) and self.peek() not in WORDS:
            self.identifier()
        else:
            need(not required, 'SQL subset: derived table alias required')

    def table(self):
        if self.take('('):
            self.query()
            self.expect(')')
            self.alias(required=True)
        else:
            self.identifier()
            self.alias()

    def select(self):
        self.expect('SELECT')
        count = 0
        while True:
            self.expression()
            self.alias()
            count += 1
            if not self.take(','):
                break
        self.expect('FROM')
        self.table()
        while self.peek() in {'JOIN', 'INNER', 'LEFT'}:
            if self.take('LEFT'):
                self.take('OUTER')
            else:
                self.take('INNER')
            self.expect('JOIN')
            self.table()
            self.expect('ON')
            self.require_kind(self.expression(), 'boolean')
        if self.take('WHERE'):
            self.require_kind(self.expression(), 'boolean')
        return count

    def query(self):
        count = self.select()
        while self.take('UNION'):
            self.expect('ALL')
            need(self.select() == count, 'SQL subset: UNION column count mismatch')
        if self.take('ORDER'):
            self.expect('BY')
            while True:
                self.expression()
                if not self.take('ASC'):
                    self.take('DESC')
                if not self.take(','):
                    break
        return count

    def parse(self):
        if self.peek() == 'SELECT':
            self.query()
        elif self.take('INSERT'):
            self.expect('INTO')
            self.identifier()
            self.expect('(')
            count = 1
            self.identifier()
            while self.take(','):
                self.identifier()
                count += 1
            self.expect(')')
            if self.take('VALUES'):
                self.expect('(')
                actual = 1
                self.require_kind(self.expression(), 'scalar')
                while self.take(','):
                    self.require_kind(self.expression(), 'scalar')
                    actual += 1
                self.expect(')')
            else:
                actual = self.query()
            need(actual == count, 'SQL subset: INSERT column count mismatch')
        elif self.take('DELETE'):
            self.expect('FROM')
            self.identifier()
            self.expect('WHERE')
            self.require_kind(self.expression(), 'boolean')
        else:
            self.expect('UPDATE')
            self.identifier()
            self.expect('SET')
            while True:
                self.identifier()
                self.expect('=')
                self.require_kind(self.expression(), 'scalar')
                if not self.take(','):
                    break
            self.expect('WHERE')
            self.require_kind(self.expression(), 'boolean')
        self.take(';')
        need(self.pos == len(self.items), 'SQL subset: trailing or unsupported syntax')
        return self.items.count('?')


def rust_strings(source):
    """Read Rust string literals while skipping line/nested block comments/chars.

    Exact spelling (rather than whitespace normalization) intentionally fences
    legacy statements, including interpolated query fragments.
    """
    pos = 0
    while pos < len(source):
        if source.startswith('//', pos):
            end = source.find('\n', pos)
            pos = len(source) if end < 0 else end + 1
        elif source.startswith('/*', pos):
            depth = 1
            pos += 2
            while depth and pos < len(source):
                if source.startswith('/*', pos):
                    depth += 1
                    pos += 2
                elif source.startswith('*/', pos):
                    depth -= 1
                    pos += 2
                else:
                    pos += 1
            need(depth == 0, 'unterminated Rust comment')
        else:
            raw = re.match(r'(?:br|r)(#{0,255})"', source[pos:])
            if raw:
                start = pos + raw.end()
                end = source.find('"' + raw[1], start)
                need(end >= 0, 'unterminated Rust raw string')
                yield source[start:end]
                pos = end + 1 + len(raw[1])
            elif source[pos] == '"':
                start = pos + 1
                pos = start
                while pos < len(source) and source[pos] != '"':
                    pos += 2 if source[pos] == '\\' else 1
                need(pos < len(source), 'unterminated Rust string')
                yield source[start:pos]
                pos += 1
            else:
                char = re.match(r"'(?:\\.|[^'\\\n])'", source[pos:])
                pos += len(char[0]) if char else 1


def inventory(root=ROOT, reviewed_ddl=()):
    items = []
    for path in sorted((root / 'crates').rglob('*')):
        relative = path.relative_to(root)
        if not path.is_file() or relative.is_relative_to(CATALOG) or relative.as_posix() in reviewed_ddl:
            continue
        if path.suffix == '.sql':
            items.append({'path': relative.as_posix(), 'kind': 'sqlite-schema',
                          'sha256': hashlib.sha256(path.read_bytes()).hexdigest(), 'count': 1})
        elif path.suffix == '.rs' and 'src' in relative.parts:
            counts = Counter(hashlib.sha256(s.encode()).hexdigest()
                             for s in rust_strings(path.read_text()) if sql_candidate(s))
            for digest, count in sorted(counts.items()):
                items.append({'path': relative.as_posix(), 'kind': 'inline-sql', 'sha256': digest, 'count': count})
    return items


def sql_candidate(value):
    # Leading SQL comments must not hide a new inline statement. Rust string
    # escapes for newlines are normalized for detection, not for debt hashes.
    value = value.replace('\\n', '\n').replace('\\r', '\r').lstrip()
    while value.startswith(('--', '/*')):
        if value.startswith('--'):
            end = value.find('\n')
            value = '' if end < 0 else value[end + 1:].lstrip()
        else:
            end = value.find('*/', 2)
            if end < 0:
                return False
            value = value[end + 2:].lstrip()
    return bool(SQL_START.search(value) or re.search(
        r'^(?:(?:BEGIN|COMMIT|ROLLBACK)$|SET\s+(?:SESSION|TIME\s+ZONE|NAMES|search_path)\b)',
        value, re.I,
    ))


def reject_bare_boolean_markers(sql):
    # SQLite and MariaDB accept numeric truthiness; PostgreSQL does not.
    # Reviewed integer flags must be compared explicitly in shared SQL.
    need(not re.search(
        r'\bCASE\s+WHEN\s+\?[0-9]*(?=\s+(?:THEN|AND|OR)\b)'
        r'|\(\s*\?[0-9]*(?=\s+(?:AND|OR)\b)', sql, re.I,
    ), 'numeric SQL parameter used as a bare boolean expression')


def check(root=ROOT):
    need(hashlib.sha256((root / BASELINE).read_bytes()).hexdigest() == BASELINE_SHA256,
         'immutable SQL debt baseline changed; do not regenerate to bless new SQL')
    baseline = json.loads((root / BASELINE).read_text())
    need(baseline['schema_version'] == 1 and baseline['adr'] == '0036', 'invalid SQL debt baseline')
    approved = {(x['path'], x['kind'], x['sha256']): x['count'] for x in baseline['entries']}
    need(len(approved) == len(baseline['entries']), 'duplicate SQL debt entries')
    review_path = root / ADAPTER_REVIEW
    need(review_path.is_file() and not review_path.is_symlink(), 'missing or redirected database SQL review')
    need(hashlib.sha256(review_path.read_bytes()).hexdigest() == ADAPTER_REVIEW_SHA256,
         'database SQL review changed; explicit ADR review required')
    review = json.loads(review_path.read_text())
    need(review['schema_version'] == 1 and review['adr'] == '0050', 'invalid database SQL review')
    adapters = {}
    for entry in review['entries']:
        key = (entry['path'], entry['kind'], entry['sha256'])
        need(key not in adapters and key not in approved and entry['kind'] == 'inline-sql'
             and type(entry['count']) is int and entry['count'] >= 1
             and entry['category'] in {'adapter_control', 'adapter_metadata', 'adapter_test_fixture', 'portability_fix'}
             and hashlib.sha256(entry['rust_literal'].encode()).hexdigest() == entry['sha256'],
             'invalid or duplicate database SQL review entry')
        adapters[key] = entry['count']
    from sql99_schema import check as check_schema, OUTPUTS, RECEIPT_OUTPUTS, FILL_OUTPUTS
    physical_schema = check_schema(root)
    from database_core_schema import check as check_core
    core_schema = check_core(root)
    physical_schema.update(core_schema)
    from database_schema_profiles import check as check_profiles
    profiles = check_profiles(root)
    physical_schema.update(profiles)
    actual = inventory(root, physical_schema)
    for source in (root / 'crates').rglob('*.rs'):
        if 'src' in source.parts:
            for literal in rust_strings(source.read_text()):
                if sql_candidate(literal):
                    reject_bare_boolean_markers(literal)
    actual_keys = {(x['path'], x['kind'], x['sha256']) for x in actual}
    for item in baseline['entries']:
        if item['kind'] == 'sqlite-schema':
            need((item['path'], item['kind'], item['sha256']) in actual_keys,
                 'frozen SQLite schema removed or changed: ' + item['path'])
    for item in actual:
        key = (item['path'], item['kind'], item['sha256'])
        need(item['count'] <= approved.get(key, adapters.get(key, 0)),
             'unreviewed legacy/new inline SQL: ' + item['path'])
    catalog = {}
    sources = [p for p in (root/'crates').rglob('*.rs') if 'src' in p.parts]
    includes = Counter()
    included_files = set()
    for path in sources:
        for target in re.findall(r'include_str!\(\s*"([^"\n]+)"\s*\)', path.read_text()):
            resolved = (path.parent / target).resolve()
            included_files.add(resolved)
            if resolved.is_relative_to((root / CATALOG).resolve()):
                includes[resolved] += 1
            if resolved in {(root / mapping['sqlite']).resolve() for mapping in (OUTPUTS, RECEIPT_OUTPUTS, FILL_OUTPUTS)}:
                includes[resolved] += 1
    for mapping in (OUTPUTS, RECEIPT_OUTPUTS, FILL_OUTPUTS):
        need(includes[(root / mapping['sqlite']).resolve()] >= 1,
             'reviewed SQLite DDL is not used by Rust migration')
    for path in (*core_schema, *profiles):
        need((root / path).resolve() in included_files,
             'reviewed external core DDL is not used by Rust migration: ' + path)
    for path in sorted((root / CATALOG).glob('*.sql')):
        sql = path.read_text()
        need(includes[path.resolve()] >= 1, 'portable SQL is not used by Rust: ' + path.name)
        catalog[path.stem] = {'sha256': hashlib.sha256(path.read_bytes()).hexdigest(),
                              'parameters': Parser(sql).parse()}
    need(catalog, 'portable SQL catalog missing')
    unknown = [p for p in (root/CATALOG).rglob('*') if p.is_file() and (p.parent != root/CATALOG or p.suffix != '.sql')]
    need(not unknown, 'unexpected portable SQL catalog file')
    remaining_entries = sum((x['path'], x['kind'], x['sha256']) in approved for x in actual)
    remaining_occurrences = sum(x['count'] for x in actual if (x['path'], x['kind'], x['sha256']) in approved)
    requirements = json.loads((root / 'docs/requirements/requirements.json').read_text())
    sql99 = next(row for row in requirements['requirements'] if row['id'] == 'USR-SQL99')
    if sql99['status'] == 'verified':
        need(remaining_entries == 0 and remaining_occurrences == 0,
             'SQL99 legacy debt remains despite verified requirement status')
    return {'shared_statements': catalog, 'reviewed_logical_and_physical_schema': physical_schema,
            'legacy_entries_remaining': remaining_entries,
            'legacy_occurrences_remaining': remaining_occurrences,
            'reviewed_database_adapter_entries': len(adapters),
            'full_backend_compatibility': False}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    try:
        result = check()
        print(json.dumps(result, indent=2))
    except (ValueError, KeyError, OSError) as error:
        raise SystemExit('SQL99 source gate failed: ' + str(error)) from None
