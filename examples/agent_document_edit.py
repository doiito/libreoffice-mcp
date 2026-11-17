#!/usr/bin/env python3
"""Execute one bounded, idempotent DOCX edit through the actual MCP service."""
import argparse
import hashlib
import json
from pathlib import Path
import sys

import anyio
from agent_mcp import AgentFailure, DocumentAgent, canonical
from mcp import Client
from mcp.client.stdio import StdioServerParameters


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError('duplicate request property')
        result[key] = value
    return result


def request(path):
    with path.open('rb') as source:
        data = source.read(256 * 1024 + 1)
    if len(data) > 256 * 1024:
        raise ValueError('request exceeds limit')
    value = json.loads(data, object_pairs_hook=unique, parse_constant=lambda _: (_ for _ in ()).throw(ValueError('invalid JSON number')))
    if not isinstance(value, dict) or value.get('op') not in {'edit', 'edit_blocks'} or not isinstance(value.get('idempotency_key'), str) or not value['idempotency_key']:
        raise ValueError('an edit request with a stable idempotency_key is required')
    return value


def required_capabilities(payload):
    """Return every advertised capability required by this reviewed request."""
    if payload['op'] == 'edit':
        return ('native_document_inline_edit',)
    capabilities = ['native_document_block_edit']
    if any(
        isinstance(edit, dict)
        and isinstance(edit.get('target'), dict)
        and edit['target'].get('kind') == 'bookmark'
        for edit in payload.get('edits', [])
    ):
        capabilities.append('native_document_structural_bookmark_edit')
    return tuple(capabilities)


async def run(args, payload):
    params = StdioServerParameters(command=str(args.server), args=['serve', '--config', str(args.config)])
    async with Client(params, mode="legacy", read_timeout_seconds=max(75, args.timeout)) as client:
        agent = DocumentAgent(client, timeout=args.timeout)
        await agent.discover()
        for capability in required_capabilities(payload):
            if not agent.config['capabilities'].get(capability):
                raise AgentFailure('CAPABILITY_UNAVAILABLE')
        job, result = await agent.submit('lo_document', payload)
        output = {'state': 'succeeded', 'job_id': job, 'artifact': result['artifact'], 'saved': False}
        if args.save_as:
            save_key = 'agent-edit-save-as-' + hashlib.sha256(canonical({'edit_key': payload['idempotency_key'], 'name': args.save_as, 'sha256': result['artifact']['sha256']}).encode()).hexdigest()
            save_job, saved = await agent.submit('lo_document', {
                'op': 'save_as', 'input': result['artifact']['id'], 'expected_input_sha256': result['artifact']['sha256'],
                'name': args.save_as, 'mode': 'async', 'idempotency_key': save_key,
            })
            output.update(saved=True, save_job_id=save_job, document_id=saved['document']['file']['id'], artifact=saved['artifact'])
    return output


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--config', type=Path, required=True)
    parser.add_argument('--request', type=Path, required=True)
    parser.add_argument('--save-as')
    parser.add_argument('--timeout', type=float, default=60)
    args = parser.parse_args()
    try:
        if not 1 <= args.timeout <= 600:
            raise ValueError('invalid timeout')
        payload = request(args.request)
        args.server = args.server.resolve(strict=True)
        args.config = args.config.resolve(strict=True)
        output = anyio.run(run, args, payload)
        print(json.dumps(output, ensure_ascii=False, sort_keys=True))
    except AgentFailure as error:
        print('agent edit failed: ' + str(error), file=sys.stderr)
        raise SystemExit(1)
    except (ValueError, OSError):
        print('agent edit failed: INVALID_REQUEST_OR_CONFIGURATION', file=sys.stderr)
        raise SystemExit(1)
    except Exception:
        print('agent edit failed: MCP_TRANSPORT_OR_CONTRACT_ERROR', file=sys.stderr)
        raise SystemExit(1)
