#!/usr/bin/env python3
"""Agent-side orchestration through the official MCP client, no model charges.

Requires Python 3.11 and agent-requirements.txt. The service must implement B4's
real MCP interface: this does not replace it with direct engine calls or mocks.
"""
import argparse
import asyncio
import anyio
from decimal import Decimal
import hashlib
import json
from pathlib import Path
import re
import sys
import time

from jsonschema import Draft202012Validator
from mcp import Client
from mcp.client.stdio import StdioServerParameters

MAX_RESULT_BYTES = 256 * 1024
MAX_INPUT_BYTES = 8 * 1024 * 1024
TERMINAL = {"succeeded", "failed", "cancelled", "expired"}


class AgentFailure(RuntimeError):
    """A safe stable code and optional recovery ID, never document text."""
    def __init__(self, code, job_id=None):
        super().__init__(code)
        self.job_id = job_id


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise AgentFailure("DUPLICATE_JSON_KEY")
        result[key] = value
    return result


def json_load(text):
    # Decimal spelling becomes an exact decimal string accepted by Number.
    try:
        return json.loads(text, object_pairs_hook=unique_object, parse_float=str,
                          parse_constant=lambda _: (_ for _ in ()).throw(AgentFailure("INVALID_JSON_NUMBER")))
    except (ValueError, UnicodeError) as error:
        raise AgentFailure("INVALID_JSON") from error


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False)


def result_object(result):
    data = result.structured_content
    if data is None:
        text = "".join(item.text for item in result.content if getattr(item, "type", None) == "text")
        if len(text.encode()) > MAX_RESULT_BYTES:
            raise AgentFailure("RESULT_LIMIT")
        data = json_load(text)
    if not isinstance(data, dict) or len(canonical(data).encode()) > MAX_RESULT_BYTES:
        raise AgentFailure("INVALID_RESULT")
    if result.is_error:
        code = data.get("code", "TOOL_FAILED")
        raise AgentFailure(code if isinstance(code, str) and re.fullmatch(r"[A-Z0-9_]{1,64}", code) else "TOOL_FAILED")
    return data


def artifact_metadata(result, expected_mime):
    artifact = result.get("artifact")
    if (not isinstance(artifact, dict) or not isinstance(artifact.get("id"), str)
            or not re.fullmatch(r"out_[0-7][0-9A-HJKMNP-TV-Z]{25}", artifact["id"])
            or not isinstance(artifact.get("sha256"), str)
            or not re.fullmatch(r"[0-9a-f]{64}", artifact["sha256"])
            or not isinstance(artifact.get("size_bytes"), int) or isinstance(artifact.get("size_bytes"), bool)
            or artifact["size_bytes"] <= 0 or artifact.get("media_type") != expected_mime):
        raise AgentFailure("INVALID_ARTIFACT_METADATA")
    return {key: artifact[key] for key in ("id", "sha256", "size_bytes", "media_type")}


def fill_summary(result):
    summary = result.get("summary")
    if not isinstance(summary, dict) or any(not isinstance(summary.get(key), int) or isinstance(summary.get(key), bool)
            or not 0 <= summary[key] <= 10000 for key in ("filled_count", "unfilled_count", "defect_count")):
        raise AgentFailure("INVALID_FILL_SUMMARY")
    if summary["defect_count"]:
        raise AgentFailure("OUTPUT_DEFECTS")
    result = {key: summary[key] for key in ("filled_count", "unfilled_count", "defect_count")}
    for key in ("block_count", "block_iterations", "removed_bookmarks", "reassigned_ids", "image_count", "image_media_parts"):
        if key in summary:
            if type(summary[key]) is not int or not 0 <= summary[key] <= 10000000:
                raise AgentFailure("INVALID_FILL_SUMMARY")
            result[key] = summary[key]
    return result


def reject_remote_schema_refs(value):
    if isinstance(value, dict):
        for key, child in value.items():
            if key in {"$ref", "$dynamicRef", "$recursiveRef"} and (not isinstance(child, str) or not child.startswith("#")):
                raise AgentFailure("REMOTE_SCHEMA_REFERENCE")
            reject_remote_schema_refs(child)
    elif isinstance(value, list):
        for child in value:
            reject_remote_schema_refs(child)


