#!/usr/bin/env python3
"""Read one advisory IO snapshot; normal service startup still applies."""
import argparse
import json
from pathlib import Path

import anyio
from mcp import Client
from mcp.client.stdio import StdioServerParameters
from agent_mcp import json_load
from lomcp_io_diagnostics import read_io_diagnostics


async def run(args):
    params=StdioServerParameters(command=str(args.server.resolve(strict=True)),args=['serve','--config',str(args.config.resolve(strict=True))])
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        resource=await client.read_resource('lomcp://config')
        config=json_load(resource.contents[0].text)
        if config.get('capabilities',{}).get('io_diagnostics') is not True:
            raise RuntimeError('UNAVAILABLE_CAPABILITY')
        print(json.dumps(await read_io_diagnostics(client),ensure_ascii=False))


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server',type=Path,default=Path(__file__).resolve().parents[1]/'target/debug/lomcp')
    parser.add_argument('--config',type=Path,required=True)
    anyio.run(run,parser.parse_args())
