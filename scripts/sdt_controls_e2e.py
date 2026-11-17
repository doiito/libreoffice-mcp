#!/usr/bin/env python3
"""Actual MCP fill of five text-state SDTs with an independent XML oracle."""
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
from inline_edit_e2e import unzip, visible
from word_samples_e2e import download

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from agent_mcp import AgentFailure, DocumentAgent  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402

W = 'http://schemas.openxmlformats.org/wordprocessingml/2006/main'
W14 = 'http://schemas.microsoft.com/office/word/2010/wordml'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def control(name, identifier, kind, content):
    return (
        "<w:sdt><w:sdtPr><w:alias w:val='" + name + "'/><w:id w:val='" + str(identifier)
        + "'/><w:lock w:val='sdtLocked'/><w:showingPlcHdr/>" + kind
        + "</w:sdtPr><w:sdtContent>" + content + "</w:sdtContent></w:sdt>"
    )


def fixture():
    plain = control('plain', 1, "<w:text w:multiLine='1'/>",
                    "<w:r><w:rPr><w:i/></w:rPr><w:t>old</w:t></w:r>")
    date = control('date', 2,
                   "<w:date w:fullDate='2000-01-01T00:00:00Z'><w:dateFormat w:val='yyyy年M月d日'/><w:lid w:val='zh-CN'/><w:calendar w:val='gregorian'/></w:date>",
                   "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>old</w:t></w:r></w:p>")
    choices = "<w:listItem w:value='once' w:displayText='一次付款'/><w:listItem w:value='parts' w:displayText='分期付款'/>"
    dropdown = control('dropdown', 3, "<w:dropDownList w:lastValue='old'>" + choices + "</w:dropDownList>",
                       "<w:r><w:t>old</w:t></w:r>")
    combo = control('combo', 4, "<w:comboBox w:lastValue='old'>" + choices + "</w:comboBox>",
                    "<w:r><w:t>old</w:t></w:r>")
    checkbox = control('checked', 5,
                       "<w14:checkbox xmlns:w14='" + W14 + "'><w14:checked w14:val='0'/><w14:checkedState w14:val='2713' w14:font='Test Checked'/><w14:uncheckedState w14:val='25A1' w14:font='Test Empty'/></w14:checkbox>",
                       "<w:r><w:rPr><w:rStyle w:val='Emphasis'/><w:b/></w:rPr><w:t>□</w:t></w:r>")
    body = '<w:p>' + plain + '</w:p>' + date + '<w:p>' + dropdown + '</w:p><w:p>' + combo + '</w:p><w:p>' + checkbox + '</w:p>'
    source = zipfile.ZipFile(io.BytesIO(template()))
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w', compression=zipfile.ZIP_STORED) as archive:
        for entry in source.infolist():
            data = source.read(entry.filename)
            if entry.filename == 'word/document.xml':
                data = ("<w:document xmlns:w='" + W + "' xmlns:w14='" + W14
                        + "'><w:body>" + body + '<w:sectPr/></w:body></w:document>').encode()
            archive.writestr(zipfile.ZipInfo(entry.filename, date_time=(2000, 1, 1, 0, 0, 0)), data)
    source.close()
    return output.getvalue()


def verify(raw, original, index):
    parts = unzip(raw)
    before = unzip(original)
    require(set(parts) == set(before), 'SDT fill adds no package part')
    for name, data in before.items():
        if name != 'word/document.xml':
            require(parts[name] == data, 'unrelated package bytes remain exact')
    root = ET.fromstring(parts['word/document.xml'])
    require(visible(root) == f'客户{index}\n第二行2024年2月29日分期付款Other {index}<&>✓', 'five-control visible content')
    require(not list(root.iter('{' + W + '}showingPlcHdr')), 'placeholder state cleared')
    date = next(root.iter('{' + W + '}date'))
    require(date.attrib['{' + W + '}fullDate'] == '2024-02-29T00:00:00Z', 'date state')
    dropdown = next(root.iter('{' + W + '}dropDownList'))
    require(dropdown.attrib['{' + W + '}lastValue'] == 'parts', 'dropdown internal value')
    require(len(list(dropdown.iter('{' + W + '}listItem'))) == 2, 'dropdown choices preserved')
    combo = next(root.iter('{' + W + '}comboBox'))
    require(combo.attrib['{' + W + '}lastValue'] == f'Other {index}<&>', 'combobox free value')
    checked = next(root.iter('{' + W14 + '}checked'))
    require(checked.attrib['{' + W14 + '}val'] == '1', 'checkbox state')
    fonts = [node for node in root.iter('{' + W + '}rFonts') if node.attrib.get('{' + W + '}ascii') == 'Test Checked']
    require(len(fonts) == 1 and all(fonts[0].attrib['{' + W + '}' + key] == 'Test Checked' for key in ('ascii', 'hAnsi', 'eastAsia', 'cs')), 'checkbox glyph font state')


