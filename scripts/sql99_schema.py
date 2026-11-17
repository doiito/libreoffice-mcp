#!/usr/bin/env python3
"""Compile the reviewed SQL99 DDL subset; no arbitrary physical SQL escapes.

This generator is a build/source gate, not a runtime backend implementation.
The Rust migration loads its checked SQLite output directly.
"""
import argparse
from dataclasses import dataclass
import hashlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = Path('crates/job-store/sql/schema/private_audit_v7.sql')
OUTPUTS = {engine: Path('crates/job-store/sql/adapters') / engine / 'private_audit_v7.sql'
           for engine in ('sqlite', 'postgresql', 'mariadb')}
RECEIPT_SOURCE = Path('crates/job-store/sql/schema/private_receipt_v8.sql')
RECEIPT_OUTPUTS = {engine: path.with_name('private_receipt_v8.sql') for engine, path in OUTPUTS.items()}
FILL_SOURCE = Path('crates/job-store/sql/schema/private_fill_v9.sql')
FILL_OUTPUTS = {engine: path.with_name('private_fill_v9.sql') for engine, path in OUTPUTS.items()}
PREVIEW_SOURCE = Path('crates/job-store/sql/schema/private_preview_v10.sql')
PREVIEW_OUTPUTS = {engine: path.with_name('private_preview_v10.sql') for engine, path in OUTPUTS.items()}
SOURCES = (SOURCE, RECEIPT_SOURCE, FILL_SOURCE, PREVIEW_SOURCE)
FROZEN = {
    SOURCE: '0aed7a7a65b3d75cde06d0359cbae08985f0bcfa25eec9f6c56f89f82f6464ec',
    OUTPUTS['sqlite']: 'f31184b862a55a332727c226d7de3f1619d3eceb3c96956fb5cddbcd00b598a9',
    OUTPUTS['postgresql']: '4d446ce74951513adb61615bd41dfe2c204fdb4575e651a94adb84cf0cad511e',
    OUTPUTS['mariadb']: 'ab682374b05cc8c645893fd8e0004aaf554e0a5519b2a8ffaafa4029eedb6e65',
    RECEIPT_SOURCE: 'bc5936534716dd38a00c3a52d0e4feebe18392c6bdbc594dbc317d7cd64989f5',
    RECEIPT_OUTPUTS['sqlite']: '5307d9faa8a9c1fb4bf15ae159fe84918ebbc0690346c38d1252dff4f3326251',
    RECEIPT_OUTPUTS['postgresql']: 'a00dd805094347016aea2ce3adc5c1e62ad5171e96ef14aae6d081bfb4afa7d4',
    RECEIPT_OUTPUTS['mariadb']: '9e11bb949794089bd13c5c49339f173d2ef886449943d6806ca16b3294073321',
}
# Physical indexes are explicitly reviewed adapter operations, not SQL99 DDL.
INDEXES = (
    ('private_session_expiry', 'llm_private_sessions', ('expires_at',)),
    ('private_blob_tenant', 'llm_private_blobs', ('tenant',)),
    ('private_ref_blob', 'llm_private_refs', ('blob_id', 'tenant')),
    ('private_ref_expiry', 'llm_private_refs', ('expires_at',)),
    ('private_day_identity', 'llm_private_job_days', ('tenant', 'day')),
    ('private_cache_expiry', 'llm_private_cache', ('expires_at',)),
    ('private_cache_blob', 'llm_private_cache', ('blob_id', 'tenant')),
    ('private_claim_expiry', 'llm_private_claims', ('expires_at',)),
)
FILL_INDEXES = (
    ('private_fill_expiry', 'llm_private_fill_authorizations', ('expires_at',)),
    ('private_fill_preview', 'llm_private_fill_authorizations', ('preview_job_id', 'tenant')),
)
PREVIEW_INDEXES = (
    ('private_preview_expiry', 'llm_private_preview_requests', ('expires_at',)),
)
# Cross-migration references have their exact existing key shape recorded here.
# Three-engine tests create these projections; the SQLite migration uses v6.
EXTERNAL_KEYS = {
    'jobs': {('id', 'tenant'): ('VARCHAR(30)', 'VARCHAR(64)')},
    'llm_days': {('tenant', 'day'): ('VARCHAR(64)', 'DECIMAL(19,0)')},
    'attempts': {('job_id', 'attempt', 'token'): ('VARCHAR(30)', 'INTEGER', 'VARCHAR(128)')},
    'llm_private_blobs': {('id', 'tenant'): ('VARCHAR(30)', 'VARCHAR(64)')},
    'llm_private_sessions': {('job_id', 'tenant'): ('VARCHAR(30)', 'VARCHAR(64)')},
}


