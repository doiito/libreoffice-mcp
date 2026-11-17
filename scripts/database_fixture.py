"""Read-only scalar inspection/configuration for owned real-engine MCP fixtures.

Production SQL still uses bound SQLx values. This CLI-only test adapter quotes
curated fixture parameters with the existing SQL99 test renderer and never
prints SQL, private rows or credentials. It cannot inspect arbitrary columns.
"""
import json
import re

from sql99_engine_contract import command, need, render


class DatabaseFixture:
    def __init__(self, engine, argv, prefix, namespace, credentials):
        need(engine in {"postgresql", "mariadb"}, "unsupported fixture backend")
        self.engine = engine
        self.argv = list(argv)
        self.prefix = prefix
        self.namespace = namespace
        self.credentials = credentials

    def configure(self, path):
        with path.open("a") as stream:
            stream.write(f'\n[database]\nbackend={json.dumps(self.engine)}\nhost="127.0.0.1"\n'
                         f'port={5432 if self.engine == "postgresql" else 3307}\n'
                         f'database={json.dumps(self.namespace)}\ncredentials_file={json.dumps(str(self.credentials))}\n'
                         'tls="disable"\nallow_insecure_loopback=true\nconnect_timeout_secs=5\n'
                         'statement_timeout_secs=10\nmax_connections=8\n')

    def scalar(self, sql, parameters=()):
        # The current workflow requires counts, exact charge totals and fixed
        # state vocabulary only. Do not generalize this to private blob reads.
        need(sql.startswith("SELECT ") and ";" not in sql and
             ("count(" in sql.lower() or "sum(" in sql.lower() or sql.startswith("SELECT state FROM ")),
             "fixture query outside reviewed scalar subset")
        rows = command(self.argv, self.prefix + render(sql, parameters, self.engine) + ";\n").splitlines()
        need(len(rows) == 1 and "\t" not in rows[0], "fixture scalar result framing")
        value = rows[0]
        if re.fullmatch(r"-?[0-9]+", value):
            return int(value)
        need(value in {"reserved", "sent", "settled", "unknown", "released", "consumed", "authorized"},
             "fixture state outside fixed vocabulary")
        return value
