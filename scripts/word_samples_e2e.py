#!/usr/bin/env python3
"""User reference DOCX corpus: independent XML oracle and real MCP read/edit.

Fixtures are private test inputs, not generated documents or distribution assets.
This script never updates the reviewed corpus manifest and never logs document text.
"""
import argparse
import base64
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
from document_operations_e2e import denied_resource, read_page

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT/"examples"))
from agent_mcp import AgentFailure, DocumentAgent, artifact_metadata, result_object  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402
from mcp.shared.exceptions import MCPError  # noqa: E402

from word_sample_corpus import (W, EDITOR_MARKERS, DOCX_MIME, digest, unzip,
                                story_names, oracle, check_corpus)


async def snapshot(client, result):
    uri = result["document"]["content_uri"]
    cursor = None
    seen = set()
    rows = []
    pages = 0
    first_cursor = None
    while True:
        page = await read_page(client, uri+("?cursor="+cursor if cursor else ""))
        pages += 1
        rows.extend(page["records"])
        cursor = page["next_cursor"]
        if not cursor:
            require(page["done"] and len(rows) == page["total_records"], "snapshot terminates with all records")
            return rows,pages,first_cursor
        require(cursor not in seen and pages < 1000, "no cursor cycle")
        seen.add(cursor)
        first_cursor = first_cursor or cursor


async def download(client, result):
    artifact = artifact_metadata(result, DOCX_MIME)
    data = bytearray()
    while len(data) < artifact["size_bytes"]:
        offset = len(data)
        length = min(65536, artifact["size_bytes"]-offset)
        resource = await client.read_resource(f'lomcp://outputs/{artifact["id"]}?offset={offset}&length={length}')
        chunk = json.loads(resource.contents[0].text)
        raw = base64.b64decode(chunk["data_base64"], validate=True)
        require(chunk["offset"] == offset and chunk["id"] == artifact["id"] and len(raw) == length, "artifact chunk identity")
        require(digest(raw) == chunk["chunk_sha256"] and chunk["sha256"] == artifact["sha256"], "artifact chunk digest")
        data.extend(raw)
    require(digest(data) == artifact["sha256"], "downloaded DOCX SHA")
    return bytes(data)


async def verify_block_insertion(agent, data, input_sha, book_rows):
    original = oracle(data)
    part = 'word/document.xml'
    root = ET.fromstring(original['parts'][part])
    body = root.find(W+'body')
    anchor = next(n for n in body if n.tag in {W+'p', W+'tbl'})
    parents = {child: parent for parent in root.iter() for child in parent}
    def selected(node):
        while node is not None:
            if node.tag in {W+'del', W+'moveFrom', '{http://schemas.openxmlformats.org/markup-compatibility/2006}Choice'}:
                return False
            node = parents.get(node)
        return True
    paragraphs = {n:i for i,n in enumerate(n for n in root.iter(W+'p') if selected(n))}
    if anchor.tag == W+'p':
        target = {'kind':'paragraph','part':part,'paragraph':paragraphs[anchor]}
        expected = original['texts'][part,paragraphs[anchor]]
    else:
        tables = [n for n in root.iter(W+'tbl') if selected(n)]
        target = {'kind':'table','part':part,'table':tables.index(anchor)}
        expected = '\n'.join(original['texts'][part,paragraphs[n]] for n in anchor.iter(W+'p') if selected(n))
    marker = '结构编辑验收<&>🙂'
    _, result = await agent.submit('lo_document', {'op':'edit_blocks','input':input_sha,'expected_input_sha256':input_sha,
        'edits':[{'target':target,'expected_text':expected,'position':'before','blocks':[{'kind':'paragraph','runs':[{'text':marker}]}]}],
        'mode':'async','idempotency_key':'reference-blocks-'+input_sha})
    raw = await download(agent.client,result)
    parts = unzip(raw)
    require(parts.keys()==original['parts'].keys(),'structural reference edit adds no parts')
    for name,value in original['parts'].items():
        if name != part: require(parts[name]==value,'reference block edit preserves every untouched byte')
    before, after = original['parts'][part], parts[part]
    extra = len(after)-len(before)
    common = 0
    while common < len(before) and before[common]==after[common]: common += 1
    require(extra>0 and after[common+extra:]==before[common:],'reference story has one contiguous insertion and all other bytes exact')
    updated = ET.fromstring(after)
    new_body = updated.find(W+'body')
    index = list(body).index(anchor)
    inserted = list(new_body)[index]
    require(inserted.tag==W+'p' and ''.join(n.text or '' for n in inserted.iter(W+'t'))==marker,'reference inserted paragraph is actual requested content')
    new_body.remove(inserted)
    require(ET.tostring(updated)==ET.tostring(root),'reference structure, properties and markers all preserved')
    _, inventory = await agent.submit('lo_document', {'op':'bookmarks','input':result['artifact']['id'],'mode':'async'})
    changed,_,_ = await snapshot(agent.client,inventory)
    expected_books = json.loads(json.dumps(book_rows))
    for book in expected_books:
        if book['part']==part:
            for endpoint in ['start','end']:
                if book[endpoint] is not None:
                    book[endpoint]['paragraph'] += 1
    require(changed==expected_books,'all reference bookmark identities and shifted coordinates preserved')
    return digest(raw)