class DocumentAgent:
    def __init__(self, client, timeout=300):
        self.client = client
        self.timeout = timeout
        self.schemas = {}
        self.config = {}

    async def discover(self):
        cursor = None
        visited = set()
        for _ in range(100):
            page = await self.client.list_tools(cursor=cursor)
            for tool in page.tools:
                if tool.name in self.schemas:
                    raise AgentFailure("DUPLICATE_TOOL")
                reject_remote_schema_refs(tool.input_schema)
                Draft202012Validator.check_schema(tool.input_schema)
                self.schemas[tool.name] = Draft202012Validator(tool.input_schema)
            cursor = page.next_cursor
            if not cursor:
                break
            if cursor in visited:
                raise AgentFailure("PAGINATION_LOOP")
            visited.add(cursor)
        else:
            raise AgentFailure("PAGINATION_LIMIT")
        if not {"lo_template", "lo_fill", "lo_job"} <= self.schemas.keys():
            raise AgentFailure("REQUIRED_CAPABILITY_UNAVAILABLE")
        resource = await self.client.read_resource("lomcp://config")
        text = "".join(item.text for item in resource.contents if getattr(item, "text", None) is not None)
        if len(text.encode()) > MAX_RESULT_BYTES:
            raise AgentFailure("RESULT_LIMIT")
        self.config = json_load(text)
        if not isinstance(self.config, dict):
            raise AgentFailure("INVALID_CONFIG_RESOURCE")

    async def call(self, name, arguments):
        if name not in self.schemas:
            raise AgentFailure("CAPABILITY_UNAVAILABLE")
        # Fail before spending a server operation if the example has drifted
        # from the live tool's discriminated operation schema.
        if not self.schemas[name].is_valid(arguments):
            raise AgentFailure("CLIENT_CONTRACT_MISMATCH")
        try:
            result = await self.client.call_tool(name, arguments, read_timeout_seconds=min(self.timeout, 30))
        except Exception as error:
            raise AgentFailure("MCP_TRANSPORT_ERROR") from error
        return result_object(result)

    async def wait_job(self, job_id):
        deadline = time.monotonic() + self.timeout
        delay = 0.1
        while time.monotonic() < deadline:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            try:
                status = await asyncio.wait_for(self.call("lo_job", {"op": "status", "job_id": job_id}), remaining)
            except asyncio.TimeoutError:
                break
            state = status.get("state")
            if state in TERMINAL:
                if state != "succeeded":
                    code=status.get("error_code")
                    if state=="failed" and isinstance(code,str) and re.fullmatch(r"[A-Z0-9_]{1,64}",code):
                        raise AgentFailure(code)
                    raise AgentFailure("JOB_" + state.upper())
                return await self.call("lo_job", {"op": "result", "job_id": job_id})
            if state not in {"queued", "running"}:
                raise AgentFailure("INVALID_JOB_STATE")
            await asyncio.sleep(delay)
            delay = min(2, delay * 1.5)
        # The same stable job remains the fact source after this timeout. Never
        # resubmit with a new idempotency key and assume the first run vanished.
        await self.call("lo_job", {"op": "cancel", "job_id": job_id})
        raise AgentFailure("JOB_TIMEOUT_CANCEL_REQUESTED")

    async def submit(self, tool, arguments):
        result = await self.call(tool, arguments)
        job_id = result.get("job_id")
        if not isinstance(job_id, str) or not job_id.startswith("job_"):
            raise AgentFailure("MISSING_DURABLE_JOB")
        try:
            return job_id, await self.wait_job(job_id)
        except AgentFailure as error:
            error.job_id = job_id
            raise
        except asyncio.CancelledError:
            # Caller cancellation is propagated to its own job only. The
            # provider/scheduler retains the slot until VM cleanup is confirmed.
            try:
                await asyncio.wait_for(asyncio.shield(self.call("lo_job", {"op": "cancel", "job_id": job_id})), 5)
            finally:
                raise

    async def batch(self, template, records, pdf=False):
        if pdf and (self.config.get("sandbox_backend") != "firecracker-linux"
                    or not self.config.get("capabilities", {}).get("sandbox_document_io", False)
                    or "lo_convert" not in self.schemas):
            raise AgentFailure("LO_UNAVAILABLE")
        analysis = await self.call("lo_template", {"op": "analyze", "template": template})
        if "job_id" in analysis and "template_sha256" not in analysis:
            analysis = (await self.wait_job(analysis["job_id"])).get("analysis", {})
        if analysis.get("defects"):
            raise AgentFailure("UNSUPPORTED_TEMPLATE")
        binding = {field: analysis.get(field) for field in ["template_sha256", "engine_revision", "policy_revision"]}
        if any(not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{64}", value) for value in binding.values()):
            raise AgentFailure("MISSING_VERSION_BINDING")
        window = self.config.get("native_concurrency")
        if not isinstance(window, int) or isinstance(window, bool) or not 1 <= window <= 256:
            raise AgentFailure("INVALID_CONCURRENCY_CONFIG")
        semaphore = asyncio.Semaphore(window)

        async def fill(record):
            async with semaphore:
                payload = {"op": "fill", "template": binding["template_sha256"], "values": record["values"],
                           "options": {"dry_run": False}, "mode": "async"}
                identity = canonical({"record": record["id"], "binding": binding, "payload": payload})
                payload["idempotency_key"] = "agent-fill-" + hashlib.sha256(identity.encode()).hexdigest()
                try:
                    job, result = await self.submit("lo_fill", payload)
                    return {"record_id": record["id"], "state": "succeeded", "job_id": job,
                            "artifact": artifact_metadata(result, "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
                            "summary": fill_summary(result)}
                except AgentFailure as error:
                    return {"record_id": record["id"], "state": "failed", "code": str(error),
                            "job_id": error.job_id, "idempotency_key": payload["idempotency_key"]}

        outputs = await asyncio.gather(*(fill(record) for record in records))
        if not pdf:
            return outputs
        workers = self.config.get("lo_workers")
        if not isinstance(workers, int) or isinstance(workers, bool) or not 1 <= workers <= 64:
            raise AgentFailure("INVALID_LO_CONCURRENCY_CONFIG")
        convert_window = asyncio.Semaphore(workers)

        async def convert(output):
            if output["state"] != "succeeded":
                return output
            async with convert_window:
                artifact = output.get("artifact")
                if not isinstance(artifact, dict) or not isinstance(artifact.get("id"), str):
                    return {**output, "state": "failed", "code": "MISSING_ARTIFACT"}
                payload = {"input": artifact["id"], "format": "pdf", "mode": "async"}
                payload["idempotency_key"] = "agent-pdf-" + hashlib.sha256(canonical({"binding": binding, "payload": payload}).encode()).hexdigest()
                try:
                    job, result = await self.submit("lo_convert", payload)
                    return {**output, "conversion_job_id": job, "pdf": artifact_metadata(result, "application/pdf")}
                except AgentFailure as error:
                    return {**output, "state": "failed", "code": str(error), "conversion_job_id": error.job_id,
                            "conversion_idempotency_key": payload["idempotency_key"]}

        return await asyncio.gather(*(convert(output) for output in outputs))


def load_records(path):
    with Path(path).open("rb") as stream:
        data = stream.read(MAX_INPUT_BYTES + 1)
    if len(data) > MAX_INPUT_BYTES:
        raise AgentFailure("VALUES_LIMIT")
    try:
        records = json.loads(data.decode("utf-8"), object_pairs_hook=unique_object, parse_float=Decimal,
                             parse_constant=lambda _: (_ for _ in ()).throw(AgentFailure("INVALID_JSON_NUMBER")))
    except (ValueError, UnicodeError) as error:
        raise AgentFailure("INVALID_JSON") from error
    if not isinstance(records, list) or not 1 <= len(records) <= 1000:
        raise AgentFailure("INVALID_BATCH")
    seen = set()
    for record in records:
        if not isinstance(record, dict) or set(record) != {"id", "values"} or not isinstance(record["values"], dict):
            raise AgentFailure("INVALID_RECORD")
        identity = record["id"]
        if not isinstance(identity, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", identity) or identity in seen:
            raise AgentFailure("INVALID_RECORD_ID")
        seen.add(identity)
        normalize_values(record["values"])
        try:
            canonical(record["values"])
        except (ValueError, TypeError) as error:
            raise AgentFailure("INVALID_VALUE_SCHEMA") from error
    return records


def normalize_values(values, depth=0):
    """Keep exact numeric lexemes in nested row frames, before canonical keys."""
    for value in values.values():
        if isinstance(value, Decimal):
            raise AgentFailure("UNTYPED_DECIMAL_VALUE")
        if isinstance(value, dict):
            if value.get("type") == "number" and isinstance(value.get("value"), Decimal):
                value["value"] = str(value["value"])
            if value.get("type") == "rows":
                rows = value.get("value")
                if depth >= 2 or not isinstance(rows, list) or len(rows) > 10000 or any(not isinstance(row, dict) for row in rows):
                    raise AgentFailure("INVALID_VALUE_SCHEMA")
                for row in rows:
                    normalize_values(row, depth+1)


async def main(args):
    if not 1 <= args.timeout <= 1800:
        raise AgentFailure("INVALID_TIMEOUT")
    records = load_records(args.records)
    # StdioServerParameters is an argv API. No shell interpolates file names or
    # document values, and one server/client connection serves the whole batch.
    server = StdioServerParameters(command=str(args.server.resolve()), args=["serve", "--config", str(args.config.resolve())])
    async with Client(server, mode="legacy", read_timeout_seconds=75) as client:
        agent = DocumentAgent(client, args.timeout)
        await agent.discover()
        results = await agent.batch(args.template, records, args.pdf)
        print(canonical({"protocol_version": client.protocol_version, "results": results}))
        return 0 if all(item["state"] == "succeeded" for item in results) else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", required=True, type=Path)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--template", required=True)
    parser.add_argument("--records", required=True, type=Path)
    parser.add_argument("--pdf", action="store_true")
    parser.add_argument("--timeout", type=int, default=300)
    try:
        raise SystemExit(anyio.run(main, parser.parse_args(), backend="asyncio"))
    except AgentFailure as error:
        print(canonical({"code": str(error)}), file=sys.stderr)
        raise SystemExit(1)
    except Exception:
        print(canonical({"code": "MCP_TRANSPORT_OR_CONTRACT_ERROR"}), file=sys.stderr)
        raise SystemExit(1)
