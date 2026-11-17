"""Failure evidence must be useful without exposing untrusted stderr."""
import importlib.util
import asyncio
import json
from pathlib import Path
import unittest

SPEC=importlib.util.spec_from_file_location('service_diagnostics',Path(__file__).resolve().parents[1]/'scripts/service_diagnostics.py')
MODULE=importlib.util.module_from_spec(SPEC);SPEC.loader.exec_module(MODULE)


class DiagnosticTests(unittest.TestCase):
    def record(self):
        return {"code":"SERVICE_FAILURE","message":"SHUTDOWN_TIMEOUT","lifecycle":{"phase":"shutdown","shutdown":{
            "reason":"deadline","waiting_for":"worker","elapsed_ms":1001,"unjoined_worker_tasks":2,"unjoined_maintenance_tasks":0,
            "phases":{"publishing":1,"recording_failure":1}},"earlier":[{"phase":"input","code":"INVALID_MCP_FRAME"}]}}
    def test_fragmented_fixed_diagnostic_keeps_phase_and_original_failure(self):
        capture=MODULE.DiagnosticCapture();data=json.dumps(self.record()).encode()+b'\n'
        for i in range(0,len(data),7):capture.feed(data[i:i+7])
        capture.finish();summary=capture.summary()
        self.assertEqual(summary['diagnostics'],[self.record()]);self.assertEqual(summary['rejected_lines'],0)
        self.assertFalse(summary['truncated'])
    def test_io_counters_are_bounded_and_unknown_operation_labels_are_not_retained(self):
        value=self.record()
        value['lifecycle']['shutdown']['io']={"accepting":False,"in_flight":2,"pending_cancellations":1,"operation_failures":0,"cancellation_failures":0,"operations":{"metadata_query":1,"cancellation":1}}
        capture=MODULE.DiagnosticCapture();capture.feed(json.dumps(value).encode()+b'\n')
        self.assertEqual(capture.summary()['diagnostics'],[value])
        for edit in [lambda io:io['operations'].update({'/private/document':1}),lambda io:io.update(pending_cancellations=65),lambda io:io.update(in_flight=True),lambda io:io.update(in_flight=3)]:
            candidate=json.loads(json.dumps(value));edit(candidate['lifecycle']['shutdown']['io'])
            capture=MODULE.DiagnosticCapture();capture.feed(json.dumps(candidate).encode()+b'\n')
            self.assertEqual(capture.summary()['diagnostics'],[])
            self.assertNotIn('/private/document',json.dumps(capture.summary()))
    def test_unknown_private_payload_and_duplicate_keys_are_never_retained(self):
        values=[b'panic: private-document-value and credential=do-not-retain\n',
                b'{"code":"SERVICE_FAILURE","message":"SERVICE_FAILED","private":"credential"}\n',
                b'{"code":"SERVICE_FAILURE","message":"SERVICE_FAILED","message":"SHUTDOWN_TIMEOUT"}\n']
        record=self.record();record['lifecycle']['shutdown']['phases']={'/private/document':2}
        values.append(json.dumps(record).encode()+b'\n')
        capture=MODULE.DiagnosticCapture()
        for value in values:capture.feed(value)
        capture.finish();summary=capture.summary()
        self.assertEqual(summary['diagnostics'],[]);self.assertEqual(summary['rejected_lines'],len(values))
        text=json.dumps(summary)
        for private in ['private-document-value','credential','do-not-retain','/private/document']:self.assertNotIn(private,text)
    def test_byte_line_and_record_limits_bound_adversarial_stderr(self):
        capture=MODULE.DiagnosticCapture()
        for _ in range(64):capture.feed(b'x'*8192)
        capture.feed(b'\n');capture.finish();summary=capture.summary()
        self.assertEqual(summary['prefix_bytes'],capture.MAX_BYTES);self.assertTrue(summary['truncated'])
        self.assertLessEqual(len(capture.buffer),capture.MAX_LINE)
        capture=MODULE.DiagnosticCapture();data=json.dumps(self.record()).encode()+b'\n'
        for _ in range(100):capture.feed(data)
        self.assertEqual(len(capture.summary()['diagnostics']),capture.MAX_RECORDS);self.assertTrue(capture.truncated)
    def test_invalid_counter_types_unknown_codes_and_partial_frames_are_rejected(self):
        for edit in [lambda value:value['lifecycle']['shutdown'].update(unjoined_worker_tasks=True),
                     lambda value:value['lifecycle']['shutdown'].update(unjoined_worker_tasks=999999),
                     lambda value:value.update(message='private-message'),
                     lambda value:value['lifecycle'].update(phase='private-stage')]:
            value=self.record();edit(value);capture=MODULE.DiagnosticCapture();capture.feed(json.dumps(value).encode()+b'\n')
            self.assertEqual(capture.summary()['diagnostics'],[])
        capture=MODULE.DiagnosticCapture();capture.feed(b'{"truncated":');capture.finish()
        self.assertEqual(capture.summary()['rejected_lines'],1)


class LiveDiagnosticTests(unittest.IsolatedAsyncioTestCase):
    async def test_one_observation_uses_only_the_fixed_resource(self):
        value={'schema_version':1,'scope':'stdio_operator','available':False,'io':None}
        calls=[]
        class Peer:
            async def rpc(self,method,arguments):
                calls.append((method,arguments))
                return {'contents':[{'text':json.dumps(value)}]}
        self.assertEqual(await MODULE.observe_live_io(Peer()),{'status':'observed','value':value})
        self.assertEqual(calls,[('resources/read',{'uri':'lomcp://diagnostics/io'})])

    async def test_malformed_or_private_responses_are_not_retained(self):
        class Peer:
            def __init__(self,value):self.value=value
            async def rpc(self,*_):return self.value
        for reply in [None,{'contents':[]},{'contents':[{'text':'private-password'}]},
                      {'contents':[{'text':'x'*16385}]},
                      {'contents':[{'text':json.dumps({'schema_version':1,'scope':'stdio_operator','available':False,'io':None,'private':'password'})}]}]:
            result=await MODULE.observe_live_io(Peer(reply))
            self.assertIn(result['status'],{'invalid','unavailable'})
            self.assertEqual(set(result),{'status'})
            self.assertNotIn('password',json.dumps(result))

    async def test_diagnostic_timeout_and_transport_failure_do_not_retry(self):
        class SlowPeer:
            calls=0
            async def rpc(self,*_):
                self.calls+=1
                await asyncio.sleep(10)
        peer=SlowPeer()
        self.assertEqual(await MODULE.observe_live_io(peer,seconds=0.01),{'status':'timeout'})
        self.assertEqual(peer.calls,1)
        class FailedPeer:
            async def rpc(self,*_):raise RuntimeError('private-password')
        self.assertEqual(await MODULE.observe_live_io(FailedPeer()),{'status':'unavailable'})


if __name__=='__main__':unittest.main()