async def run(args):
    runs = ROOT / 'test-runtime/sdt-control-runs'
    runs.mkdir(parents=True, exist_ok=True, mode=0o700)
    report = ROOT / 'test-results/sdt-controls/local.json'
    report.parent.mkdir(parents=True, exist_ok=True)
    evidence = {'status': 'running', 'server_sha256': digest(args.server.read_bytes())}
    report.write_text(json.dumps(evidence) + '\n')
    with tempfile.TemporaryDirectory(dir=runs, prefix='mcp-') as temporary:
        workspace, config = prepare(Path(temporary).resolve())
        original = fixture()
        source = workspace / 'tenants/local/inbox/controls.docx'
        source.write_bytes(original)
        source.chmod(0o600)
        params = StdioServerParameters(command=str(args.server), args=['serve', '--config', str(config)])
        async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
            agent = DocumentAgent(client, timeout=30)
            await agent.discover()
            require(agent.config['capabilities'].get('native_fill') is True, 'native fill capability')
            _, analyzed = await agent.submit('lo_template', {'op': 'analyze', 'template': 'controls.docx', 'mode': 'async'})
            analysis = analyzed['analysis']
            require(not analysis['defects'] and len(analysis['tags']) == 5, 'five supported SDTs discovered')
            kinds = {tag['name']: tag['sdt']['kind'] for tag in analysis['tags']}
            require(kinds == {'plain': 'plain_text', 'date': 'date', 'dropdown': 'dropdown', 'combo': 'combobox', 'checked': 'checkbox'}, 'exact SDT kinds')
            records = []
            for index in range(3):
                records.append({'id': str(index), 'values': {
                    'plain': f'客户{index}\n第二行',
                    'date': {'type': 'date', 'value': '2024-02-29'},
                    'dropdown': {'type': 'choice', 'value': 'parts'},
                    'combo': f'Other {index}<&>',
                    'checked': {'type': 'bool', 'value': True},
                }})
            results = await agent.batch('controls.docx', records)
            require(all(row['state'] == 'succeeded' for row in results), 'three parallel SDT documents')
            for index, result in enumerate(results):
                verify(await download(client, result), original, index)
                require(result['summary']['filled_count'] == 5 and result['summary']['unfilled_count'] == 0, 'five-control summary')
            replay = await agent.batch('controls.docx', records)
            require([row['job_id'] for row in replay] == [row['job_id'] for row in results], 'SDT fill idempotency')
            _, saved = await agent.submit('lo_document', {'op': 'save_as', 'input': results[0]['artifact']['id'],
                'expected_input_sha256': results[0]['artifact']['sha256'], 'name': 'Controls-result.docx',
                'mode': 'async', 'idempotency_key': 'controls-save-as'})
            require(await download(client, saved) == await download(client, results[0]), 'SDT output save_as exact bytes')
            _, missing = await agent.submit('lo_fill', {'op': 'fill', 'template': 'controls.docx', 'values': {}, 'mode': 'async'})
            require(unzip(await download(client, missing)) == unzip(original), 'missing SDT values preserve every package part')
            failed = None
            try:
                await agent.submit('lo_fill', {'op': 'fill', 'template': 'controls.docx',
                    'values': {'dropdown': {'type': 'choice', 'value': '分期付款'}}, 'mode': 'async'})
            except AgentFailure as error:
                require(str(error) == 'INVALID_VALUE' and error.job_id, 'invalid dropdown fails stably')
                failed = error.job_id
            require(failed is not None, 'display text cannot replace dropdown internal value')
        require(source.read_bytes() == original, 'shared SDT template remains byte-identical')
        with sqlite3.connect(workspace / 'state/jobs.db') as database:
            require(database.execute('SELECT count(*) FROM artifacts WHERE job_id=?', (failed,)).fetchone()[0] == 0, 'failed SDT job has no artifact')
    evidence.update(status='passed', controls=['plain_text', 'date', 'dropdown', 'combobox', 'checkbox'],
                    parallel_documents=3, independent_xml_oracle=True, state_properties=True,
                    idempotent_replay=True, save_as=True, missing_preserves_package_parts=True,
                    source_preserved=True, failed_job_without_artifact=True)
    report.write_text(json.dumps(evidence, ensure_ascii=False, indent=2) + '\n')
    print('five text-state SDTs through real MCP with immutable source: passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/lomcp')
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run, args)
