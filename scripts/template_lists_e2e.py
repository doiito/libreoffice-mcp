#!/usr/bin/env python3
"""Real MCP list inheritance, immutable source and independent ZIP/XML checks."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

import anyio
from agent_e2e import prepare, require
from word_samples_e2e import download

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from agent_mcp import AgentFailure, DocumentAgent, result_object  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402

W = '{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unpack(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return {name: archive.read(name) for name in archive.namelist()}


def paragraphs(data):
    return list(ET.fromstring(data).iter(W + 'p'))


def visible(node):
    return ''.join(n.text or '' for n in node.iter(W + 't'))


def paragraph(text, numbering=None):
    value = {'kind': 'paragraph', 'runs': [{'text': text, 'format': {'bold': True, 'font': 'Noto Sans CJK SC'}}]}
    if numbering:
        value['list'] = numbering
    return value


def document():
    return {'body': [paragraph('before'), paragraph('{{items}}', 'decimal'), paragraph('after')],
            'header': [paragraph('{{items}}', 'bullet')], 'footer': [paragraph('{{items}}', 'decimal')]}


def verify(data, original, items):
    parts = unpack(data)
    stories = {'word/document.xml', 'word/header1.xml', 'word/footer1.xml'}
    require(set(parts) == set(original), 'list must not add package parts')
    for name, before in original.items():
        if name not in stories:
            require(parts[name] == before, 'list readonly package bytes')
    for name in stories:
        before = paragraphs(original[name])
        after = paragraphs(parts[name])
        anchor = next(p for p in before if visible(p) == '{{items}}')
        expanded = after[1:-1] if name == 'word/document.xml' else after
        require([visible(p) for p in expanded] == items, 'independent list paragraph texts')
        expected_ppr = ET.tostring(anchor.find(W + 'pPr'))
        expected_rpr = ET.tostring(anchor.find(W + 'r/' + W + 'rPr'))
        for p in expanded:
            require(ET.tostring(p.find(W + 'pPr')) == expected_ppr, 'numId/ilvl, indentation and pPr inheritance')
            require(ET.tostring(p.find(W + 'r/' + W + 'rPr')) == expected_rpr, 'list anchor rPr inheritance')
        if name == 'word/document.xml':
            require(visible(after[0]) == 'before' and visible(after[-1]) == 'after', 'fixed surrounding paragraphs')
        require(b'_lomcp_scope' not in parts[name], 'no implementation wrapper in output')
    return parts


async def exercise_lists(agent):
    """Small real scenario shared by native and ARM Linux QEMU acceptance."""
    require(agent.config['capabilities'].get('native_lists') is True, 'native list capability')
    _, created = await agent.submit('lo_document', {'op': 'create', 'name': 'List-template.docx', 'document': document(),
                                                  'mode': 'async', 'idempotency_key': 'list-template'})
    original = unpack(await download(agent.client, created))
    file = created['document']['file']
    items = ['第一项<&>', '第二项', 'third']
    _, result = await agent.submit('lo_fill', {'op': 'fill', 'template': file['id'],
                                              'values': {'items': {'type': 'list', 'value': items}},
                                              'mode': 'async', 'idempotency_key': 'list-example'})
    verify(await download(agent.client, result), original, items)
    opened = await agent.call('lo_document', {'op': 'open', 'document_id': file['id']})
    require(opened['file'] == file, 'saved list template revision preserved')
    return {'body': True, 'header_footer': True, 'numbering_and_styles_unchanged': True,
            'source_version_preserved': True, 'artifact': result['artifact']}, created, original


async def run(args):
    runs = ROOT / 'test-runtime/template-list-runs'
    runs.mkdir(parents=True, exist_ok=True, mode=0o700)
    provider = getattr(args, 'provider', None) or 'local'
    report = ROOT / 'test-results/template-lists' / (provider + '.json')
    report.parent.mkdir(parents=True, exist_ok=True)
    evidence = {'status': 'running', 'provider': provider, 'server_sha256': digest(args.server.read_bytes())}
    report.write_text(json.dumps(evidence) + '\n')
    with tempfile.TemporaryDirectory(dir=runs, prefix='mcp-') as temporary:
        workspace, config = prepare(Path(temporary).resolve())
        storage, reference = getattr(args, 'storage', None), getattr(args, 'storage_reference', None)
        if storage:
            with config.open('a') as out:
                out.write('\n[storage]\n')
                for key, value in storage.items():
                    out.write(key + ' = ' + json.dumps(value) + '\n')
        params = StdioServerParameters(command=str(args.server), args=['serve', '--config', str(config)])
        async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
            agent = DocumentAgent(client, timeout=30)
            await agent.discover()
            _, created, original = await exercise_lists(agent)
            file = created['document']['file']
            records = [{'id': str(i), 'values': {'items': {'type': 'list', 'value': [f'客户{i}<&>', '乙', '丙']}}}
                       for i in range(3)]
            outputs = await agent.batch(file['id'], records)
            require(all(row['state'] == 'succeeded' for row in outputs), 'parallel list documents')
            replay = await agent.batch(file['id'], records)
            require([r['job_id'] for r in outputs] == [r['job_id'] for r in replay], 'list idempotency')
            for index, result in enumerate(outputs):
                data = await download(client, result)
                verify(data, original, records[index]['values']['items']['value'])
                require(result['summary']['filled_count'] == 3, 'list report counts occurrences, not items')
                if reference:
                    require(reference.get('tenants/local/outputs/' + result['artifact']['id']) == data, 'independent S3 list artifact')
            data = await download(client, outputs[0])
            _, saved = await agent.submit('lo_document', {'op': 'save_as', 'input': outputs[0]['artifact']['id'],
                                                          'expected_input_sha256': digest(data), 'name': 'List-result.docx', 'mode': 'async'})
            require(await download(client, saved) == data, 'list save_as exact bytes')
            _, bad = await agent.submit('lo_document', {'op': 'create', 'name': 'Bad-list.docx',
                                                       'document': {'body': [paragraph('prefix {{items}}', 'decimal')]}, 'mode': 'async'})
            failed = None
            try:
                await agent.submit('lo_fill', {'op': 'fill', 'template': bad['document']['file']['id'],
                                               'values': {'items': {'type': 'list', 'value': ['one']}}, 'mode': 'async'})
            except AgentFailure as error:
                require(str(error) == 'UNSUPPORTED_TEMPLATE' and bool(error.job_id), 'list structural failure')
                failed = error.job_id
            require(failed is not None, 'invalid one-item list rejected')
            status = await agent.call('lo_job', {'op': 'status', 'job_id': failed})
            require(status['state'] == 'failed' and status['attempt'] == 1, 'list failure is not retried')
            with sqlite3.connect(workspace / 'state/jobs.db') as db:
                require(db.execute('SELECT count(*) FROM artifacts WHERE job_id=?', (failed,)).fetchone()[0] == 0, 'list failure has no artifact')
                for result in outputs:
                    raw = json.loads(db.execute('SELECT result FROM jobs WHERE id=?', (result['job_id'],)).fetchone()[0])
                    require(all(t['value_kind'] == 'list' for t in raw['report']['filled']), 'durable list audit kind')
                count = db.execute('SELECT count(*) FROM jobs').fetchone()[0]
                response = await client.call_tool('lo_fill', {'op': 'fill', 'template': file['id'],
                                                              'values': {'items': {'type': 'list', 'value': []}}, 'mode': 'async'})
                try:
                    result_object(response)
                except AgentFailure:
                    pass
                else:
                    raise RuntimeError('empty list accepted')
                require(db.execute('SELECT count(*) FROM jobs').fetchone()[0] == count, 'invalid list rejected before enqueue')
            opened = await agent.call('lo_document', {'op': 'open', 'document_id': file['id']})
            require(opened['file'] == file, 'parallel list template version preserved')
            source_sha = file['artifact']['sha256']
            source = await download(client, {'artifact': file['artifact']})
            require(unpack(source) == original and digest(source) == source_sha, 'original list template bytes preserved')
            if reference:
                require(reference.get('tenants/local/outputs/' + file['artifact']['id']) == source, 'independent S3 saved source bytes')
    evidence.update(status='passed', parallel_documents=3, items_per_story=3, stories_per_document=3,
                    numbering_and_styles_unchanged=True, inherited_ppr_rpr=True, source_preserved=True,
                    save_as=True, idempotent_replay=True, failed_job_without_artifact=True,
                    empty_list_rejected_before_enqueue=True, s3=bool(reference))
    report.write_text(json.dumps(evidence, ensure_ascii=False, indent=2) + '\n')
    print('template lists real MCP, independent numbering oracle and immutable source: passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/lomcp')
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run, args)
