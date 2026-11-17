#!/usr/bin/env python3
"""Real MCP durable LLM preview/confirmation using an observed local HTTP provider."""
import argparse
import asyncio
import hashlib
import io
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

import anyio

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "examples"))
from agent_mcp import AgentFailure, DocumentAgent, result_object  # noqa: E402
from agent_llm_suggestions import run_suggestions  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters, get_default_environment  # noqa: E402
from mcp.shared.exceptions import MCPError  # noqa: E402
from word_samples_e2e import download  # noqa: E402


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def template():
    output = io.BytesIO()
    w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_STORED) as archive:
        def entry(name, content):
            archive.writestr(zipfile.ZipInfo(name, date_time=(2000, 1, 1, 0, 0, 0)), content)
        entry("[Content_Types].xml", '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
        entry("_rels/.rels", '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
        entry("word/document.xml", f'<w:document xmlns:w="{w}"><w:body><w:p><w:r><w:t>Customer: {{{{customer}}}}</w:t></w:r></w:p><w:p><w:r><w:t>Amount: {{{{amount}}}}</w:t></w:r></w:p><w:sectPr/></w:body></w:document>')
        entry("customXml/readonly.xml", '<preserve exact="yes">{{customer}}</preserve>')
    return output.getvalue()


class Provider:
    def __init__(self):
        self.calls = 0
        self.private_hint_seen = False
        self.authenticated = False
        self.entered = asyncio.Event()
        self.release = asyncio.Event()
        self.release.set()

    async def handle(self, reader, writer):
        try:
            header = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
            lines = header.decode("ascii").split("\r\n")
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    name, value = line.split(":", 1)
                    headers[name.lower()] = value.strip()
            length = int(headers.get("content-length", "-1"))
            require(0 <= length <= 128 * 1024, "bounded provider request")
            body = await asyncio.wait_for(reader.readexactly(length), 5)
            request = json.loads(body)
            self.authenticated = headers.get("authorization") == "Bearer local-acceptance-key"
            require(self.authenticated, "operator secret header")
            user = json.loads(request["messages"][1]["content"])
            self.private_hint_seen = "private workflow hint" in user.get("hints", "")
            tags = [row["tag"] for row in user["tags"]]
            values = {tag: {"customer": "Model Customer", "amount": "100 USD"}[tag] for tag in tags}
            evidence = {tag: f"{tag}: {values[tag]}" for tag in tags}
            content = json.dumps({"values": values, "evidence": evidence, "uncertain": []}, separators=(",", ":"))
            response = json.dumps({
                "choices": [{"message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 5, "total_tokens": 10},
            }, separators=(",", ":")).encode()
            self.calls += 1
            self.entered.set()
            await self.release.wait()
            writer.write(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: "
                         + str(len(response)).encode() + b"\r\nConnection: close\r\n\r\n" + response)
            await writer.drain()
        except (ConnectionResetError, BrokenPipeError):
            pass
        finally:
            writer.close()
            try:
                await writer.wait_closed()
            except (ConnectionResetError, BrokenPipeError):
                pass


def visible(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        root = ET.fromstring(archive.read("word/document.xml"))
        return "".join(node.text or "" for node in root.iter("{http://schemas.openxmlformats.org/wordprocessingml/2006/main}t"))


async def workflow(server_path, metadata=None):
    provider = Provider()
    http = await asyncio.start_server(provider.handle, "127.0.0.1", 0)
    port = http.sockets[0].getsockname()[1]
    task = asyncio.create_task(http.serve_forever())
    old_key = os.environ.get("LOMCP_TEST_LLM_KEY")
    os.environ["LOMCP_TEST_LLM_KEY"] = "local-acceptance-key"
    try:
        runs = ROOT / "test-runtime/llm-suggestion-runs"
        runs.mkdir(parents=True, exist_ok=True, mode=0o700)
        with tempfile.TemporaryDirectory(dir=runs, prefix="mcp-") as temporary:
            base = Path(temporary).resolve()
            workspace = base / "workspace"
            inbox = workspace / "tenants/local/inbox"
            inbox.mkdir(parents=True, mode=0o700)
            for directory in (workspace, workspace / "tenants", workspace / "tenants/local", inbox):
                directory.chmod(0o700)
            source = template()
            source_path = inbox / "suggestion.docx"
            source_path.write_bytes(source)
            source_path.chmod(0o600)
            config = base / "config.toml"
            config.write_text(
                f'[workspace]\nroot = {json.dumps(str(workspace))}\n'
                '[server]\nmax_concurrency = 2\nsync_fast_path_ms = 50\n'
                '[llm]\nenabled = true\nrequest_timeout_secs = 20\nallow_assumed = false\n'
                '[llm.provider]\nprotocol = "open_ai_chat"\n'
                f'endpoint = "http://127.0.0.1:{port}/v1/chat/completions"\n'
                'model = "local-acceptance"\napi_key_env = "LOMCP_TEST_LLM_KEY"\n'
                'format = "json_schema"\nopenai_token_field = "max_completion_tokens"\n'
                'allow_loopback_http = true\ntimeout_secs = 20\n'
            )
            if metadata is not None:
                metadata.configure(config)

            def scalar(sql, parameters=()):
                if metadata is not None:
                    return metadata.scalar(sql, parameters)
                with sqlite3.connect(workspace / "state/jobs.db") as database:
                    return database.execute(sql, parameters).fetchone()[0]
            child_env = get_default_environment()
            child_env["LOMCP_TEST_LLM_KEY"] = "local-acceptance-key"
            params = StdioServerParameters(command=str(server_path), args=["serve", "--config", str(config)], env=child_env)
            async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
                agent = DocumentAgent(client, timeout=30)
                await agent.discover()
                require(agent.config["capabilities"]["llm"] is True, "LLM capability enabled")
                require(agent.config["capabilities"]["operations"]["lo_fill"] == ["fill", "preview", "generate"], "dynamic LLM operations")
                config_text = json.dumps(agent.config)
                require(str(port) not in config_text and "LOMCP_TEST_LLM_KEY" not in config_text and "local-acceptance" not in config_text, "provider config remains private")

                example_request = {
                    "template": "suggestion.docx",
                    "tags": ["customer", "amount"],
                    "hints": "private workflow hint; customer: Model Customer; amount: 100 USD",
                    "priorities": {"customer": "high", "amount": "normal"},
                    "confirmed_values": {"customer": "User Customer", "amount": "100 USD"},
                }
                example = await run_suggestions(agent, example_request)
                preview_job = example["preview_job_id"]
                confirmed_job = example["generation_job_id"]
                preview = await agent.call("lo_job", {"op": "result", "job_id": preview_job})
                suggestions = {row["tag"]: row for row in preview["suggestion_preview"]["suggestions"]}
                require(set(suggestions) == {"customer", "amount"}, "exact whitelisted suggestions")
                require(suggestions["customer"]["automatic_eligible"] is True, "low-risk verified binding automatic")
                require(suggestions["amount"]["high_risk"] is True and suggestions["amount"]["confirmation_required"] is True, "high-risk confirmation")
                replay = await run_suggestions(agent, example_request)
                require(replay["preview_job_id"] == preview_job and replay["generation_job_id"] == confirmed_job and provider.calls == 1, "Agent example durable idempotent replay")

                confirmed = await agent.call("lo_job", {"op": "result", "job_id": confirmed_job})
                confirmed_bytes = await download(client, confirmed)
                require(visible(confirmed_bytes) == "Customer: User CustomerAmount: 100 USD", "Agent example confirmed LLM and user override")

                automatic_job, automatic = await agent.submit("lo_fill", {
                    "op": "generate", "template": "suggestion.docx", "preview_job_id": preview_job,
                    "decision_mode": "automatic", "values": {"customer": "Model Customer"},
                    "mode": "async", "idempotency_key": "llm-auto-1",
                })
                automatic_bytes = await download(client, automatic)
                require(visible(automatic_bytes) == "Customer: Model CustomerAmount: {{amount}}", "automatic fills only eligible selection")

                try:
                    await agent.call("lo_fill", {
                        "op": "generate", "template": "suggestion.docx", "preview_job_id": preview_job,
                        "decision_mode": "automatic", "values": {"amount": "100 USD"},
                        "mode": "async", "idempotency_key": "llm-auto-high-risk",
                    })
                except AgentFailure as error:
                    require(str(error) == "SUGGESTION_CONFLICT", "automatic high-risk rejection")
                else:
                    raise RuntimeError("automatic high-risk suggestion accepted")

                require(source_path.read_bytes() == source and digest(source_path.read_bytes()) == digest(source), "shared template immutable")
                require(automatic["artifact"]["sha256"] != confirmed["artifact"]["sha256"], "independent generated outputs")

                require(scalar("SELECT state FROM llm_private_fill_authorizations WHERE job_id=?", (automatic_job,)) == "consumed", "automatic authorization consumed atomically")
                require(scalar("SELECT state FROM llm_private_fill_authorizations WHERE job_id=?", (confirmed_job,)) == "consumed", "confirmed authorization consumed atomically")
                require(scalar("SELECT count(*) FROM llm_private_blobs WHERE origin_job_id=? AND state='recorded'", (preview_job,)) == 1, "observed private receipt persisted")
                require(scalar("SELECT count(*) FROM audit WHERE payload LIKE '%private workflow hint%'") == 0, "private hint absent from public audit")
                require(scalar("SELECT count(*) FROM llm_calls WHERE state='settled' AND charged=10 AND input_tokens=5 AND output_tokens=5") == 1, "observed provider usage settled exactly once")
                require(scalar("SELECT COALESCE(SUM(charged),0) FROM llm_jobs") == 10, "job budget retains exact observed charge")
                require(scalar("SELECT COALESCE(SUM(charged),0) FROM llm_days") == 10, "daily budget retains exact observed charge")
                before = scalar("SELECT count(*) FROM jobs")
                try:
                    response = await client.call_tool("lo_fill", {
                        "op": "preview", "template": "suggestion.docx", "opt_in": False,
                        "tags": ["customer"], "mode": "async",
                    })
                    result_object(response)
                except (AgentFailure, MCPError):
                    pass
                else:
                    raise RuntimeError("preview without explicit opt-in accepted")
                require(scalar("SELECT count(*) FROM jobs") == before, "invalid opt-in creates no job")
                require(provider.private_hint_seen and provider.authenticated and provider.calls == 1, "observed provider boundary")
            async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
                agent = DocumentAgent(client, timeout=30)
                await agent.discover()
                replay = await run_suggestions(agent, example_request)
                require(replay["preview_job_id"] == preview_job and replay["generation_job_id"] == confirmed_job,
                        "preview and consumed generation authorization replay after process restart")
                cached_job, cached = await agent.submit("lo_fill", {
                    "op": "preview", "template": "suggestion.docx", "opt_in": True,
                    "tags": example_request["tags"], "hints": example_request["hints"],
                    "priorities": example_request["priorities"], "mode": "async",
                    "idempotency_key": "distinct-preview-after-restart",
                })
                require(cached_job != preview_job, "cache validation uses a distinct durable job")
                cached_values = {row["tag"]: row["value"] for row in cached["suggestion_preview"]["suggestions"]}
                require(cached_values == {"customer": "Model Customer", "amount": "100 USD"},
                        "restarted cache retains verified candidate values")
                require(provider.calls == 1, "restart and distinct cache job never replay paid HTTP")
                require(scalar("SELECT count(*) FROM llm_private_refs WHERE job_id=?", (cached_job,)) > 0,
                        "new cache consumer holds a durable private reference")
                require(scalar("SELECT COALESCE(SUM(charged),0) FROM llm_days") == 10,
                        "restarted replay/cache preserves the original daily charge")
                require(source_path.read_bytes() == source, "restarted cache workflow preserves common template")
            return {
                "preview_job": preview_job,
                "automatic_job": automatic_job,
                "confirmed_job": confirmed_job,
                "provider_calls": provider.calls,
                "template_sha256": digest(source),
            }
    finally:
        if old_key is None:
            os.environ.pop("LOMCP_TEST_LLM_KEY", None)
        else:
            os.environ["LOMCP_TEST_LLM_KEY"] = old_key
        http.close()
        await http.wait_closed()
        task.cancel()
        try:
            await task
        except asyncio.CancelledError:
            pass


async def run(args):
    report = ROOT / "test-results/llm-suggestions-mcp/local.json"
    report.parent.mkdir(parents=True, exist_ok=True)
    evidence = {"schema_version": 1, "status": "running", "server_sha256": digest(args.server.read_bytes())}
    report.write_text(json.dumps(evidence) + "\n")
    result = await workflow(args.server)
    evidence.update(status="passed", scope="real MCP durable preview/generate with local observed provider",
                    paid_provider_calls=0, local_provider_calls=result.pop("provider_calls"),
                    private_audit=True, high_risk_confirmation=True, automatic_policy=True,
                    template_immutable=True, **result)
    report.write_text(json.dumps(evidence, ensure_ascii=False, indent=2) + "\n")
    print("durable LLM preview, confirmation, provenance and immutable-template MCP workflow: passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    anyio.run(run, args, backend="asyncio")
