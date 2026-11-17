"""Bounded SDK observations retain no wire values or untrusted stderr."""
import asyncio
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace as NS
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'scripts'))
from observed_sdk import WireTrace,StreamProxy,StderrPipe,error_kinds,error_codes,owned_process


def message(**fields):return NS(message=NS(root=NS(**fields)))


class WireTests(unittest.TestCase):
    def test_direct_envelope_and_legacy_root_wrapper_have_the_same_fixed_observation(self):
        for request,response in [(NS(message=NS(method='initialize',id=1)),NS(message=NS(id=1,result={}))),
                                 (message(method='initialize',id=1),message(id=1,result={}))]:
            trace=WireTrace();trace.note('out',request);trace.note('in',response)
            self.assertEqual([row['method'] for row in trace.summary()['events']],['initialize','initialize'])
            self.assertEqual(trace.summary()['pending_requests'],0)
    def test_owned_child_matches_the_mounted_proc_namespace_and_never_the_caller_pid(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);proc=root/'proc';task=proc/'self/task/900001';task.mkdir(parents=True)
            (proc/'self/stat').write_text('900001 (python worker) S 1 0')
            (task/'children').write_text('900002 900003')
            binary=root/'lomcp';binary.write_bytes(b'owned fixture program')
            for identifier,parent in [('900002','900001'),('900003','1')]:
                child=proc/identifier;child.mkdir()
                (child/'stat').write_text(identifier+' (lomcp) S '+parent+' 0')
            with patch('observed_sdk.snapshot',return_value={'service_running':True}) as probe, \
                 patch('observed_sdk.os.readlink',return_value=str(binary)):
                result=owned_process(binary,root,proc)
            self.assertEqual(result['ownership'],'matched_direct_child')
            self.assertEqual(probe.call_count,1);self.assertEqual(probe.call_args.args[0].pid,900002)
    def test_method_association_and_private_fields_never_enter_the_trace(self):
        trace=WireTrace()
        trace.note('out',message(method='initialize',id='private-secret-id',params={'password':'private-password'}))
        trace.note('in',message(id='private-secret-id',result={'private':'private-document'}))
        trace.note('out',message(method='/private/path',params={'token':'private-token'}))
        value=trace.summary()
        self.assertEqual([row['method'] for row in value['events']],['initialize','initialize','unknown'])
        self.assertEqual(value['pending_requests'],0)
        self.assertNotIn('private',json.dumps(value))

    def test_oversized_ids_and_error_payloads_are_bounded_without_breaking_forwarding(self):
        trace=WireTrace()
        trace.note('out',message(method='initialize',id=2**100000,params={'private':'secret'}))
        trace.note('out',message(method='server/discover',id=1))
        trace.note('in',message(id=1,error=NS(code=-32601,message='private-error',data='private-secret')))
        value=trace.summary()
        self.assertEqual(value['events'][-1]['error_code'],-32601)
        self.assertNotIn('private',json.dumps(value));self.assertEqual(value['pending_requests'],0)

    def test_first_handshake_is_retained_with_bounded_tail_and_pending_map(self):
        trace=WireTrace()
        trace.note('out',message(method='server/discover',id=0))
        for i in range(1000):trace.note('out',message(method='tools/call',id=i+1))
        value=trace.summary()
        self.assertEqual(value['event_count'],1001);self.assertEqual(len(value['events']),64)
        self.assertEqual(value['events'][0]['method'],'server/discover')
        self.assertEqual(value['pending_requests'],256)

    def test_error_groups_do_not_retain_raw_exception_messages(self):
        error=ExceptionGroup('private-detail',[TimeoutError('private-password'),OSError('private-document')])
        self.assertEqual(error_kinds(error),['timeout','transport_error'])
        self.assertEqual(error_kinds(asyncio.CancelledError()),['cancelled'])

    def test_only_bounded_integer_mcp_codes_survive_error_collection(self):
        class MCPError(Exception):
            def __init__(self,code):self.code=code;super().__init__('private-password')
        error=ExceptionGroup('private-group',[MCPError(-32001),MCPError(-32000),MCPError('private-value'),MCPError(2**80),MCPError(True)])
        self.assertEqual(error_codes(error),[-32001,-32000])
        self.assertNotIn('private',json.dumps(error_codes(error)))

    @unittest.skipUnless(os.name=='posix','acceptance stderr pipe uses POSIX descriptors; real SDK gate runs on Linux')
    def test_stderr_pipe_preserves_only_allowlisted_records_and_has_bounded_close(self):
        pipe=StderrPipe()
        pipe.writer.write('private-password\n{"code":"SERVICE_FAILURE","message":"STORAGE_UNAVAILABLE"}\n')
        pipe.writer.flush();pipe.close()
        value=pipe.summary()
        self.assertNotIn('private',json.dumps(value))
        self.assertEqual(value['diagnostics'],[{'code':'SERVICE_FAILURE','message':'STORAGE_UNAVAILABLE'}])
        self.assertEqual(value['rejected_lines'],1);self.assertFalse(value['collector_failed'])


class ProxyTests(unittest.IsolatedAsyncioTestCase):
    async def test_send_receive_and_context_are_transparent_for_the_same_objects(self):
        item=message(method='initialize',id=1)
        class Stream:
            last_context={'private':'context'}
            sent=[];closed=False;entered=False;exited=None
            async def send(self,value):self.sent.append(value)
            async def receive(self):return item
            async def aclose(self):self.closed=True
            async def __aenter__(self):self.entered=True;return self
            async def __aexit__(self,*arguments):self.exited=arguments
        source=Stream();trace=WireTrace();proxy=StreamProxy(source,trace,'out')
        async with proxy as entered:
            self.assertIs(entered,proxy);await entered.send(item)
            self.assertIs(await entered.receive(),item)
            self.assertIs(entered.last_context,source.last_context)
        await proxy.aclose()
        self.assertIs(source.sent[0],item);self.assertTrue(source.entered and source.closed)
        self.assertEqual(source.exited,(None,None,None));self.assertNotIn('private',json.dumps(trace.summary()))

    async def test_cancellation_is_propagated_without_a_retry(self):
        class Stream:
            calls=0
            async def send(self,item):self.calls+=1;raise asyncio.CancelledError()
        source=Stream();proxy=StreamProxy(source,WireTrace(),'out')
        with self.assertRaises(asyncio.CancelledError):await proxy.send(message(method='initialize',id=1))
        self.assertEqual(source.calls,1)


if __name__=='__main__':unittest.main()