def need(value, message):
    if not value:
        raise ValueError('SQL99 DDL: ' + message)


@dataclass(frozen=True)
class Column:
    name: str
    kind: str
    size: int | None
    nullable: bool

    def logical_type(self):
        if self.kind == 'DECIMAL':
            return 'DECIMAL(19,0)'
        if self.size is not None:
            return self.kind + '(' + str(self.size) + ')'
        return self.kind


@dataclass(frozen=True)
class ForeignKey:
    columns: tuple[str, ...]
    table: str
    target: tuple[str, ...]


@dataclass(frozen=True)
class Table:
    name: str
    columns: tuple[Column, ...]
    primary: tuple[str, ...]
    unique: tuple[tuple[str, ...], ...]
    foreign: tuple[ForeignKey, ...]
    checks: tuple[str, ...]


def parse(sql):
    # Local import permits the business SQL source gate to call this compiler.
    from sql99_gate import Parser

    class DdlParser(Parser):
        def identifier(self):
            need(self.peek() not in {'CREATE', 'TABLE', 'PRIMARY', 'KEY', 'UNIQUE',
                 'FOREIGN', 'REFERENCES', 'CHECK', 'VARCHAR', 'INTEGER', 'DECIMAL',
                 'BINARY', 'LARGE', 'OBJECT', 'DEFAULT', 'CONSTRAINT'}, 'reserved identifier')
            start = self.pos
            super().identifier()
            value = self.items[start]
            need(len(value) <= 48, 'identifier too long')
            return value

        def names(self):
            self.expect('(')
            names = [self.identifier()]
            while self.take(','):
                names.append(self.identifier())
            self.expect(')')
            need(len(names) == len(set(names)), 'duplicate key column')
            return tuple(names)

        def number(self):
            word = self.peek()
            need(word.isdigit() and str(int(word)) == word, 'canonical positive length required')
            self.pos += 1
            return int(word)

        def column(self):
            name = self.identifier()
            kind = self.peek()
            self.pos += 1
            size = None
            if kind == 'VARCHAR':
                self.expect('('); size = self.number(); self.expect(')')
                need(1 <= size <= 128, 'VARCHAR length outside reviewed bounds')
            elif kind == 'BINARY':
                self.expect('LARGE'); self.expect('OBJECT'); self.expect('(')
                size = self.number(); self.expect(')')
                kind = 'BINARY LARGE OBJECT'
                need(1 <= size <= 262144, 'binary length outside reviewed bounds')
            elif kind == 'DECIMAL':
                self.expect('('); self.expect('19'); self.expect(','); self.expect('0'); self.expect(')')
            else:
                need(kind == 'INTEGER', 'unreviewed logical type')
            nullable = not self.take('NOT')
            if not nullable:
                self.expect('NULL')
            return Column(name, kind, size, nullable)

        def table_definition(self):
            self.expect('CREATE'); self.expect('TABLE')
            name = self.identifier()
            need(name.startswith('llm_private_'), 'unreviewed table namespace')
            self.expect('(')
            columns, unique, foreign, checks = [], [], [], []
            primary = None
            while True:
                if self.take('PRIMARY'):
                    self.expect('KEY')
                    need(primary is None, 'duplicate primary key')
                    primary = self.names()
                elif self.take('UNIQUE'):
                    unique.append(self.names())
                elif self.take('FOREIGN'):
                    self.expect('KEY'); names = self.names(); self.expect('REFERENCES')
                    target = self.identifier()
                    foreign.append(ForeignKey(names, target, self.names()))
                elif self.take('CHECK'):
                    self.expect('(')
                    start = self.pos
                    self.require_kind(self.expression(), 'boolean')
                    expression = self.items[start:self.pos]
                    need(not any(word.upper() in {'SELECT', 'EXISTS', 'COUNT', 'SUM', 'MAX', 'COALESCE'}
                                 for word in expression), 'subquery/function in DDL check')
                    names = {col.name for col in columns}
                    need(all(word in names for word in expression
                             if word[0].islower()), 'unknown column in DDL check')
                    checks.append(' '.join(expression))
                    self.expect(')')
                else:
                    columns.append(self.column())
                if not self.take(','):
                    break
            self.expect(')'); self.expect(';')
            names = {col.name: col for col in columns}
            need(len(names) == len(columns), 'duplicate column')
            need(primary and all(n in names and not names[n].nullable for n in primary), 'missing or nullable primary key')
            need(len(set(unique)) == len(unique), 'duplicate unique key')
            for key in [*unique, *(fk.columns for fk in foreign)]:
                need(all(n in names for n in key), 'key references missing column')
            return Table(name, tuple(columns), primary, tuple(unique), tuple(foreign), tuple(checks))

    parser = DdlParser(sql)
    tables = []
    while parser.peek():
        tables.append(parser.table_definition())
    need(tables, 'empty schema')
    known = {}
    for table in tables:
        need(table.name not in known, 'duplicate table')
        columns = {column.name: column for column in table.columns}
        for fk in table.foreign:
            if fk.table in known:
                target = known[fk.table]
                keys = {target.primary, *target.unique}
                lookup = {col.name: col for col in target.columns}
                need(fk.target in keys, 'foreign key target is not unique')
                kinds = tuple(lookup[name].logical_type() for name in fk.target)
            else:
                need(fk.table in EXTERNAL_KEYS and fk.target in EXTERNAL_KEYS[fk.table], 'unknown or forward foreign key')
                kinds = EXTERNAL_KEYS[fk.table][fk.target]
            need(tuple(columns[name].logical_type() for name in fk.columns) == kinds,
                 'foreign key type/arity mismatch')
        known[table.name] = table
    return tuple(tables)


