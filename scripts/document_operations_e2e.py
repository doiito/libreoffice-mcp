#!/usr/bin/env python3
"""Real MCP/worker/document snapshot tests, with no sandbox or model dependency."""
import argparse
import hashlib
import html
import io
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import time
import zipfile

import anyio
from agent_e2e import prepare, require, template

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT/"examples"))
from agent_mcp import DocumentAgent, artifact_metadata, result_object  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402
from mcp.shared.exceptions import MCPError  # noqa: E402

W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"


def document(body):
    source = zipfile.ZipFile(io.BytesIO(template()))
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_STORED) as archive:
        for entry in source.infolist():
            data = source.read(entry.filename)
            if entry.filename == "word/document.xml":
                data = f'<w:document xmlns:w="{W}"><w:body>{body}<w:sectPr/></w:body></w:document>'.encode()
            archive.writestr(zipfile.ZipInfo(entry.filename, date_time=(2000,1,1,0,0,0)), data)
    source.close()
    return output.getvalue()


async def read_page(client, uri):
    resource = await client.read_resource(uri)
    text = resource.contents[0].text
    require(len(text.encode()) <= 96*1024, "bounded logical page")
    return json.loads(text)


async def denied_resource(client, uri):
    try:
        await client.read_resource(uri)
    except MCPError:
        return
    raise RuntimeError("invalid extraction cursor or job was accepted")