def verify_edit(before, after, target, expected, replacement, location, formatted=False):
    original = oracle(before)
    updated = oracle(after)
    part,paragraph,start,end = location
    require(original["parts"].keys() == updated["parts"].keys(), "no added/deleted package parts")
    for name,data in original["parts"].items():
        if name != part:
            require(updated["parts"][name] == data, "untouched parts remain byte-identical")
    expected_texts = dict(original["texts"])
    raw = expected_texts[part,paragraph].encode()
    require(raw[start:end].decode() == expected, "independent expected range")
    expected_texts[part,paragraph] = (raw[:start]+replacement.encode()+raw[end:]).decode()
    require(updated["texts"] == expected_texts, "only selected logical text changes")
    for name in story_names(original["parts"]):
        a,b = ET.fromstring(original["parts"][name]),ET.fromstring(updated["parts"][name])
        for tag in ["pPr","rPr","tblPr","trPr","tcPr","tblGrid","sectPr","bookmarkStart","bookmarkEnd"]:
            if formatted and tag == 'rPr':
                continue
            require([ET.tostring(n) for n in a.iter(W+tag)] == [ET.tostring(n) for n in b.iter(W+tag)], "format, structure and bookmarks preserved")
        if formatted:
            old_p, new_p = list(a.iter(W+'p')), list(b.iter(W+'p'))
            require(len(old_p)==len(new_p), 'rich edit preserves paragraph count')
            for index,(old,new) in enumerate(zip(old_p,new_p,strict=True)):
                if name != part or index != paragraph:
                    require(ET.tostring(old)==ET.tostring(new), 'rich formatting preserves all other paragraphs')
            if name == part:
                offset=0; found=False
                for run in new_p[paragraph].findall(W+'r'):
                    text=''.join((n.text or '') if n.tag==W+'t' else {W+'br':'\n',W+'cr':'\n',W+'tab':'\t',W+'noBreakHyphen':'\u2011',W+'softHyphen':'\xad'}.get(n.tag,'') for n in run.iter())
                    end_offset=offset+len(text.encode())
                    if offset==start and end_offset==start+len(replacement.encode()) and text==replacement:
                        pr=run.find(W+'rPr')
                        found=pr is not None and all(pr.find(W+key) is not None and pr.find(W+key).get(W+'val')==value for key,value in [('b','0'),('bCs','0'),('color','345678')])
                    offset=end_offset
                require(found, 'actual rich replacement run and direct formatting')
    require(len(updated["texts"]) == len(original["texts"]), "no paragraph deletion or splitting")
    return digest(after)


async def failed_edit(agent, payload, code):
    payload = {key:value for key,value in payload.items() if value is not None}
    result = await agent.call("lo_document", {**payload, "mode":"async"})
    job_id = result["job_id"]
    for _ in range(200):
        status = await agent.call("lo_job", {"op":"status", "job_id":job_id})
        if status["state"] in {"failed","cancelled","expired","succeeded"}:
            require(status["state"] == "failed", "invalid edit must fail")
            require(status["error_code"] == code and status["attempt"] == 1, "stable non-retryable edit failure")
            return job_id
        await anyio.sleep(0.02)
    raise RuntimeError("invalid edit job did not terminate")


