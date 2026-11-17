#!/usr/bin/env python3
"""Real MCP atomic block editing with an independent ZIP/XML oracle."""
import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import xml.etree.ElementTree as ET

import anyio
from agent_e2e import prepare, require
from inline_edit_e2e import unzip, visible
from template_blocks_e2e import fixture
from word_samples_e2e import download, snapshot

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from agent_mcp import AgentFailure, DocumentAgent, result_object
from mcp import Client
from mcp.client.stdio import StdioServerParameters
from mcp.shared.exceptions import MCPError

W = '{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def paragraph(text, **kwargs):
    return {'kind': 'paragraph', 'runs': [{'text': text}], **kwargs}


def table(left, right):
    return {'kind': 'table', 'column_widths': [2000, 2000], 'rows': [{'header': True, 'cells': [
        {'blocks': [paragraph(left)]}, {'blocks': [paragraph(right)]}]}]}


def bookmark_fixture():
    body = "<w:p w:rsidR='AA'><w:r><w:t>PREFIX</w:t></w:r><w:bookmarkStart w:id='7' w:name='section'/><w:r><w:t>A</w:t></w:r></w:p>"
    body += "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"
    body += "<w:p w:rsidR='BB'><w:r><w:t>C</w:t></w:r><w:bookmarkEnd w:id='7'/><w:r><w:t>SUFFIX</w:t></w:r></w:p>"
    return fixture(body)


def edit(kind, index, text, position, blocks, part='word/document.xml'):
    return {'target': {'kind': kind, 'part': part, kind: index}, 'expected_text': text,
            'position': position, 'blocks': blocks}


def oracle(raw, original, suffix=''):
    parts = unzip(raw)
    changed = {'word/document.xml', 'word/header1.xml', 'word/footer1.xml'}
    require(set(parts) == set(original), 'structural edits add no package parts')
    for name, value in original.items():
        if name not in changed:
            require(parts[name] == value, 'all shared definitions and unrelated bytes unchanged')
    root = ET.fromstring(parts['word/document.xml'])
    body = root.find(W + 'body')
    require([n.tag for n in body] == [W + name for name in ['p', 'p', 'p', 'tbl', 'tbl', 'p', 'p', 'sectPr']], 'independent body block order')
    require([visible(n) for n in body] == ['ANCHOR', '标题' + suffix, 'LIST', 'NEW1NEW2', 'BEFORE CELLCELL1CELL2', 'TAIL', 'PREFIX', ''], 'independent original-coordinate values')
    for source_index, target_index in [(0, 0), (3, 5)]:
        source = list(ET.fromstring(original['word/document.xml']).find(W + 'body'))[source_index]
        require(ET.tostring(source) == ET.tostring(body[target_index]), 'original anchor and tail XML unchanged')
    require(ET.tostring(body[-1]) == ET.tostring(ET.fromstring(original['word/document.xml']).find(W + 'body')[-1]), 'section exact structure unchanged')
    require(body[1].find(W + 'pPr/' + W + 'pStyle').attrib[W + 'val'] == 'Heading1', 'existing heading style')
    require(body[2].find(W + 'pPr/' + W + 'numPr/' + W + 'numId').attrib[W + 'val'] == '2', 'existing numbering reference')
    for name, expected in [('header1', 'HDRH2'), ('footer1', 'FNEW')]:
        require(visible(ET.fromstring(parts['word/' + name + '.xml'])) == expected, 'header/footer structural edit')
    for cell in root.iter(W + 'tc'):
        require(list(cell)[-1].tag == W + 'p', 'every resulting cell ends with a paragraph')
    return parts