async def run(args):
    if args.require_rich_content:
        await run_rich(args)
        return
    run_root = ROOT/"test-runtime/native-document-runs"
    run_root.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.TemporaryDirectory(dir=run_root, prefix="read-") as temporary:
        base = Path(temporary).resolve()
        workspace, config = prepare(base)
        inbox = workspace/"tenants/local/inbox"
        text = "中文<&>🙂مرحبا\tשלום\n"*12000
        body = f'<w:p><w:r><w:t xml:space="preserve">{html.escape(text, quote=False)}</w:t></w:r></w:p>'
        body += '<w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>cell B</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/>'
        source = document(body)
        for name, data in [("read.docx", source), ("other.docx", document('<w:p><w:r><w:t>other</w:t></w:r></w:p>')), ("empty.docx", document("")), ("unsupported.docx", document("<w:altChunk/>"))]:
            path = inbox/name
            path.write_bytes(data)
            path.chmod(0o600)
        params = StdioServerParameters(command=str(args.server), args=["serve", "--config", str(config)])
        async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
            agent = DocumentAgent(client, timeout=30)
            await agent.discover()
            require(agent.config["capabilities"]["native_document_info"] and agent.config["capabilities"]["native_document_extract"], "native document capabilities")
            info_id, info = await agent.submit("lo_document", {"op":"info", "input":"read.docx", "mode":"async", "idempotency_key":"document-info"})
            info = info["document"]["info"]
            require(info["input_sha256"] == hashlib.sha256(source).hexdigest(), "information source binding")
            require(info["paragraphs"] == 4 and info["tables"] == 1, "information counts")
            request = {"op":"extract_text", "input":"read.docx", "mode":"async", "idempotency_key":"document-extract"}
            job_id, extracted = await agent.submit("lo_document", request)
            artifact = artifact_metadata(extracted, "application/x-ndjson")
            uri = extracted["document"]["content_uri"]
            metadata = await client.read_resource("lomcp://outputs/"+artifact["id"])
            require(json.loads(metadata.contents[0].text)["media_type"] == "application/x-ndjson", "typed extraction artifact")
            assembled = {}
            ends = {}
            complete = set()
            cursor = None
            first_cursor = None
            pages = 0
            record_count = 0
            while True:
                page = await read_page(client, uri+("?cursor="+cursor if cursor else ""))
                pages += 1
                require(page["job_id"] == job_id and page["input_sha256"] == hashlib.sha256(source).hexdigest(), "page belongs to immutable source")
                for row in page["records"]:
                    key = (row["part"], row["paragraph"])
                    require(key not in complete and row["start_byte"] == ends.get(key, 0), "contiguous paragraph segments")
                    require(row["end_byte"]-row["start_byte"] == len(row["text"].encode()), "Unicode byte offsets")
                    ends[key] = row["end_byte"]
                    assembled[key] = assembled.get(key, "")+row["text"]
                    if row["paragraph_complete"]:
                        complete.add(key)
                    if row["paragraph"] in (1, 2):
                        require(row["table_path"][0]["column"] == row["paragraph"]-1, "table cell coordinates")
                    record_count += 1
                cursor = page["next_cursor"]
                if cursor and first_cursor is None:
                    first_cursor = cursor
                if not cursor:
                    require(page["done"], "complete page termination")
                    break
                require(pages < 1000, "bounded pagination")
            require(pages > 2 and record_count == extracted["document"]["extraction"]["records"], "real multi-page extraction")
            require(assembled == {("word/document.xml", 0):text, ("word/document.xml", 1):"cell A", ("word/document.xml", 2):"cell B", ("word/document.xml", 3):""}, "independent content oracle")
            require(len(complete) == 4, "all paragraphs complete")
            # The alias remains pinned to its imported CAS snapshot even when
            # an operator changes the inbox file during pagination/replay.
            (inbox/"read.docx").write_bytes(document('<w:p><w:r><w:t>changed inbox</w:t></w:r></w:p>'))
            replay_id, replay = await agent.submit("lo_document", request)
            require(replay_id == job_id and replay["artifact"] == extracted["artifact"], "idempotent snapshot replay")
            other_id, other = await agent.submit("lo_document", {"op":"extract_text", "input":"other.docx", "mode":"async"})
            await denied_resource(client, other["document"]["content_uri"]+"?cursor="+first_cursor)
            await denied_resource(client, f"lomcp://documents/{info_id}/text")
            prefix = first_cursor.rsplit(":", 1)[0]+":"
            for invalid in [prefix+"1", prefix+"01", prefix+str(artifact["size_bytes"]+1), first_cursor+"&cursor="+first_cursor, first_cursor.replace("d1:", "d0:", 1)]:
                await denied_resource(client, uri+"?cursor="+invalid)
            empty_id, empty = await agent.submit("lo_document", {"op":"extract_text", "input":"empty.docx", "mode":"async"})
            empty_page = await read_page(client, empty["document"]["content_uri"])
            require(empty_page["done"] and empty_page["records"] == [], "empty snapshot extraction")
            for bad in [{"op":"info", "input":"/etc/passwd"}, {"op":"info", "input":"read.docx", "options":{"limits":{}}}, {"op":"info", "input":"read.docx", "unexpected":True}]:
                try:
                    result_object(await client.call_tool("lo_document", bad))
                except MCPError:
                    pass
                else:
                    raise RuntimeError("invalid document request reached computation")
            failed = await agent.call("lo_document", {"op":"extract_text", "input":"unsupported.docx", "mode":"async"})
            for _ in range(200):
                status = await agent.call("lo_job", {"op":"status", "job_id":failed["job_id"]})
                if status["state"] in {"failed", "cancelled", "expired", "succeeded"}:
                    break
                await anyio.sleep(0.01)
            require(status["state"] == "failed", "unsupported extraction is not successful content")
        async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
            page = await read_page(client, uri+"?cursor="+first_cursor)
            require(page["job_id"] == job_id and page["input_sha256"] == hashlib.sha256(source).hexdigest(), "restart retains cursor/source")
            agent = DocumentAgent(client, timeout=30)
            await agent.discover()
            replay_id, _ = await agent.submit("lo_document", request)
            require(replay_id == job_id, "restart retains extraction job")
        with sqlite3.connect(workspace/"state/jobs.db") as database:
            require(database.execute("PRAGMA user_version").fetchone()[0] == 10, "schema version ten")
            require(database.execute("PRAGMA foreign_key_check").fetchall() == [], "document foreign keys")
        result = {"schema_version":1, "status":"passed", "scope":"real Agent MCP -> durable native document jobs -> native child -> immutable JSONL -> paged resources",
                  "info":True, "extract_text":True, "records":record_count, "pages":pages, "restart":True, "cursor_attacks_rejected":7,
                  "typed_artifact":True, "empty_snapshot":True, "source_cas_pin":True, "server_sha256":hashlib.sha256(args.server.read_bytes()).hexdigest(),
                  "create_edit_save_as":False, "real_libreoffice":False, "official_conformance":False}
        output = ROOT/"test-results/native-document/read-e2e.json"
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps(result, ensure_ascii=False, indent=2)+"\n")
        print(json.dumps(result, ensure_ascii=False))