def render(tables, engine, source_digest, indexes=INDEXES, source=SOURCE, adr='0040'):
    need(engine in OUTPUTS, 'unknown adapter')
    result = ['-- Generated from ' + source.as_posix(), '-- source_sha256=' + source_digest,
              '-- Reviewed physical adapter: ADR-' + adr + '. Do not edit by hand.']
    for table in tables:
        parts = []
        for col in table.columns:
            if col.kind == 'VARCHAR':
                kind = {'sqlite': 'TEXT COLLATE BINARY', 'postgresql': f'VARCHAR({col.size}) COLLATE "C"',
                        'mariadb': f'VARCHAR({col.size}) CHARACTER SET utf8mb4 COLLATE utf8mb4_nopad_bin'}[engine]
                measure = 'length' if engine == 'sqlite' else 'CHAR_LENGTH'
                bounds = f'{measure}({col.name})<={col.size}'
                if engine == 'sqlite':
                    # SQLite length(TEXT) stops at NUL. UTF-8 requires at most
                    # four bytes per scalar, including any otherwise hidden
                    # tail. Preserve the character limit and bound raw bytes.
                    bounds += f' AND length(CAST({col.name} AS BLOB))<={4*col.size}'
            elif col.kind == 'BINARY LARGE OBJECT':
                kind = {'sqlite': 'BLOB', 'postgresql': 'BYTEA',
                        'mariadb': 'BLOB' if col.size <= 65535 else 'MEDIUMBLOB'}[engine]
                measure = 'length' if engine == 'sqlite' else 'OCTET_LENGTH'
                bounds = f'{measure}({col.name})<={col.size}'
            else:
                kind = 'INTEGER' if engine == 'sqlite' or col.kind == 'INTEGER' else 'DECIMAL(19,0)'
                limit = 2147483647 if col.kind == 'INTEGER' else 9223372036854775807
                bounds = f'{col.name}>=0 AND {col.name}<={limit}'
            parts.append(col.name + ' ' + kind + ('' if col.nullable else ' NOT NULL') + ' CHECK(' + bounds + ')')
        parts.append('PRIMARY KEY(' + ','.join(table.primary) + ')')
        parts += ['UNIQUE(' + ','.join(key) + ')' for key in table.unique]
        parts += ['FOREIGN KEY(' + ','.join(key.columns) + ') REFERENCES ' + key.table + '(' + ','.join(key.target) + ')' for key in table.foreign]
        parts += ['CHECK(' + expression + ')' for expression in table.checks]
        suffix = ' STRICT' if engine == 'sqlite' else ' ENGINE=InnoDB' if engine == 'mariadb' else ''
        result.append('CREATE TABLE ' + table.name + ' (\n    ' + ',\n    '.join(parts) + '\n)' + suffix + ';')
    known = {table.name: {col.name for col in table.columns} for table in tables}
    for name, table, columns in indexes:
        need(table in known and all(col in known[table] for col in columns), 'invalid physical index')
        result.append('CREATE INDEX ' + name + ' ON ' + table + '(' + ','.join(columns) + ');')
    return '\n'.join(result) + '\n'