async def exercise_blocks(agent, suffix='main'):
    require(agent.config['capabilities'].get('native_document_block_edit') is True, 'block-edit capability')
    spec = {'body': [paragraph('ANCHOR'), table('CELL1', 'CELL2'), paragraph('REMOVE'), paragraph('TAIL')],
            'header': [paragraph('HDR')], 'footer': [paragraph('FTR')]}
    _, created = await agent.submit('lo_document', {'op': 'create', 'name': 'Blocks-source-' + suffix + '.docx',
        'document': spec, 'mode': 'async', 'idempotency_key': 'blocks-create-' + suffix})
    file = created['document']['file']
    source = await download(agent.client, created)
    original = unzip(source)
    payload = {'op': 'edit_blocks', 'input': file['id'], 'expected_input_sha256': file['artifact']['sha256'],
        'edits': [edit('paragraph', 0, 'ANCHOR', 'after', [paragraph('标题' + suffix, style='heading1'), paragraph('LIST', list='decimal'), table('NEW1', 'NEW2')]),
                  edit('paragraph', 1, 'CELL1', 'before', [paragraph('BEFORE CELL')]),
                  edit('paragraph', 3, 'REMOVE', 'replace', []),
                  edit('paragraph', 4, 'TAIL', 'after', [paragraph('PREFIX')]),
                  edit('paragraph', 0, 'HDR', 'after', [paragraph('H2')], 'word/header1.xml'),
                  edit('paragraph', 0, 'FTR', 'replace', [paragraph('FNEW')], 'word/footer1.xml')],
        'mode': 'async', 'idempotency_key': 'blocks-edit-' + suffix}
    job, result = await agent.submit('lo_document', payload)
    require(result['document']['op'] == 'edit_blocks' and result['document']['saved'] is False, 'independent structural draft')
    raw = await download(agent.client, result)
    oracle(raw, original, suffix)
    replay_job, replay = await agent.submit('lo_document', payload)
    require(replay_job == job and replay['artifact'] == result['artifact'], 'structural edit idempotency')
    _, extracted = await agent.submit('lo_document', {'op': 'extract_text', 'input': result['artifact']['id'], 'mode': 'async'})
    rows, _, _ = await snapshot(agent.client, extracted)
    require(any(row['part'] == 'word/document.xml' and row['text'] == 'BEFORE CELL' and row['table_path'] for row in rows), 'inserted content is readable and located in cell')
    _, again = await agent.submit('lo_document', {'op': 'edit_blocks', 'input': result['artifact']['id'], 'expected_input_sha256': result['artifact']['sha256'],
        'edits': [edit('table', 0, 'NEW1\nNEW2', 'replace', [paragraph('REPLACED TABLE')])], 'mode': 'async', 'idempotency_key': 'blocks-again-' + suffix})
    again_root = ET.fromstring(unzip(await download(agent.client, again))['word/document.xml'])
    require(len(list(again_root.iter(W + 'tbl'))) == 1 and 'REPLACED TABLE' in visible(again_root), 'table replace uses actual updated snapshot')
    opened = await agent.call('lo_document', {'op': 'open', 'document_id': file['id']})
    require(opened['file'] == file and await download(agent.client, {'artifact': file['artifact']}) == source, 'original source version and bytes unchanged')
    return {'insert_replace_delete': True, 'original_coordinates': True, 'table_header_footer': True,
            'shared_definitions_unchanged': True, 'second_edit': True, 'source_preserved': True, 'artifact': result['artifact']}, file, original, payload