async def run_rich(args):
    """Run and bind every native DOCX sub-gate to the current server binary."""
    server_sha256 = hashlib.sha256(args.server.read_bytes()).hexdigest()
    aggregate = ROOT / 'test-results/native-document/rich-operations-e2e.json'
    aggregate.parent.mkdir(parents=True, exist_ok=True)
    aggregate.write_text(json.dumps({'schema_version': 1, 'status': 'running', 'server_sha256': server_sha256}) + '\n')
    cases = [
        ('read', 'document_operations_e2e.py', ROOT / 'test-results/native-document/read-e2e.json'),
        ('lifecycle', 'document_lifecycle_e2e.py', ROOT / 'test-results/native-document/lifecycle-e2e.json'),
        ('inline', 'inline_edit_e2e.py', ROOT / 'test-results/inline-edit/local.json'),
        ('blocks-and-bookmark', 'block_edit_e2e.py', ROOT / 'test-results/block-edit/local.json'),
        ('images', 'image_injection_e2e.py', ROOT / 'test-results/image-injection/local.json'),
        ('sdt-controls', 'sdt_controls_e2e.py', ROOT / 'test-results/sdt-controls/local.json'),
        ('template-blocks', 'template_blocks_e2e.py', ROOT / 'test-results/template-blocks/local.json'),
        ('user-word-samples', 'word_samples_e2e.py', ROOT / 'test-results/native-document/word-samples-e2e.json'),
    ]
    reports = {}
    for name, script, report in cases:
        started = time.time_ns()
        command = [sys.executable, str(ROOT / 'scripts' / script), '--server', str(args.server)]
        process = await anyio.run_process(command, check=False, stderr=-1, stdout=-1)
        require(process.returncode == 0, name + ' sub-gate failed: ' + process.stderr.decode(errors='replace')[-2000:])
        require(report.is_file() and report.stat().st_mtime_ns >= started, name + ' did not produce a fresh report')
        value = json.loads(report.read_text())
        require(value.get('status') == 'passed', name + ' report is not passed')
        require(value.get('server_sha256') == server_sha256, name + ' report belongs to another binary')
        reports[name] = {
            'path': str(report.relative_to(ROOT)),
            'sha256': hashlib.sha256(report.read_bytes()).hexdigest(),
        }
    assertions = {
        'read': ('info', 'extract_text', 'restart', 'source_cas_pin'),
        'lifecycle': ('create', 'save', 'save_as', 'shared_templates_preserved', 'source_versions_preserved_on_fill'),
        'inline': ('format_locality', 'soft_controls', 'table_header_footer', 'actual_agent_example', 'source_preserved'),
        'blocks-and-bookmark': ('insert_replace_delete', 'table_header_footer', 'structural_bookmark_replace',
                                'structural_bookmark_markers_preserved', 'actual_agent_example', 'source_preserved'),
        'images': ('independent_png_pixels', 'anchor_geometry_preserved', 'license_audit', 'source_preserved'),
        'sdt-controls': ('independent_xml_oracle', 'state_properties', 'save_as', 'source_preserved'),
        'template-blocks': ('source_templates_preserved', 'save_as', 'idempotent_replay'),
        'user-word-samples': ('derived_zero_bookmark_case', 'restart'),
    }
    for name, fields in assertions.items():
        value = json.loads((ROOT / reports[name]['path']).read_text())
        require(all(value.get(field) is True for field in fields), name + ' report lacks required proof')
    sample = json.loads((ROOT / reports['user-word-samples']['path']).read_text())
    require(len(sample.get('samples', [])) == 7 and sample.get('atomic_failure_cases', 0) > 0, 'seven provided Word samples and atomic negatives')
    controls = json.loads((ROOT / reports['sdt-controls']['path']).read_text())
    require(controls.get('controls') == ['plain_text', 'date', 'dropdown', 'combobox', 'checkbox'], 'five text-state SDTs')
    result = {
        'schema_version': 1,
        'status': 'passed',
        'scope': 'fresh real-MCP native DOCX read/lifecycle/inline/block/bookmark/image/SDT/template/sample gates with independent oracles',
        'server_sha256': server_sha256,
        'reports': reports,
        'create_save_save_as_open_list': True,
        'paragraph_text_table_header_footer': True,
        'cross_paragraph_bookmark': True,
        'image_and_picture_control': True,
        'text_state_controls': 5,
        'user_reference_samples': 7,
        'parallel_documents': True,
        'agent_entrypoints': True,
        'shared_sources_preserved': True,
        'real_libreoffice': False,
        'office_consumer_visual_conformance': False,
    }
    aggregate.write_text(json.dumps(result, ensure_ascii=False, indent=2) + '\n')
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT/"target/debug/lomcp")
    parser.add_argument("--require-rich-content", "--require-create-save-as-edit", dest="require_rich_content", action="store_true")
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run, args)
