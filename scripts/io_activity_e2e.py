#!/usr/bin/env python3
"""Real MCP observations remain available under SQL locks and full IO admission."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

import anyio
from agent_e2e import prepare, require
from s3_budget_cases import start, finish, lifecycle_config
from s3_fault_e2e import creation, FaultProxy
from s3_recovery_cases import scope
from rustfs_storage_e2e import ROOT, acceptance, pinned_server
from offline_release import sha
from service_diagnostics import ServiceProcessFailure

sys.path.insert(0,str(ROOT/'examples'))
from lomcp_io_diagnostics import io_resource, unique_object


async def receive_reply(peer, identifier):
    for _ in range(100):
        while b'\n' not in peer.buffer:
            peer.buffer += await peer.process.stdout.receive(65536)
            require(len(peer.buffer) <= 1024*1024,'bounded diagnostic peer')
        line,peer.buffer=peer.buffer.split(b'\n',1)
        value=json.loads(line)
        if value.get('id')==identifier:
            return value
    raise RuntimeError('diagnostic reply was not observed')


async def observe(peer):
    reply=await peer.rpc('resources/read',{'uri':'lomcp://diagnostics/io'})
    require(len(reply['contents'])==1,'one diagnostic content block')
    text=reply['contents'][0]['text']
    require(len(text.encode())<=16384,'diagnostic byte bound')
    value=json.loads(text,object_pairs_hook=unique_object)
    require(io_resource(value),'strict advisory resource schema')
    return value


async def wait_observation(peer,predicate):
    with anyio.fail_after(3):
        while True:
            value=await observe(peer)
            if value['available'] and predicate(value['io']):return value
            await anyio.sleep(0.01)


async def workflow(args,base,storage=None,reference=None,proxy=None):
    if storage is None:
        workspace,config=prepare(base)
    else:
        workspace,config,_,_=scope(base,storage,reference,proxy,'activity')
    lifecycle_config(config)
    process,peer=await start(args.server,config)
    held=None
    snapshots=[]
    first_job=None
    try:
        config_reply=await peer.rpc('resources/read',{'uri':'lomcp://config'})
        capabilities=json.loads(config_reply['contents'][0]['text'])['capabilities']
        require(capabilities.get('io_diagnostics') is True,'discover actual diagnostic capability')
        listed=await peer.rpc('resources/list',{})
        require(any(item['uri']=='lomcp://diagnostics/io' for item in listed['resources']),'diagnostic resource is discoverable')
        if proxy is not None:
            proxy.hold=True;proxy.entered.clear();proxy.release.clear()
            first_job=await peer.call('lo_document',creation('network-held.docx','network-held'))
            with anyio.fail_after(3):
                while not proxy.entered.is_set():await anyio.sleep(0.01)
            snapshots.append(await wait_observation(peer,lambda io:io['activity']['phases'].get('remote_wait',0)>=1))
        held=sqlite3.connect(workspace/'state/jobs.db',timeout=0)
        with anyio.fail_after(3):
            while True:
                try:
                    held.execute('BEGIN IMMEDIATE')
                    break
                except sqlite3.OperationalError as error:
                    if str(error)!='database is locked':raise
                    await anyio.sleep(0.007)
        before=held.execute('SELECT COUNT(*) FROM jobs').fetchone()[0]
        submit=await peer.begin('tools/call',{'name':'lo_document','arguments':creation('diagnostic-private-document.docx','activity-admission')})
        with anyio.fail_after(3):
            while True:
                current=await observe(peer)
                if current['available'] and current['io']['activity']['phases'].get('metadata_sql',0)>=1:break
                await anyio.sleep(0.01)
        # Include native/maintenance calls in the same 32-slot admission. Extra
        # calls must receive CAPACITY while the diagnostic bypass stays usable.
        for _ in range(40):
            await peer.begin('tools/call',{'name':'lo_template','arguments':{'op':'list','limit':1}})
        saturated=await wait_observation(peer,lambda io:io['in_flight']==32 and io['activity']['phases'].get('metadata_lock',0)>=1)
        snapshots.append(saturated)
        require(held.execute('SELECT COUNT(*) FROM jobs').fetchone()[0]==before,'diagnostic reads do not admit new jobs behind the writer')
        encoded=json.dumps(saturated)
        for private in [str(workspace),'diagnostic-private-document','activity-admission']:
            require(private not in encoded,'no private targets in diagnostic resource')
        invalid=await peer.begin('resources/read',{'uri':'lomcp://diagnostics/io?private=1'})
        require('error' in await receive_reply(peer,invalid),'diagnostic URI has no arbitrary arguments')
        held.rollback();held.close();held=None
        if proxy is not None:proxy.release.set()
        with anyio.fail_after(10):
            response=await receive_reply(peer,submit)
            require('error' not in response and not response['result'].get('isError',False),'same pending admission completes after lock release')
            job=response['result']['structuredContent']
            for item in ([first_job] if first_job else [])+[job]:
                while True:
                    status=await peer.call('lo_job',{'op':'status','job_id':item['job_id']})
                    if status['state']=='succeeded':break
                    require(status['state'] in {'queued','running'},'observed work succeeds without a replacement request')
                    await anyio.sleep(0.02)
        await peer.eof()
    finally:
        if held is not None:held.rollback();held.close()
        if proxy is not None:proxy.release.set()
        await finish(process,peer)
    # Exercise the actual shipped SDK example on a separate owned workspace.
    # Its resource reads do not compete with/reopen the previous live service.
    if storage is None:
        example_root=base/'example';example_root.mkdir(mode=0o700)
        _,example_config=prepare(example_root)
        command=[sys.executable,'examples/agent_io_diagnostics.py','--server',str(args.server),'--config',str(example_config)]
        completed=await anyio.run_process(command,cwd=ROOT,check=False)
        require(completed.returncode==0,'official SDK diagnostic example succeeds')
        require(io_resource(json.loads(completed.stdout)),'SDK example returns a validated observation')
    return {'status':'passed','provider':args.provider,'server_sha256':sha(args.server),
            'scope':'real stdio MCP, actual SQLite writer contention and full blocking admission; no outcome inference from observations',
            'metadata_lock_observed':True,'sqlite_execution_wait_observed':True,'full_32_io_slots':True,
            'diagnostic_stays_available':True,'no_new_jobs_from_diagnostic_reads':True,'same_pending_request_completes':True,
            'remote_wait_observed':proxy is not None,'sdk_example':storage is None,'snapshots':snapshots,
            'production_release':False,'recorded_at':datetime.now(timezone.utc).isoformat()}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server',type=Path,default=ROOT/'target/debug/lomcp')
    parser.add_argument('--provider',choices=['local','rustfs','minio'],default='local')
    args=parser.parse_args()
    directory=ROOT/'test-results/io-activity';directory.mkdir(parents=True,exist_ok=True)
    runtime=ROOT/'test-runtime/io-activity-runs';runtime.mkdir(parents=True,exist_ok=True,mode=0o700)
    target=directory/(args.provider+'.json')
    result={'status':'running','provider':args.provider,'server_sha256':sha(args.server.resolve(strict=True)),
            'production_release':False}
    target.write_text(json.dumps(result)+'\n')
    try:
        with pinned_server(args.server.resolve(strict=True)) as binary:
            args.server=binary
            with tempfile.TemporaryDirectory(dir=runtime,prefix=args.provider+'-') as temporary:
                base=Path(temporary).resolve()
                if args.provider=='local':
                    result=anyio.run(workflow,args,base)
                else:
                    with acceptance(args.provider) as (storage,reference):
                        proxy=FaultProxy(reference)
                        try:result=anyio.run(workflow,args,base/'case',storage,reference,proxy)
                        finally:proxy.close()
                    result['isolated_bucket_removed']=True
    except BaseException as error:
        result.update(status='failed',error_type=type(error).__name__,
                      service_failure=error.observation if isinstance(error,ServiceProcessFailure) else None)
        raise
    finally:
        result['recorded_at']=datetime.now(timezone.utc).isoformat()
        encoded=json.dumps(result,ensure_ascii=False,indent=2)+'\n'
        digest=hashlib.sha256(encoded.encode()).hexdigest()
        (directory/(digest+'.json')).write_text(encoded)
        target.write_text(encoded)
    print('Real MCP IO activity: '+args.provider+' passed')



if __name__=='__main__':main()
