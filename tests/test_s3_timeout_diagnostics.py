"""Own-service timeout observations must be bounded and exclude business data."""
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/'scripts'))
from s3_timeout_diagnostics import snapshot


class TimeoutDiagnosticTests(unittest.TestCase):
    def test_snapshots_only_fixed_counts_never_ids_values_or_unknown_stages(self):
        with tempfile.TemporaryDirectory() as directory:
            workspace=Path(directory)
            (workspace/'state').mkdir()
            with sqlite3.connect(workspace/'state/jobs.db') as db:
                db.executescript("CREATE TABLE jobs(id TEXT,state TEXT,stage TEXT,body TEXT); CREATE TABLE storage_publications(id TEXT);")
                db.execute('INSERT INTO jobs VALUES(?,?,?,?)',('secret-id','running','private-payload','secret-value'))
                db.execute('INSERT INTO storage_publications VALUES(?)',('secret-output',))
            result=snapshot(SimpleNamespace(returncode=None),workspace)
            self.assertEqual(result['jobs'],{'states':{'running':1},'stages':{'unknown':1}})
            self.assertEqual(result['pending_publications'],1)
            for value in ('secret','private-payload',directory):
                self.assertNotIn(value,json.dumps(result))

    def test_unavailable_database_is_fixed_code_and_never_created(self):
        with tempfile.TemporaryDirectory() as directory:
            result=snapshot(SimpleNamespace(returncode=1),Path(directory))
            self.assertEqual(result['database_observation'],'unavailable_or_busy')
            self.assertFalse((Path(directory)/'state/jobs.db').exists())
            self.assertNotIn(directory,json.dumps(result))
