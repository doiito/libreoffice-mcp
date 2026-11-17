#!/usr/bin/env python3
"""Real SDK client -> stdio service -> durable queue -> native child -> DOCX.

Uses synthetic OOXML fixtures; this is not an Office producer or LO acceptance
suite. No mocks, engine imports, paid model calls or protocol bypasses.
"""
import argparse
import asyncio
import base64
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

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "examples"))
from agent_mcp import AgentFailure, DocumentAgent, artifact_metadata, canonical, result_object  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402
from mcp.shared.exceptions import MCPError  # noqa: E402


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def template():
    output = io.BytesIO()
    w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_STORED) as archive:
        def entry(name, content):
            archive.writestr(zipfile.ZipInfo(name, date_time=(2000,1,1,0,0,0)), content)
        entry("[Content_Types].xml", '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
        entry("_rels/.rels", '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
        entry("word/document.xml", f'<w:document xmlns:w="{w}"><w:body><w:p><w:r><w:t>合同{{{{name}}}}金额{{{{amount:format=#,##0.00}}}}</w:t></w:r></w:p><w:sectPr/></w:body></w:document>')
        entry("customXml/readonly.xml", '<preserve exact="yes">{{name}}</preserve>')
    return output.getvalue()


def prepare(base):
    workspace = base / "workspace"
    for path in [workspace, workspace / "tenants", workspace / "tenants/local", workspace / "tenants/local/inbox"]:
        path.mkdir(mode=0o700)
    source = workspace / "tenants/local/inbox/contract.docx"
    source.write_bytes(template())
    source.chmod(0o600)
    config = base / "config.toml"
    config.write_text(f'[workspace]\nroot = {json.dumps(str(workspace))}\n[server]\nmax_concurrency = 2\n')
    return workspace, config


async def workflow(server, workspace, config):
    params = StdioServerParameters(command=str(server), args=["serve", "--config", str(config)])
    async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
        agent = DocumentAgent(client, timeout=20)
        await agent.discover()
        require(len(agent.schemas) == 8, "eight tool schemas")
        resources = await client.list_resource_templates()
        require(any("/tags" in item.uri_template for item in resources.resource_templates), "tag resources")
        require(agent.config["capabilities"]["native_fill"] is True, "native capability")
        require(agent.config["capabilities"]["sandbox_document_io"] is False, "no false Firecracker claim")
        require(str(workspace) not in canonical(agent.config), "config path redaction")
        prompts = await client.list_prompts()
        require({p.name for p in prompts.prompts} == {"lomcp_doc_from_template", "lomcp_batch_fill_review"}, "prompts")
        prompt = await client.get_prompt("lomcp_doc_from_template")
        require(bool(prompt.messages), "prompt contents")
        records = [{"id": f"record-{i}", "values": {"name": f"客户{i}<&>", "amount": {"type": "number", "value": "9007199254740993.005"}}} for i in range(3)]
        results = await agent.batch("contract.docx", records)
        require(all(row["state"] == "succeeded" for row in results), "batch jobs succeeded")
        replay = await agent.batch("contract.docx", records)
        require([r["job_id"] for r in replay] == [r["job_id"] for r in results], "idempotency recovery")
        require([r["artifact"] for r in replay] == [r["artifact"] for r in results], "same durable artifacts")
        digest = hashlib.sha256(template()).hexdigest()
        tags = await client.read_resource(f"lomcp://templates/{digest}/tags")
        tags = json.loads(tags.contents[0].text)
        require(tags["tag_count"] == 2 and tags["next_cursor"] is None, "version-bound tag resource")
        try:
            await client.read_resource(f"lomcp://templates/{digest}/tags?cursor=999999")
        except MCPError:
            pass
        else:
            raise RuntimeError("invalid tag cursor accepted")
        for index, row in enumerate(results):
            artifact = artifact_metadata(row, "application/vnd.openxmlformats-officedocument.wordprocessingml.document")
            metadata = await client.read_resource("lomcp://outputs/" + artifact["id"])
            require(artifact["sha256"] in metadata.contents[0].text, "authorized output metadata")
            downloaded = bytearray()
            offset = 0
            while offset < artifact["size_bytes"]:
                part = await client.read_resource(f'lomcp://outputs/{artifact["id"]}?offset={offset}&length=1024')
                part = json.loads(part.contents[0].text)
                chunk = base64.b64decode(part["data_base64"], validate=True)
                require(hashlib.sha256(chunk).hexdigest() == part["chunk_sha256"], "MCP chunk digest")
                require(part["offset"] == offset and part["size_bytes"] == artifact["size_bytes"], "MCP chunk range")
                downloaded.extend(chunk)
                offset += len(chunk)
            require(hashlib.sha256(downloaded).hexdigest() == artifact["sha256"], "whole MCP export digest")
            # Independent filesystem/ZIP/XML consumer is acceptance inspection,
            # never an Agent fallback when a tool or protocol fails.
            data = (workspace / "tenants/local/outputs" / artifact["id"]).read_bytes()
            require(downloaded == data, "MCP export matches durable artifact")
            require(hashlib.sha256(data).hexdigest() == artifact["sha256"], "artifact digest")
            require(len(data) == artifact["size_bytes"], "artifact size")
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                root = ET.fromstring(archive.read("word/document.xml"))
                visible = "".join(node.text or "" for node in root.iter("{http://schemas.openxmlformats.org/wordprocessingml/2006/main}t"))
                require(visible == f"合同客户{index}<&>金额9,007,199,254,740,993.01", "real native document output")
                require(archive.read("customXml/readonly.xml") == b'<preserve exact="yes">{{name}}</preserve>', "readonly part fidelity")
        try:
            await agent.call("lo_fill", {"op":"fill", "template":"contract.docx", "values":{}, "mode":"async", "idempotency_key":"same-key"})
            await agent.call("lo_fill", {"op":"fill", "template":"contract.docx", "values":{"name":"changed"}, "mode":"async", "idempotency_key":"same-key"})
        except AgentFailure as error:
            require(str(error) == "IDEMPOTENCY_CONFLICT", "structured conflict")
        else:
            raise RuntimeError("idempotency conflict not rejected")
        unavailable = result_object(await client.call_tool("lo_job", {"op":"list", "limit":1}))
        require(bool(unavailable["jobs"]), "job page")
        cursor = unavailable["next_cursor"]
        seen = {unavailable["jobs"][0]["job_id"]}
        while cursor:
            page = await agent.call("lo_job", {"op":"list", "limit":1, "cursor":cursor})
            for job in page["jobs"]:
                require(job["job_id"] not in seen, "no duplicate page")
                seen.add(job["job_id"])
            cursor = page["next_cursor"]
        require(len(seen) >= 5, "all durable jobs paged")
        cancelled = await agent.call("lo_fill", {"op":"fill", "template":"contract.docx", "values":{}, "mode":"async"})
        status = await agent.call("lo_job", {"op":"cancel", "job_id":cancelled["job_id"]})
        require(status["state"] in {"cancelled", "succeeded"}, "cancel is terminal safe")
        # Invalid arguments must fail at the server even if a client omits local
        # schema checks. No file/path payload is reflected in the error.
        try:
            result_object(await client.call_tool("lo_fill", {"op":"fill", "template":"contract.docx", "values":{}, "options":{"limits":{"max_total_bytes":2**40}}}))
        except (AgentFailure, MCPError):
            pass
        else:
            raise RuntimeError("security limit override accepted")
        try:
            await agent.batch("contract.docx", records, pdf=True)
        except AgentFailure as error:
            require(str(error) == "LO_UNAVAILABLE", "no host conversion fallback")
        else:
            raise RuntimeError("unavailable LO succeeded")
        return {"protocol_version":str(client.protocol_version), "documents":len(results), "durable_jobs":len(seen)}


async def raw_attacks(server, config, workspace):
    frames = [
        b'{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"lo_fill","arguments":{"op":"fill","template":"contract.docx","values":{"name":"one","name":"two"}}}}\n',
        b'{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"lo_fill","arguments":{"op":"fill","template":"contract.docx","values":{"amount":{"type":"number","value":{"$serde_json::private::Number":"1"}}}}}}\n',
    ]
    before = set((workspace / "tenants/local/outputs").iterdir())
    async def read_all(stream):
        data = bytearray()
        while True:
            try:
                data.extend(await stream.receive())
                require(len(data) <= 256 * 1024, "bounded raw protocol output")
            except anyio.EndOfStream:
                return bytes(data)
    for frame in frames:
        # Use the same AnyIO process lifecycle as the SDK; do not mix child
        # watchers from asyncio subprocesses with the SDK's process backend.
        async with await anyio.open_process([str(server), "serve", "--config", str(config)]) as process:
            with anyio.fail_after(15):
                initialize = {"jsonrpc":"2.0", "id":0, "method":"initialize", "params":{"protocolVersion":"2024-11-05", "capabilities":{}, "clientInfo":{"name":"raw-acceptance", "version":"1"}}}
                await process.stdin.send((canonical(initialize) + "\n").encode())
                reply = bytearray()
                while not reply.endswith(b"\n"):
                    reply.extend(await process.stdout.receive())
                    require(len(reply) <= 256 * 1024, "bounded initialize")
                initialized = json.loads(reply)
                require(initialized["result"]["protocolVersion"] == "2024-11-05", "tested protocol downgrade")
                await process.stdin.send(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n' + frame)
                await process.stdin.aclose()
                stdout = await read_all(process.stdout)
                stderr = await read_all(process.stderr)
                await process.wait()
                require(process.returncode != 0 and not stdout, "ambiguous raw frame refused before SDK")
                require(b"one" not in stderr and b"private::Number" not in stderr, "raw attack not logged")
    require(before == set((workspace / "tenants/local/outputs").iterdir()), "attacks created no output")


async def example_entrypoint(server, config, workspace):
    records = [{"id": f"record-{i}", "values": {"name": f"客户{i}<&>", "amount": {"type":"number", "value":"9007199254740993.005"}}} for i in range(3)]
    path = config.parent / "records.json"
    path.write_text(canonical(records))
    with anyio.fail_after(30):
        result = await anyio.run_process([sys.executable, str(ROOT / "examples/agent_mcp.py"), "--server", str(server), "--config", str(config), "--template", "contract.docx", "--records", str(path)], check=False)
    require(result.returncode == 0, "actual Agent example entrypoint")
    data = json.loads(result.stdout)
    require(len(data["results"]) == 3 and all(row["state"] == "succeeded" for row in data["results"]), "example artifacts")
    require("客户" not in result.stderr.decode() and "values" not in result.stderr.decode(), "no values in ordinary stderr")
    for row in data["results"]:
        require((workspace / "tenants/local/outputs" / row["artifact"]["id"]).is_file(), "entrypoint persisted output")
    return len(data["results"])


async def raw_exact_number(server, config, workspace):
    async with await anyio.open_process([str(server), "serve", "--config", str(config)]) as process:
        with anyio.fail_after(15):
            async def rpc(message, exact=False):
                text = canonical(message)
                if exact:
                    text = text.replace('"RAW_EXACT_DECIMAL"', "9007199254740993.005")
                await process.stdin.send((text + "\n").encode())
                data = bytearray()
                while not data.endswith(b"\n"):
                    data.extend(await process.stdout.receive())
                    require(len(data) <= 256 * 1024, "bounded raw response")
                result = json.loads(data)
                require(result.get("id") == message["id"] and "result" in result, "raw response correlation")
                return result["result"]
            await rpc({"jsonrpc":"2.0", "id":0, "method":"initialize", "params":{"protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"exact-raw", "version":"1"}}})
            await process.stdin.send(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
            result = await rpc({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":"lo_fill", "arguments":{"op":"fill", "template":"contract.docx", "values":{"name":"$serde_json::private::Number", "amount":{"type":"number", "value":"RAW_EXACT_DECIMAL"}}, "mode":"sync", "idempotency_key":"raw-exact"}}}, exact=True)
            content = result["structuredContent"]
            for sequence in range(2, 102):
                if "artifact" in content:
                    break
                await anyio.sleep(0.02)
                result = await rpc({"jsonrpc":"2.0", "id":sequence, "method":"tools/call", "params":{"name":"lo_job", "arguments":{"op":"result", "job_id":content["job_id"]}}})
                content = result["structuredContent"]
            require("artifact" in content, "raw numeric fill succeeded")
            artifact = artifact_metadata(content, "application/vnd.openxmlformats-officedocument.wordprocessingml.document")
            data = (workspace / "tenants/local/outputs" / artifact["id"]).read_bytes()
            require(hashlib.sha256(data).hexdigest() == artifact["sha256"], "raw output digest")
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                root = ET.fromstring(archive.read("word/document.xml"))
                visible = "".join(node.text or "" for node in root.iter("{http://schemas.openxmlformats.org/wordprocessingml/2006/main}t"))
                require(visible == "合同$serde_json::private::Number金额9,007,199,254,740,993.01", "SDK preserves numeric lexeme and allows harmless literal")
            await process.stdin.aclose()
            # The positive protocol session must also terminate normally.
            require(await process.wait() == 0, "raw positive process exit")


async def run(server):
    with tempfile.TemporaryDirectory(prefix="lomcp-mcp-e2e-") as temporary:
        base = Path(temporary).resolve()
        workspace, config = prepare(base)
        first = await workflow(server, workspace, config)
        # New service process, same persisted workspace, same client workflow.
        second = await workflow(server, workspace, config)
        cli_documents = await example_entrypoint(server, config, workspace)
        await raw_attacks(server, config, workspace)
        await raw_exact_number(server, config, workspace)
        with sqlite3.connect(workspace / "state/jobs.db") as database:
            require(database.execute("SELECT count(*) FROM jobs WHERE state='succeeded' AND operation='fill'").fetchone()[0] >= 3, "persisted engine results")
        print(canonical({"status":"passed", "scope":"real-stdio-native-agent-e2e", "runs":[first, second], "example_entrypoint_documents":cli_documents,"raw_attacks":2,"raw_exact_numeric_fill":True,
                         "firecracker_lo":False, "official_conformance":False}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    if not args.server.is_file():
        raise SystemExit("Build the real lomcp binary before running this gate")
    anyio.run(run, args.server.resolve())
