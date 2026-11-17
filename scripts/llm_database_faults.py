"""Actual MCP budget denial, sent cancellation and paid-request cache contention."""
import asyncio
import json
from pathlib import Path
import sqlite3
import tempfile

import anyio

from llm_suggestions_e2e import (
    ROOT, Client, DocumentAgent, Provider, StdioServerParameters,
    get_default_environment, require, template,
)


CASES = ("job_budget", "daily_budget", "cancel_sent", "concurrent_paid")


async def workflow(server, metadata, case):
    require(case in CASES, "reviewed LLM fault case")
    provider = Provider()
    if case in {"cancel_sent", "concurrent_paid"}:
        provider.release.clear()
    http = await asyncio.start_server(provider.handle, "127.0.0.1", 0)
    port = http.sockets[0].getsockname()[1]
    listener = asyncio.create_task(http.serve_forever())
    runs = ROOT / "test-runtime/llm-database-faults"
    runs.mkdir(parents=True, exist_ok=True, mode=0o700)
    try:
        with tempfile.TemporaryDirectory(dir=runs, prefix=case + "-") as temporary:
            base = Path(temporary).resolve()
            workspace = base / "workspace"
            inbox = workspace / "tenants/local/inbox"
            inbox.mkdir(parents=True, mode=0o700)
            for directory in (workspace, workspace / "tenants", workspace / "tenants/local", inbox):
                directory.chmod(0o700)
            source = inbox / "suggestion.docx"
            original = template()
            source.write_bytes(original)
            source.chmod(0o600)
            config = base / "config.toml"
            config.write_text(
                f'[workspace]\nroot={json.dumps(str(workspace))}\n[server]\nmax_concurrency=2\n'
                '[llm]\nenabled=true\nrequest_timeout_secs=20\nallow_assumed=false\n'
                f'max_job_tokens={1 if case == "job_budget" else 32768}\n'
                f'daily_token_budget={1 if case == "daily_budget" else 2000000}\n'
                '[llm.provider]\nprotocol="open_ai_chat"\n'
                f'endpoint="http://127.0.0.1:{port}/v1/chat/completions"\n'
                'model="local-acceptance"\napi_key_env="LOMCP_TEST_LLM_KEY"\n'
                'format="json_schema"\nopenai_token_field="max_completion_tokens"\n'
                'allow_loopback_http=true\ntimeout_secs=20\n')
            if metadata:
                metadata.configure(config)

            def scalar(sql, parameters=()):
                if metadata:
                    return metadata.scalar(sql, parameters)
                with sqlite3.connect(workspace / "state/jobs.db") as database:
                    return database.execute(sql, parameters).fetchone()[0]

            async def until(predicate, message):
                try:
                    with anyio.fail_after(8):
                        while not await anyio.to_thread.run_sync(predicate):
                            await anyio.sleep(0.02)
                except TimeoutError:
                    raise RuntimeError(message) from None

            async def terminal(agent, identifier):
                with anyio.fail_after(15):
                    while True:
                        result = await agent.call("lo_job", {"op": "status", "job_id": identifier})
                        if result["state"] in {"succeeded", "failed", "cancelled", "expired"}:
                            return result
                        await anyio.sleep(0.02)

            environment = get_default_environment()
            environment["LOMCP_TEST_LLM_KEY"] = "local-acceptance-key"
            params = StdioServerParameters(command=str(server), args=["serve", "--config", str(config)], env=environment)
            payload = {"op": "preview", "template": "suggestion.docx", "opt_in": True,
                       "tags": ["customer"], "hints": "private workflow hint; customer: Model Customer",
                       "mode": "async", "idempotency_key": "fault-preview-1"}
            async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
                agent = DocumentAgent(client, timeout=30)
                await agent.discover()
                if case in {"job_budget", "daily_budget"}:
                    _, result = await agent.submit("lo_fill", payload)
                    require(result["suggestion_preview"]["force_preview_only"] is True, "budget exhaustion is preview-only")
                    require(provider.calls == 0 and scalar("SELECT COUNT(*) FROM llm_calls") == 0,
                            "budget denial cannot send HTTP or reserve a paid call")
                    require(all(not row["automatic_eligible"] for row in result["suggestion_preview"]["suggestions"]),
                            "budget denial grants no automatic adoption")
                else:
                    admitted = await agent.call("lo_fill", payload)
                    identifier = admitted["job_id"]
                    with anyio.fail_after(8):
                        await provider.entered.wait()
                    require(provider.calls == 1 and provider.authenticated, "one actual authenticated HTTP request entered hold")
                    require(scalar("SELECT COUNT(*) FROM llm_calls WHERE state='sent' AND charged=reserved AND charged>0") == 1,
                            "paid request has durable sent reservation before response")
                    reserved = scalar("SELECT COALESCE(SUM(charged),0) FROM llm_calls")
                    if case == "cancel_sent":
                        await agent.call("lo_job", {"op": "cancel", "job_id": identifier})
                        require((await terminal(agent, identifier))["state"] == "cancelled", "sent preview cancellation is terminal")
                        await until(lambda: scalar("SELECT COUNT(*) FROM llm_calls WHERE state='unknown' AND charged=reserved") == 1,
                                    "cancelled paid request retains unknown charge")
                        require(scalar("SELECT COALESCE(SUM(charged),0) FROM llm_jobs") == reserved,
                                "cancelled job cannot refund uncertain HTTP cost")
                        require(scalar("SELECT COALESCE(SUM(charged),0) FROM llm_days") == reserved,
                                "cancelled request remains in shared daily budget")
                    else:
                        second = await agent.call("lo_fill", {**payload, "idempotency_key": "fault-preview-2"})
                        require(second["job_id"] != identifier, "cache contention uses two distinct jobs")
                        await anyio.sleep(0.2)
                        require(provider.calls == 1, "cache waiter cannot issue a second paid HTTP request")
                        provider.release.set()
                        for job in (identifier, second["job_id"]):
                            require((await terminal(agent, job))["state"] == "succeeded", "both concurrent preview jobs succeed")
                        require(provider.calls == 1, "completed cache wait still has one observed network request")
                        require(scalar("SELECT COUNT(*) FROM llm_calls WHERE state='settled' AND charged=10") == 1,
                                "concurrent jobs settle one authoritative charge")
                        require(scalar("SELECT COALESCE(SUM(charged),0) FROM llm_days") == 10,
                                "cache waiter does not duplicate daily cost")
                require(source.read_bytes() == original, "fault case never modifies the common template")
            # For cancellation keep the HTTP response withheld until the old
            # service has fully exited. A legitimate late usage receipt may
            # settle an unknown reservation; that is a separate valid path.
            provider.release.set()
            if case == "cancel_sent":
                async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
                    agent = DocumentAgent(client, timeout=30)
                    await agent.discover()
                    replay = await agent.call("lo_fill", payload)
                    require(replay["job_id"] == identifier, "cancelled request binding survives restart")
                    require((await terminal(agent, identifier))["state"] == "cancelled", "restart cannot replay cancelled paid HTTP")
                    require(provider.calls == 1 and scalar("SELECT COALESCE(SUM(charged),0) FROM llm_days") == reserved,
                            "restart preserves unknown cost without network replay")
            return {"case": case, "status": "passed", "local_provider_calls": provider.calls,
                    "template_immutable": True, "real_mcp": True}
    finally:
        provider.release.set()
        http.close()
        await http.wait_closed()
        listener.cancel()
        try:
            await listener
        except asyncio.CancelledError:
            pass
