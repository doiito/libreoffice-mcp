"""Diagnostic observations accept all legitimate actors and reject private data."""
import copy
import json
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'examples'))
from lomcp_io_diagnostics import io_snapshot, io_resource, read_io_diagnostics


def full_snapshot():
    return {'schema_version':2,'accepting':True,'in_flight':289,'pending_cancellations':64,
            'operation_failures':0,'cancellation_failures':0,
            'operations':{'suggestion_execution':256,'metadata_query':32,'cancellation':1},
            'activity':{'queued':{'metadata_query':30},
                        'executing':{'suggestion_execution':256,'metadata_query':2,'cancellation':1},
                        'oldest_queued_ms':{'metadata_query':10},
                        'oldest_executing_ms':{'suggestion_execution':1000,'metadata_query':20,'cancellation':0},
                        'phases':{'async_wait':256,'metadata_sql':1,'metadata_lock':2}}}


class ActivityContractTests(unittest.TestCase):
    def test_legacy_and_full_289_actor_snapshots_remain_readable(self):
        current=full_snapshot()
        self.assertTrue(io_snapshot(current))
        self.assertTrue(io_snapshot({k:v for k,v in current.items() if k not in {'schema_version','activity'}}))
        self.assertTrue(io_resource({'schema_version':1,'scope':'stdio_operator','available':True,'io':current}))
        self.assertTrue(io_resource({'schema_version':1,'scope':'stdio_operator','available':False,'io':None}))

    def test_unknown_private_fields_inconsistent_counts_and_invalid_ages_are_rejected(self):
        edits=[lambda x:x.update(tenant='private-value'),
               lambda x:x.update(in_flight=290),
               lambda x:x['operations'].update({'private-value':1}),
               lambda x:x['activity']['phases'].update({'private-value':1}),
               lambda x:x['activity']['oldest_queued_ms'].update(metadata_query=-1),
               lambda x:x['activity']['oldest_queued_ms'].update(metadata_query=True),
               lambda x:x['activity']['executing'].update(metadata_query=3),
               lambda x:x['activity']['phases'].update(metadata_sql=2),
               lambda x:x['activity']['oldest_executing_ms'].pop('cancellation'),
               lambda x:x['activity']['queued'].update(metadata_query=0)]
        for edit in edits:
            value=copy.deepcopy(full_snapshot());edit(value)
            with self.subTest(edit=edit):self.assertFalse(io_snapshot(value))
        self.assertFalse(io_resource({'schema_version':1,'scope':'tenant-private-value','available':True,'io':full_snapshot()}))


class ActivityReadTests(unittest.IsolatedAsyncioTestCase):
    async def test_client_reads_bounded_advisory_data_and_redacts_invalid_responses(self):
        valid={'schema_version':1,'scope':'stdio_operator','available':True,'io':full_snapshot()}
        class Client:
            def __init__(self,text):self.text=text
            async def read_resource(self,uri):return SimpleNamespace(contents=[SimpleNamespace(text=self.text)])
        self.assertEqual(await read_io_diagnostics(Client(json.dumps(valid))),valid)
        for text in ['{"scope":"private-value","scope":"private-value"}',
                     json.dumps({**valid,'private-value':'secret'}),'private-value'*2000]:
            with self.assertRaisesRegex(ValueError,'^INVALID_IO_DIAGNOSTIC$'):
                await read_io_diagnostics(Client(text))
