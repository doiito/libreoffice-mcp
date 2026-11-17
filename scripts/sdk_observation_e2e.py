#!/usr/bin/env python3
"""Verify bounded official-SDK evidence before cleanup of a real stalled server."""
import argparse
from datetime import datetime,timezone
import hashlib
import json
from pathlib import Path
import sqlite3
import tempfile

import anyio
from mcp import Client
from mcp.client.stdio import StdioServerParameters
from mcp_types import REQUEST_TIMEOUT
from agent_e2e import prepare,require
from observed_sdk import ObservedSession,transport,error_kinds
from offline_release import ROOT,sha


async def run(args,base,observations):
    workspace,config=prepare(base)
    params=StdioServerParameters(command=str(args.server),args=['serve','--config',str(config)])
    healthy=ObservedSession()
    observations.append(healthy)
    async with Client(transport(params,healthy,workspace),read_timeout_seconds=10) as client:
        await client.list_tools()
    require(healthy.failure is None,'healthy official SDK transport succeeds unchanged')
    stalled=ObservedSession();caught=None
    observations.append(stalled)
    with sqlite3.connect(workspace/'state/jobs.db',timeout=0) as held:
        held.execute('BEGIN IMMEDIATE')
        try:
            # Discover has its own fixed 5s guard, equal to SQLite's busy wait.
            # Force a legacy initialize only in this controlled 100ms negative
            # fixture, so the child is still waiting when evidence is captured.
            # This fixture explicitly exercises auto; business clients pin
            # legacy mode and cover the configured 60s startup budget.
            async with Client(transport(params,stalled,workspace),read_timeout_seconds=0.1,mode='legacy'):
                raise RuntimeError('writer-held startup unexpectedly succeeded')
        except BaseException as error:caught=error_kinds(error)
        finally:held.rollback()
    require(stalled.failure is not None and caught,'actual SDK startup failure is captured')
    require(REQUEST_TIMEOUT in stalled.failure['error_codes'],'captured SDK error is the actual request timeout code')
    require(stalled.failure['before_stdio_cleanup'] is True,'failure snapshot precedes SDK stdio cleanup')
    require(stalled.failure['observed']['ownership']=='matched_direct_child','only the owned actual server is observed')
    require(stalled.failure['observed']['service_running'] is True,'stalled server was live before cleanup')
    require(any(row['method']=='initialize' for row in stalled.trace.summary()['events']),'actual controlled initialize is observed')
    encoded=json.dumps(stalled.summary())
    require(str(workspace) not in encoded and str(config) not in encoded,'no private paths in bounded evidence')
    return {'status':'passed','server_sha256':sha(args.server),'scope':'actual official SDK startup and controlled real SQLite writer stall; no claim about historical timeout cause',
            'healthy':healthy.summary(),'controlled_stall':stalled.summary(),'controlled_sdk_request_timeout_seconds':0.1,
            'controlled_sdk_negotiation_mode':'legacy','healthy_sdk_negotiation_mode':'auto',
            'existing_feature_timeout_changed':False,'production_release':False}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server',type=Path,default=ROOT/'target/debug/lomcp')
    args=parser.parse_args();args.server=args.server.resolve(strict=True)
    directory=ROOT/'test-results/sdk-observation';directory.mkdir(parents=True,exist_ok=True)
    runtime=ROOT/'test-runtime/sdk-observation-runs';runtime.mkdir(parents=True,exist_ok=True,mode=0o700)
    result={'status':'running','server_sha256':sha(args.server),'production_release':False,
            'fixture_sha256':{name:sha(ROOT/name) for name in ('scripts/sdk_observation_e2e.py','scripts/observed_sdk.py','scripts/service_diagnostics.py','scripts/s3_timeout_diagnostics.py')}}
    target=directory/'result.json';target.write_text(json.dumps(result)+'\n')
    observations=[];failed=False
    try:
        with tempfile.TemporaryDirectory(dir=runtime,prefix='owned-') as temporary:
            result.update(anyio.run(run,args,Path(temporary).resolve(),observations))
    except BaseException as error:
        result.update(status='failed',error_kinds=error_kinds(error));failed=True
    finally:
        result['sessions']=[item.summary() for item in observations]
        result['recorded_at']=datetime.now(timezone.utc).isoformat()
        encoded=json.dumps(result,ensure_ascii=False,indent=2)+'\n'
        (directory/(hashlib.sha256(encoded.encode()).hexdigest()+'.json')).write_text(encoded)
        target.write_text(encoded)
    if failed:
        print('Official SDK bounded startup-failure capture: failed; inspect fixed-field report')
        raise SystemExit(1)
    print('Official SDK bounded startup-failure capture: passed')


if __name__=='__main__':main()
