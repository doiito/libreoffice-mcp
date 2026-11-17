#!/usr/bin/env python3
"""Agent workflow for durable lomcp preview -> reviewed generate over MCP."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys

import anyio
from mcp import Client
from mcp.client.stdio import StdioServerParameters, get_default_environment

from agent_mcp import AgentFailure, DocumentAgent, artifact_metadata, canonical, unique_object


def load_request(path):
    data = json.loads(Path(path).read_text(), object_pairs_hook=unique_object)
    required = {"template", "tags", "hints", "priorities", "confirmed_values"}
    if not isinstance(data, dict) or set(data) != required:
        raise AgentFailure("INVALID_SUGGESTION_REQUEST")
    if (not isinstance(data["template"], str) or not data["template"]
            or not isinstance(data["tags"], list) or not 1 <= len(data["tags"]) <= 500
            or len(set(data["tags"])) != len(data["tags"]) or "*" in data["tags"]
            or any(not isinstance(tag, str) or not 1 <= len(tag) <= 256 for tag in data["tags"])
            or not isinstance(data["hints"], str) or len(data["hints"].encode()) > 65536
            or not isinstance(data["priorities"], dict)
            or any(tag not in data["tags"] or value not in {"low", "normal", "high"}
                   for tag, value in data["priorities"].items())
            or not isinstance(data["confirmed_values"], dict)
            or any(tag not in data["tags"] or not isinstance(value, str)
                   or not 1 <= len(value.encode()) <= 32768
                   for tag, value in data["confirmed_values"].items())):
        raise AgentFailure("INVALID_SUGGESTION_REQUEST")
    return data


def select_values(preview, confirmed_values):
    rows = preview.get("suggestion_preview", {}).get("suggestions")
    if not isinstance(rows, list) or not rows:
        raise AgentFailure("INVALID_SUGGESTION_PREVIEW")
    values = {}
    review = []
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("tag"), str):
            raise AgentFailure("INVALID_SUGGESTION_PREVIEW")
        tag = row["tag"]
        value = row.get("value")
        if tag in values or value is not None and not isinstance(value, str):
            raise AgentFailure("INVALID_SUGGESTION_PREVIEW")
        confirmed = tag in confirmed_values
        if confirmed:
            values[tag] = confirmed_values[tag]
        elif row.get("automatic_eligible") is True and isinstance(value, str) and value:
            values[tag] = value
        else:
            raise AgentFailure("CONFIRMATION_REQUIRED")
        review.append({
            "tag": tag,
            "grade": row.get("grade"),
            "high_risk": row.get("high_risk") is True,
            "confirmation_required": row.get("confirmation_required") is True,
            "confirmed": confirmed,
        })
    return values, review


async def run_suggestions(agent, request):
    if agent.config.get("capabilities", {}).get("llm") is not True:
        raise AgentFailure("LLM_UNAVAILABLE")
    operations = agent.config.get("capabilities", {}).get("operations", {}).get("lo_fill", [])
    if not {"preview", "generate"} <= set(operations):
        raise AgentFailure("LLM_UNAVAILABLE")
    preview_payload = {
        "op": "preview", "template": request["template"], "opt_in": True,
        "tags": request["tags"], "hints": request["hints"],
        "priorities": request["priorities"], "mode": "async",
    }
    preview_payload["idempotency_key"] = "agent-llm-preview-" + hashlib.sha256(
        canonical(preview_payload).encode()).hexdigest()
    preview_job, preview = await agent.submit("lo_fill", preview_payload)
    values, review = select_values(preview, request["confirmed_values"])
    decision_mode = "confirmed" if request["confirmed_values"] else "automatic"
    generate_payload = {
        "op": "generate", "template": request["template"],
        "preview_job_id": preview_job, "decision_mode": decision_mode,
        "values": values, "mode": "async",
    }
    generate_payload["idempotency_key"] = "agent-llm-generate-" + hashlib.sha256(
        canonical(generate_payload).encode()).hexdigest()
    generation_job, generated = await agent.submit("lo_fill", generate_payload)
    return {
        "preview_job_id": preview_job,
        "generation_job_id": generation_job,
        "review": review,
        "artifact": artifact_metadata(
            generated, "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "summary": generated.get("summary"),
    }


async def main(args):
    request = load_request(args.request)
    child_env = get_default_environment()
    for name in args.inherit_env:
        if not re.fullmatch(r"[A-Z_][A-Z0-9_]{0,127}", name) or name not in os.environ:
            raise AgentFailure("MISSING_OPERATOR_SECRET")
        child_env[name] = os.environ[name]
    params = StdioServerParameters(
        command=str(args.server.resolve()),
        args=["serve", "--config", str(args.config.resolve())],
        env=child_env,
    )
    async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
        agent = DocumentAgent(client, timeout=args.timeout)
        await agent.discover()
        result = await run_suggestions(agent, request)
        print(canonical(result))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", required=True, type=Path)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--request", required=True, type=Path)
    parser.add_argument("--inherit-env", action="append", default=[], metavar="NAME",
                        help="pass this named operator secret to the stdio service; never pass a value")
    parser.add_argument("--timeout", type=int, default=300)
    try:
        anyio.run(main, parser.parse_args(), backend="asyncio")
    except AgentFailure as error:
        print(canonical({"code": str(error)}), file=sys.stderr)
        raise SystemExit(1)