async def run(args):
    runs = ROOT / 'test-runtime/block-edit-runs'
    runs.mkdir(parents=True, exist_ok=True, mode=0o700)
    provider = getattr(args, 'provider', None) or 'local'
    report = ROOT / 'test-results/block-edit' / (provider + '.json')
    report.parent.mkdir(parents=True, exist_ok=True)
    evidence = {'status': 'running', 'provider': provider, 'server_sha256': digest(args.server.read_bytes())}
    report.write_text(json.dumps(evidence) + '\n')
    with tempfile.TemporaryDirectory(dir=runs, prefix='mcp-') as temporary:
        workspace, config = prepare(Path(temporary).resolve())
        bookmark_source = bookmark_fixture()
        bookmark_path = workspace / 'tenants/local/inbox/structural-bookmark.docx'
        bookmark_path.write_bytes(bookmark_source)
        bookmark_path.chmod(0o600)
        storage, reference = getattr(args, 'storage', None), getattr(args, 'storage_reference', None)
        if storage:
            with config.open('a') as out:
                out.write('\n[storage]\n' + ''.join(key + ' = ' + json.dumps(value) + '\n' for key, value in storage.items()))
        params = StdioServerParameters(command=str(args.server), args=['serve', '--config', str(config)])
        async with Client(params, mode="legacy", read_timeout_seconds=90) as client:
            agent = DocumentAgent(client, timeout=75)
            await agent.discover()
            require(agent.config['capabilities'].get('native_document_structural_bookmark_edit') is True, 'structural bookmark capability')
            _, bookmark_inventory = await agent.submit('lo_document', {'op': 'bookmarks', 'input': 'structural-bookmark.docx', 'mode': 'async'})
            require(bookmark_inventory['document']['inventory']['business_bookmarks'] == 1, 'cross-paragraph bookmark inventory')
            bookmark_payload = {'op': 'edit_blocks', 'input': 'structural-bookmark.docx',
                'expected_input_sha256': digest(bookmark_source), 'edits': [{'target': {'kind': 'bookmark', 'part': 'word/document.xml', 'name': 'section'},
                    'expected_text': 'A\nB\nC', 'position': 'replace', 'blocks': [paragraph('BOOKMARK NEW'), table('L', 'R')]}],
                'mode': 'async', 'idempotency_key': 'structural-bookmark-edit'}
            bookmark_job, bookmark_result = await agent.submit('lo_document', bookmark_payload)
            bookmark_bytes = await download(client, bookmark_result)
            bookmark_parts = unzip(bookmark_bytes)
            bookmark_xml = bookmark_parts['word/document.xml']
            require(visible(ET.fromstring(bookmark_xml)) == 'PREFIXBOOKMARK NEWLRSUFFIX', 'independent bookmark replacement text')
            require(b"w:bookmarkStart w:id='7' w:name='section'" in bookmark_xml and b"w:bookmarkEnd w:id='7'" in bookmark_xml, 'bookmark markers retained')
            require(bookmark_path.read_bytes() == bookmark_source, 'bookmark source bytes unchanged')
            replay_job, replay_result = await agent.submit('lo_document', bookmark_payload)
            require(replay_job == bookmark_job and replay_result['artifact'] == bookmark_result['artifact'], 'bookmark edit idempotency')
            _, bookmark_saved = await agent.submit('lo_document', {'op': 'save_as', 'input': bookmark_result['artifact']['id'],
                'expected_input_sha256': bookmark_result['artifact']['sha256'], 'name': 'Structural-bookmark-result.docx',
                'mode': 'async', 'idempotency_key': 'structural-bookmark-save'})
            require(await download(client, bookmark_saved) == bookmark_bytes, 'bookmark output save_as exact bytes')
            rows = [None] * 3
            async def one(index):
                rows[index] = await exercise_blocks(agent, str(index))
            async with anyio.create_task_group() as group:
                for index in range(3):
                    group.start_soon(one, index)
            result, file, original, payload = rows[0]
            if reference:
                for result, source, _, _ in rows:
                    require(reference.get('tenants/local/outputs/' + result['artifact']['id']) == await download(client, result), 'independent S3 structural draft bytes')
                    require(reference.get('tenants/local/outputs/' + source['artifact']['id']) == await download(client, {'artifact': source['artifact']}), 'independent S3 original bytes')
            _, saved = await agent.submit('lo_document', {'op': 'save_as', 'input': rows[0][0]['artifact']['id'], 'expected_input_sha256': rows[0][0]['artifact']['sha256'],
                'name': 'Blocks-saved.docx', 'mode': 'async', 'idempotency_key': 'blocks-save'})
            oracle(await download(client, saved), original, '0')
            failed = None
            try:
                await agent.submit('lo_document', {**payload, 'edits': [*payload['edits'], edit('paragraph', 999, 'WRONG', 'replace', [])], 'idempotency_key': 'blocks-conflict'})
            except AgentFailure as error:
                require(str(error) == 'DOCUMENT_CONFLICT' and bool(error.job_id), 'failed batch returns structural conflict')
                failed = error.job_id
            require(failed is not None, 'late invalid target cannot succeed')
            with sqlite3.connect(workspace / 'state/jobs.db') as db:
                require(db.execute('SELECT count(*) FROM artifacts WHERE job_id=?', (failed,)).fetchone()[0] == 0, 'failed batch has no artifact')
                count = db.execute('SELECT count(*) FROM jobs').fetchone()[0]
                for invalid in [{**payload['edits'][0], 'position': 'around'}, {**payload['edits'][0], 'blocks': []}, {**payload['edits'][0], 'target': {**payload['edits'][0]['target'], 'unknown': True}},
                                {**bookmark_payload['edits'][0], 'position': 'before'}, {**bookmark_payload['edits'][0], 'blocks': []}]:
                    try:
                        result_object(await client.call_tool('lo_document', {**payload, 'edits': [invalid]}))
                    except (AgentFailure, MCPError):
                        pass
                    else:
                        raise RuntimeError('invalid structural edit accepted')
                require(db.execute('SELECT count(*) FROM jobs').fetchone()[0] == count, 'invalid block payload rejected before enqueue')
        request = Path(temporary) / 'agent-blocks.json'
        request.write_text(json.dumps({**payload, 'idempotency_key': 'b' * 128}, ensure_ascii=False))
        command = [sys.executable, str(ROOT / 'examples/agent_document_edit.py'), '--server', str(args.server), '--config', str(config), '--request', str(request), '--save-as', 'Agent-blocks-result.docx']
        first = await anyio.run_process(command, check=False)
        require(first.returncode == 0, 'actual Agent block-edit entrypoint')
        replay = await anyio.run_process(command, check=False)
        require(replay.returncode == 0 and json.loads(first.stdout) == json.loads(replay.stdout), 'Agent block-edit restart idempotency')
    evidence.update(status='passed', parallel_documents=3, edits_per_document=6, source_preserved=True,
                    insert_replace_delete=True, table_header_footer=True, original_coordinates=True,
                    shared_definitions_unchanged=True, failed_batch_without_artifact=True, invalid_before_enqueue=5,
                    second_edit=True, save_as=True, structural_bookmark_replace=True,
                    structural_bookmark_markers_preserved=True, structural_bookmark_source_preserved=True,
                    actual_agent_example=True, s3=bool(reference))
    report.write_text(json.dumps(evidence, ensure_ascii=False, indent=2) + '\n')
    print('atomic document block edits, independent XML oracle and actual Agent: passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/lomcp')
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run, args)
