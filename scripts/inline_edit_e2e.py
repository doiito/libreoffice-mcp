#!/usr/bin/env python3
"""Actual MCP rich inline edit, independent XML/format oracle, immutable source."""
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
from agent_e2e import prepare, require, template
from word_samples_e2e import download, snapshot

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from agent_mcp import AgentFailure, DocumentAgent, result_object  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402
from mcp.shared.exceptions import MCPError  # noqa: E402

W = '{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'
W14 = '{http://schemas.microsoft.com/office/word/2010/wordml}'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unzip(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return {name: archive.read(name) for name in archive.namelist()}


def gradient_fixture():
    parts = unzip(template())
    pr = '<w:rPr xmlns:w14="'+W14[1:-1]+'" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" mc:Ignorable="w14"><w:color w:val="FF0000"/><w14:textFill><w14:gradFill><w14:gsLst><w14:gs w14:pos="0"><w14:srgbClr w14:val="000000"/></w14:gs><w14:gs w14:pos="100000"><w14:srgbClr w14:val="FFFFFF"/></w14:gs></w14:gsLst></w14:gradFill></w14:textFill></w:rPr>'
    parts['word/document.xml'] = ('<w:document xmlns:w="'+W[1:-1]+'"><w:body><w:p><w:r>'+pr+'<w:t>ABC</w:t></w:r></w:p><w:sectPr/></w:body></w:document>').encode()
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w', compression=zipfile.ZIP_STORED) as archive:
        for name, data in sorted(parts.items()):
            archive.writestr(zipfile.ZipInfo(name, date_time=(2000,1,1,0,0,0)), data)
    return output.getvalue()


async def exercise_gradient(agent):
    raw = gradient_fixture()
    _, result = await agent.submit('lo_document', {'op':'edit','input':'arm-painted.docx','expected_input_sha256':digest(raw),
        'edits':[edit('word/document.xml',0,0,3,'ABC','RGB',{'color':'123456'})], 'mode':'async','idempotency_key':'arm-paint'})
    parts = unzip(await download(agent.client, result))
    root = ET.fromstring(parts['word/document.xml'])
    run = next(r for r in root.iter(W+'r') if visible(r)=='RGB')
    fill = run.find(W+'rPr/'+W14+'textFill/'+W14+'solidFill/'+W14+'srgbClr')
    require(fill is not None and fill.get(W14+'val')=='123456', 'ARM explicit RGB replaces gradient')
    for name, data in unzip(raw).items():
        if name != 'word/document.xml':
            require(parts[name] == data, 'ARM paint readonly package bytes')
    return {'gradient_to_rgb':True,'artifact':result['artifact']}


def visible(node):
    result = ''
    def tokens(n):
        if n.tag in {W + 'pPr', W + 'rPr'}:
            return
        yield n
        for child in n:
            yield from tokens(child)
    for n in tokens(node):
        if n.tag == W + 't':
            result += n.text or ''
        elif n.tag in {W + 'br', W + 'cr'}:
            result += '\n'
        elif n.tag == W + 'tab':
            result += '\t'
        elif n.tag == W + 'noBreakHyphen':
            result += '\u2011'
        elif n.tag == W + 'softHyphen':
            result += '\u00ad'
    return result


def paragraph(text, listing=None):
    p = {'kind': 'paragraph', 'runs': [{'text': text, 'format': {'bold': True, 'font': 'Noto Sans CJK SC', 'color': 'CC0000'}}]}
    if listing:
        p['list'] = listing
    return p


def specification():
    return {'body': [paragraph('前ABC后', 'decimal'), paragraph('起\t行\n末'),
                     {'kind': 'table', 'column_widths': [2000, 2000], 'rows': [{'cells': [
                         {'blocks': [paragraph('表格原文')]}, {'blocks': [paragraph('保留')]}]}]}],
            'header': [paragraph('页眉\t原文')], 'footer': [paragraph('页脚')]}


def edit(part, paragraph_index, start, end, expected, replacement, formatting=None):
    value = {'target': {'kind': 'range', 'part': part, 'paragraph': paragraph_index, 'start_byte': start, 'end_byte': end},
             'expected_text': expected, 'replacement': replacement}
    if formatting:
        value['format'] = formatting
    return value


def edits(replacement='替换<&>🙂\r\n次\t段'):
    return [edit('word/document.xml', 0, 3, 6, 'ABC', replacement,
                 {'bold': False, 'italic': True, 'underline': False, 'half_points': 28, 'font': 'Test CJK Font', 'color': '123456'}),
            edit('word/document.xml', 1, 3, 4, '\t', ' / '),
            edit('word/document.xml', 2, 0, 12, '表格原文', '表格\n更新', {'color': '0000FF'}),
            edit('word/header1.xml', 0, 6, 7, '\t', '\n', {'color': '00AA00'}),
            edit('word/footer1.xml', 0, 0, 0, '', '新增\t', {'bold': False})]


def oracle(data, original, replacement='替换<&>🙂\r\n次\t段'):
    parts = unzip(data)
    require(set(parts) == set(original), 'inline edit cannot add package parts')
    changed = {'word/document.xml', 'word/header1.xml', 'word/footer1.xml'}
    for name, before in original.items():
        if name not in changed:
            require(parts[name] == before, 'all non-story bytes preserved')
    expected = {'word/document.xml': ['前' + replacement.replace('\r\n', '\n').replace('\r', '\n') + '后', '起 / 行\n末', '表格\n更新', '保留'],
                'word/header1.xml': ['页眉\n原文'], 'word/footer1.xml': ['新增\t页脚']}
    for name, texts in expected.items():
        before, after = ET.fromstring(original[name]), ET.fromstring(parts[name])
        require([visible(p) for p in after.iter(W + 'p')] == texts, 'independent logical paragraph oracle')
        for tag in ['pPr', 'tblPr', 'tblGrid', 'trPr', 'tcPr', 'sectPr']:
            require([ET.tostring(n) for n in before.iter(W + tag)] == [ET.tostring(n) for n in after.iter(W + tag)], 'paragraph/table/section properties unchanged')
    root = ET.fromstring(parts['word/document.xml'])
    runs = [r for r in next(root.iter(W + 'p')).findall(W + 'r') if visible(r)]
    require([visible(r) for r in runs] == ['前', expected['word/document.xml'][0][1:-1], '后'], 'format affects replacement run only')
    old_run = next(ET.fromstring(original['word/document.xml']).iter(W + 'r'))
    for run in [runs[0], runs[-1]]:
        require(ET.tostring(run.find(W + 'rPr')) == ET.tostring(old_run.find(W + 'rPr')), 'outside replacement original rPr')
    pr = runs[1].find(W + 'rPr')
    for name, value in [('b', '0'), ('bCs', '0'), ('i', '1'), ('iCs', '1'), ('u', 'none'), ('sz', '28'), ('szCs', '28'), ('color', '123456')]:
        require(pr.find(W + name).attrib[W + 'val'] == value, 'explicit rich replacement formatting')
    fonts = pr.find(W + 'rFonts')
    require(all(fonts.attrib[W + name] == 'Test CJK Font' for name in ['ascii', 'hAnsi', 'eastAsia', 'cs']), 'all script font slots')
    return parts


async def painted_colors(agent, workspace):
    _, created = await agent.submit('lo_document', {'op':'create','name':'Paint-source.docx','document':specification(),'mode':'async','idempotency_key':'paint-source'})
    original = unzip(await download(agent.client, created))
    paints = ['<w14:noFill/>', '<w14:solidFill><w14:srgbClr w14:val="FF0000"/></w14:solidFill>',
              '<w14:gradFill><w14:gsLst><w14:gs w14:pos="0"><w14:srgbClr w14:val="000000"/></w14:gs><w14:gs w14:pos="100000"><w14:srgbClr w14:val="FFFFFF"/></w14:gs></w14:gsLst></w14:gradFill>']
    for index, paint in enumerate(paints):
        parts = dict(original)
        opening = '<w:rPr xmlns:w14="' + W14[1:-1] + '" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" mc:Ignorable="w14"><w14:textFill>' + paint + '</w14:textFill>'
        parts['word/document.xml'] = parts['word/document.xml'].replace(b'<w:rPr>', opening.encode(), 1)
        output = io.BytesIO()
        with zipfile.ZipFile(output, 'w', compression=zipfile.ZIP_STORED) as archive:
            for name, data in parts.items():
                archive.writestr(name, data)
        raw = output.getvalue()
        name = 'paint-' + str(index) + '.docx'
        path = workspace / 'tenants/local/inbox' / name
        path.write_bytes(raw)
        path.chmod(0o600)
        _, result = await agent.submit('lo_document', {'op':'edit','input':name,'expected_input_sha256':digest(raw),'edits':edits(),'mode':'async','idempotency_key':'paint-edit-'+str(index)})
        actual = oracle(await download(agent.client, result), parts)
        p = next(ET.fromstring(actual['word/document.xml']).iter(W+'p'))
        run = next(r for r in p.findall(W+'r') if visible(r).startswith('替换'))
        fill = run.find(W+'rPr/'+W14+'textFill')
        require(fill is not None and fill.find(W14+'solidFill/'+W14+'srgbClr').get(W14+'val') == '123456', 'explicit color replaces modern noFill/solid/gradient paint')
        require(fill.find(W14+'gradFill') is None and fill.find(W14+'noFill') is None, 'old replacement paint removed')
        require(path.read_bytes() == raw, 'paint template source preserved')


async def exercise_inline(agent):
    require(agent.config['capabilities'].get('native_document_inline_edit') is True, 'inline edit capability')
    _, created = await agent.submit('lo_document', {'op': 'create', 'name': 'Inline-source.docx', 'document': specification(), 'mode': 'async', 'idempotency_key': 'inline-source'})
    file = created['document']['file']
    original = unzip(await download(agent.client, created))
    payload = {'op': 'edit', 'input': file['id'], 'expected_input_sha256': file['artifact']['sha256'],
               'edits': edits(), 'mode': 'async', 'idempotency_key': 'inline-edit'}
    job_id, result = await agent.submit('lo_document', payload)
    oracle(await download(agent.client, result), original)
    require(result['document']['edit']['schema_version'] == 2 and not result['document']['saved'], 'v2 private audit and independent draft')
    replay_job, replay = await agent.submit('lo_document', payload)
    require(replay['artifact'] == result['artifact'] and replay_job == job_id, 'rich edit idempotency')
    normalized = '替换<&>🙂\n次\t段'
    _, again = await agent.submit('lo_document', {'op': 'edit', 'input': result['artifact']['id'], 'expected_input_sha256': result['artifact']['sha256'],
                                                'edits': [edit('word/document.xml', 0, 3, 3 + len(normalized.encode()), normalized, '二次更新', {'bold': True})],
                                                'mode': 'async', 'idempotency_key': 'inline-again'})
    require(visible(next(ET.fromstring(unzip(await download(agent.client, again))['word/document.xml']).iter(W + 'p'))) == '前二次更新后', 'edited soft controls support a second edit')
    _, extracted = await agent.submit('lo_document', {'op': 'extract_text', 'input': result['artifact']['id'], 'mode': 'async'})
    rows, _, _ = await snapshot(agent.client, extracted)
    require(any(row['part'] == 'word/header1.xml' and row['text'] == '页眉\n原文' for row in rows), 'same coordinate text extraction')
    opened = await agent.call('lo_document', {'op': 'open', 'document_id': file['id']})
    require(opened['file'] == file and unzip(await download(agent.client, {'artifact': file['artifact']})) == original, 'source bytes and revision preserved')
    return {'soft_controls': True, 'format_locality': True, 'table_header_footer': True, 'second_edit': True,
            'source_preserved': True, 'artifact': result['artifact']}, file, original, payload


async def run(args):
    runs = ROOT / 'test-runtime/inline-edit-runs'
    runs.mkdir(parents=True, exist_ok=True, mode=0o700)
    provider = getattr(args, 'provider', None) or 'local'
    report = ROOT / 'test-results/inline-edit' / (provider + '.json')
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
            agent = DocumentAgent(client, timeout=45)
            await agent.discover()
            _, file, original, payload = await exercise_inline(agent)
            await painted_colors(agent, workspace)
            outputs = [None] * 3
            async def one(index):
                replacement = f'客户{index}<&>\n更新\t项'
                changed = {**payload, 'edits': edits(replacement), 'idempotency_key': 'inline-parallel-' + str(index)}
                _, result = await agent.submit('lo_document', changed)
                oracle(await download(client, result), original, replacement)
                outputs[index] = result
            async with anyio.create_task_group() as group:
                for index in range(3):
                    group.start_soon(one, index)
            if reference:
                for result in outputs:
                    require(reference.get('tenants/local/outputs/' + result['artifact']['id']) == await download(client, result), 'independent S3 rich edited bytes')
                require(unzip(reference.get('tenants/local/outputs/' + file['artifact']['id'])) == original, 'independent S3 source bytes')
            _, saved = await agent.submit('lo_document', {'op': 'save_as', 'input': outputs[0]['artifact']['id'], 'expected_input_sha256': outputs[0]['artifact']['sha256'],
                                                          'name': 'Inline-result.docx', 'mode': 'async', 'idempotency_key': 'inline-save-as'})
            require(await download(client, saved) == await download(client, outputs[0]), 'rich draft save_as exact bytes')
            bad = {**payload, 'idempotency_key': 'inline-conflict', 'edits': [*edits(), edit('word/document.xml', 3, 0, 6, 'WRONG', '失败', {'italic': True})]}
            failed = None
            try:
                await agent.submit('lo_document', bad)
            except AgentFailure as error:
                require(str(error) == 'DOCUMENT_CONFLICT' and bool(error.job_id), 'atomic rich edit conflict')
                failed = error.job_id
            require(failed is not None, 'bad rich batch cannot succeed')
            status = await agent.call('lo_job', {'op': 'status', 'job_id': failed})
            require(status['state'] == 'failed' and status['attempt'] == 1, 'rich edit does not retry conflicts')
            with sqlite3.connect(workspace / 'state/jobs.db') as db:
                require(db.execute('SELECT count(*) FROM artifacts WHERE job_id=?', (failed,)).fetchone()[0] == 0, 'failed rich edit publishes no artifact')
                count = db.execute('SELECT count(*) FROM jobs').fetchone()[0]
                for formatting in [None, {}, {'color': 'theme:1'}, {'bold': None}]:
                    invalid = {**payload, 'idempotency_key': 'inline-invalid', 'edits': [{**edits()[0], 'format': formatting}]}
                    try:
                        result_object(await client.call_tool('lo_document', invalid))
                    except (AgentFailure, MCPError):
                        pass
                    else:
                        raise RuntimeError('invalid rich format accepted')
                require(db.execute('SELECT count(*) FROM jobs').fetchone()[0] == count, 'invalid formatting rejected before enqueue')
        # Exercise the distributable Agent entrypoint in a new service session.
        request_path = Path(temporary) / 'agent-request.json'
        request_path.write_text(json.dumps({**payload, 'idempotency_key': 'i' * 128}, ensure_ascii=False))
        command = [sys.executable, str(ROOT / 'examples/agent_document_edit.py'), '--server', str(args.server),
                   '--config', str(config), '--request', str(request_path), '--save-as', 'Agent-inline-result.docx']
        result = await anyio.run_process(command, check=False)
        require(result.returncode == 0, 'actual Agent edit example entrypoint')
        example = json.loads(result.stdout)
        require(example['state'] == 'succeeded' and example['saved'] is True and example['document_id'].startswith('doc_'), 'Agent edit saves independent result')
        require('replacement' not in result.stdout.decode() and '替换' not in result.stderr.decode(), 'Agent edit logs metadata only')
        replay = await anyio.run_process(command, check=False)
        require(replay.returncode == 0 and json.loads(replay.stdout) == example, 'Agent example resumes original edit and save after restart')
    evidence.update(status='passed', parallel_documents=3, edits_per_document=5, source_preserved=True,
                    format_locality=True, soft_controls=True, table_header_footer=True, second_edit=True,
                    idempotent_replay=True, save_as=True, failed_batch_without_artifact=True,
                    invalid_formats_rejected_before_enqueue=4, actual_agent_example=True, modern_text_fill_cases=3, s3=bool(reference))
    report.write_text(json.dumps(evidence, ensure_ascii=False, indent=2) + '\n')
    print('rich inline editing, independent XML/format oracle and actual Agent example: passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/lomcp')
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run, args)