async def run(args):
    corpus = check_corpus()
    run_root = ROOT/"test-runtime/word-sample-runs"
    run_root.mkdir(parents=True, exist_ok=True, mode=0o700)
    results = []
    with tempfile.TemporaryDirectory(dir=run_root, prefix="mcp-") as temporary:
        workspace,config = prepare(Path(temporary).resolve())
        inbox = workspace/"tenants/local/inbox"
        for row in corpus:
            destination = inbox/row["file"]
            destination.write_bytes((ROOT/"tests/word_samples"/row["file"]).read_bytes())
            destination.chmod(0o600)
        params = StdioServerParameters(command=str(args.server), args=["serve", "--config", str(config)])
        saved = None
        async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
            agent = DocumentAgent(client, timeout=30)
            await agent.discover()
            require(agent.config["capabilities"]["native_document_bookmarks"] and agent.config["capabilities"]["native_document_text_edit"], "actual bookmark/edit capabilities")
            failed_ids = []
            for row in corpus:
                data = (ROOT/"tests/word_samples"/row["file"]).read_bytes()
                expected = oracle(data)
                _,info = await agent.submit("lo_document", {"op":"info", "input":row["file"], "mode":"async"})
                require(info["document"]["info"]["input_sha256"] == row["sha256"], "source identity")
                require(info["document"]["info"]["paragraphs"] == row["paragraphs"] and info["document"]["info"]["tables"] == row["tables"], "independent info counts")
                _,text_result = await agent.submit("lo_document", {"op":"extract_text", "input":row["file"], "mode":"async"})
                text_rows,_,text_cursor = await snapshot(client,text_result)
                actual = {}
                for record in text_rows:
                    key = record["part"],record["paragraph"]
                    require(record["start_byte"] == len(actual.get(key, "").encode()), "contiguous extracted text")
                    actual[key] = actual.get(key, "")+record["text"]
                require(actual == expected["texts"], "all actual reference text matches independent XML")
                request = {"op":"bookmarks", "input":row["file"], "mode":"async", "idempotency_key":"reference-bookmarks-"+row["sha256"]}
                job_id,inventory = await agent.submit("lo_document",request)
                book_rows,pages,cursor = await snapshot(client,inventory)
                fields = ("part","id","name","start","end")
                require([{k:b[k] for k in fields} for b in book_rows] == expected["bookmarks"], "independent bookmark identity/position oracle")
                report = inventory["document"]["inventory"]
                require(report["records"] == row["bookmarks"] and report["business_bookmarks"] == row["business_bookmarks"] and report["editor_markers"] == row["editor_markers"], "bookmark classification")
                require(all(b["editor_marker"] == (b["name"] in EDITOR_MARKERS) for b in book_rows), "editor marker is never a business field")
                if cursor:
                    saved = request,job_id,inventory["document"]["content_uri"],cursor
                    await denied_resource(client,text_result["document"]["content_uri"]+"?cursor="+cursor)
                if text_cursor:
                    await denied_resource(client,inventory["document"]["content_uri"]+"?cursor="+text_cursor)
                if row["business_bookmarks"]:
                    selected = next((b for b in book_rows if b["text_editable"]), None)
                    require(selected is not None, "business-bookmark fixture has an actually editable target")
                    part,paragraph = selected["part"],selected["start"]["paragraph"]
                    start,end = selected["start"]["byte_offset"],selected["end"]["byte_offset"]
                    target = {"kind":"bookmark", "part":part, "name":selected["name"]}
                else:
                    part,paragraph = next((key for key in expected["plain"] if expected["texts"][key]), (None,None))
                    require(part is not None, "reference without business bookmarks has a plain paragraph")
                    start,end = 0,len(expected["texts"][part,paragraph].encode())
                    target = {"kind":"range", "part":part, "paragraph":paragraph, "start_byte":start, "end_byte":end}
                value = expected["texts"][part,paragraph].encode()[start:end].decode()
                replacement = "验收内容<&>🙂"
                edit = {"target":target, "expected_text":value, "replacement":replacement}
                payload = {"op":"edit", "input":row["sha256"], "expected_input_sha256":row["sha256"], "edits":[edit], "mode":"async", "idempotency_key":"reference-edit-"+row["sha256"]}
                try:
                    edit_id,edited = await agent.submit("lo_document",payload)
                except AgentFailure as error:
                    status = await agent.call("lo_job",{"op":"status","job_id":error.job_id})
                    raise RuntimeError(f'reference edit failed: {row["file"]}, code={status["error_code"]}') from None
                output = await download(client,edited)
                output_sha = verify_edit(data,output,target,value,replacement,(part,paragraph,start,end))
                require(edited["document"]["saved"] is False and edited["document"]["edit"]["output_sha256"] == output_sha, "independent draft is not falsely reported as saved")
                replay_id,replay = await agent.submit("lo_document",payload)
                require(replay_id == edit_id and replay["artifact"] == edited["artifact"], "same immutable edit is idempotent")
                rich_target = target if target['kind']=='bookmark' else {**target,'end_byte':start+len(replacement.encode())}
                rich_value='富文本\n内容\t段'
                _, rich=await agent.submit('lo_document',{'op':'edit','input':edited['artifact']['id'],'expected_input_sha256':edited['artifact']['sha256'],
                    'edits':[{'target':rich_target,'expected_text':replacement,'replacement':rich_value,'format':{'bold':False,'color':'345678'}}],
                    'mode':'async','idempotency_key':'reference-rich-'+row['sha256']})
                rich_sha=verify_edit(output,await download(client,rich),rich_target,replacement,rich_value,(part,paragraph,start,start+len(replacement.encode())),formatted=True)
                require(rich['document']['edit']['schema_version']==2 and rich['document']['saved'] is False,'real reference rich draft report')
                block_sha=await verify_block_insertion(agent,data,row['sha256'],book_rows)
                require((inbox/row["file"]).read_bytes() == data, "source inbox remains unchanged")
                if not failed_ids:
                    changed = {**payload,"edits":[{**edit,"replacement":"different intent"}]}
                    try:
                        await agent.call("lo_document",changed)
                    except AgentFailure as error:
                        require(str(error) == "IDEMPOTENCY_CONFLICT", "same key cannot mutate edit intent")
                    else:
                        raise RuntimeError("changed edit intent reused an idempotency key")
                    before = await agent.call("lo_job",{"op":"list","limit":100})
                    invalid = [{key:value for key,value in payload.items() if key != "expected_input_sha256"},
                               {**payload,"edits":[]}, {**payload,"input":"/etc/passwd"},
                               {**payload,"edits":[{**edit,"target":{**target,"unexpected":True}}]},
                               {**payload,"edits":[{**edit,"replacement":"control\u0001"}]},
                               {**payload,"edits":[{**edit,"target":{**target,"kind":"unknown"}}]}]
                    for bad in invalid:
                        try:
                            result_object(await client.call_tool("lo_document",bad))
                        except (MCPError,AgentFailure):
                            pass
                        else:
                            raise RuntimeError("invalid edit request reached computation")
                    after = await agent.call("lo_job",{"op":"list","limit":100})
                    require(before == after,"invalid edit requests must not enqueue jobs")
                    bad = {**payload, "idempotency_key":None, "expected_input_sha256":"0"*64}
                    failed_ids.append(await failed_edit(agent,bad,"DOCUMENT_CONFLICT"))
                    # A valid first edit plus a failing second edit cannot publish a partial DOCX.
                    bad = {**payload, "idempotency_key":None, "edits":[edit,{**edit,"expected_text":"incorrect precondition"}]}
                    failed_ids.append(await failed_edit(agent,bad,"DOCUMENT_CONFLICT"))
                cross = next((b for b in book_rows if b["reason"] == "CROSS_PARAGRAPH"),None)
                if cross:
                    bad = {**payload, "idempotency_key":None, "edits":[{"target":{"kind":"bookmark","part":cross["part"],"name":cross["name"]},"expected_text":"","replacement":"x"}]}
                    failed_ids.append(await failed_edit(agent,bad,"UNSUPPORTED_DOCUMENT"))
                results.append({"file":row["file"],"input_sha256":row["sha256"],"bookmarks":row["bookmarks"],"business_bookmarks":row["business_bookmarks"],"bookmark_pages":pages,
                                "editable_bookmarks":sum(b["text_editable"] for b in book_rows),"edit_selector":target["kind"],"output_sha256":output_sha,"rich_output_sha256":rich_sha,"rich_inline_edit":True,"block_edit":True,"block_output_sha256":block_sha,"source_preserved":True})
            # A genuinely zero-bookmark derivative is explicitly distinct from the seven originals.
            original = (ROOT/"tests/word_samples/笔录模板.docx").read_bytes()
            derived = io.BytesIO()
            original_parts = unzip(original)
            with zipfile.ZipFile(derived,"w",compression=zipfile.ZIP_STORED) as archive:
                for part,data in original_parts.items():
                    if part in story_names(original_parts):
                        root = ET.fromstring(data)
                        for parent in root.iter():
                            for child in list(parent):
                                if child.tag in {W+"bookmarkStart",W+"bookmarkEnd"}:
                                    parent.remove(child)
                        data = ET.tostring(root,encoding="utf-8")
                    archive.writestr(part,data)
            data = derived.getvalue()
            path = inbox/"derived-no-bookmarks.docx"
            path.write_bytes(data)
            path.chmod(0o600)
            _,empty = await agent.submit("lo_document",{"op":"bookmarks","input":path.name,"mode":"async"})
            empty_rows,_,_ = await snapshot(client,empty)
            require(empty_rows == [] and empty["artifact"]["size_bytes"] == 0, "genuine empty inventory")
            expected = oracle(data)
            part,paragraph = next(k for k in expected["plain"] if expected["texts"][k])
            value = expected["texts"][part,paragraph]
            edit = {"target":{"kind":"range","part":part,"paragraph":paragraph,"start_byte":0,"end_byte":len(value.encode())},"expected_text":value,"replacement":"无书签文本编辑"}
            _,edited = await agent.submit("lo_document",{"op":"edit","input":digest(data),"expected_input_sha256":digest(data),"edits":[edit],"mode":"async"})
            verify_edit(data,await download(client,edited),edit["target"],value,edit["replacement"],(part,paragraph,0,len(value.encode())))
            require(saved is not None, "large real bookmark inventory requires actual pagination")
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            agent = DocumentAgent(client,timeout=30)
            await agent.discover()
            request,job_id,uri,cursor = saved
            replay_id,_ = await agent.submit("lo_document",request)
            require(replay_id == job_id, "restart preserves bookmark job")
            page = await read_page(client,uri+"?cursor="+cursor)
            require(page["job_id"] == job_id, "restart preserves bookmark cursor")
            # Check durable failed jobs expose no artifact through MCP.
            for failed_id in failed_ids:
                await denied_resource(client,"lomcp://documents/"+failed_id+"/bookmarks")
        with sqlite3.connect(workspace/"state/jobs.db") as database:
            for failed_id in failed_ids:
                require(database.execute("SELECT COUNT(*) FROM artifacts WHERE job_id=?",(failed_id,)).fetchone()[0] == 0, "failed edit has no committed artifact")
            registered = {row[0] for row in database.execute("SELECT id FROM artifacts")}
            physical = {path.name for path in (workspace/"tenants/local/outputs").iterdir()}
            require(physical == registered, "no unregistered/partial artifact remains")
        check_corpus()
        result = {"schema_version":1,"status":"passed","scope":"seven user reference DOCX -> actual MCP info/text/bookmarks/edit -> worker -> independent ZIP/XML oracle",
                  "server_sha256":digest(args.server.read_bytes()),"manifest_sha256":digest((ROOT/"tests/word_samples.manifest.json").read_bytes()),
                  "samples":results,"derived_zero_bookmark_case":True,"atomic_failure_cases":len(failed_ids),"invalid_requests_rejected_before_enqueue":6,"changed_idempotency_intent_rejected":True,"restart":True,
                  "real_libreoffice":False,"word_wps_consumer_open":False,"create_save_save_as":False}
        output = ROOT/"test-results/native-document/word-samples-e2e.json"
        output.parent.mkdir(parents=True,exist_ok=True)
        output.write_text(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
        print(json.dumps({"status":"passed","samples":len(results),"bookmarks":sum(r["bookmarks"] for r in results),"edit_by_bookmark":sum(r["edit_selector"] == "bookmark" for r in results),"edit_by_range":sum(r["edit_selector"] == "range" for r in results),"failure_cases":len(failed_ids)},ensure_ascii=False))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server",type=Path,default=ROOT/"target/debug/lomcp")
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run,args)