def generated(root=ROOT):
    result = {}
    for source, outputs, indexes, adr in ((SOURCE, OUTPUTS, INDEXES, '0040'),
                                         (RECEIPT_SOURCE, RECEIPT_OUTPUTS, (), '0042'),
                                         (FILL_SOURCE, FILL_OUTPUTS, FILL_INDEXES, '0045'),
                                         (PREVIEW_SOURCE, PREVIEW_OUTPUTS, PREVIEW_INDEXES, '0047')):
        need(not (root/source).is_symlink() and (root/source).resolve().is_relative_to(root.resolve()),
             'redirected logical source')
        raw = (root/source).read_bytes()
        tables = parse(raw.decode('utf-8'))
        digest = hashlib.sha256(raw).hexdigest()
        result.update({path: render(tables, engine, digest, indexes, source, adr)
                       for engine, path in outputs.items()})
    return result


def check(root=ROOT):
    outputs = generated(root)
    expected = {*SOURCES, *outputs}
    actual = {path.relative_to(root) for parent in ('schema', 'adapters')
              for path in (root/'crates/job-store/sql'/parent).rglob('*')
              if path.is_file() and path.name != 'core_v10.sql'}
    need(actual == expected, 'unexpected/missing schema or adapter file')
    need(all(not (root/path).is_symlink() and (root/path).resolve().is_relative_to(root.resolve())
             for path in expected), 'redirected schema/adapter path')
    for path, content in outputs.items():
        need((root/path).read_text() == content, 'physical output drift: ' + path.as_posix())
    for path, digest in FROZEN.items():
        need(hashlib.sha256((root/path).read_bytes()).hexdigest() == digest,
             'frozen schema changed; add a new migration: ' + path.as_posix())
    return {path.as_posix(): hashlib.sha256((root/path).read_bytes()).hexdigest() for path in sorted(expected)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--write', action='store_true', help='generate adapters from reviewed logical source')
    args = parser.parse_args()
    if args.write:
        for path, content in generated().items():
            need(not (ROOT/path).is_symlink() and (ROOT/path).resolve().is_relative_to(ROOT.resolve()),
                 'redirected physical output')
            (ROOT/path).parent.mkdir(parents=True, exist_ok=True)
            (ROOT/path).write_text(content)
    check()
    print('SQL99 logical schema and physical adapters: passed')


if __name__ == '__main__':
    main()
