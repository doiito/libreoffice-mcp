#!/usr/bin/env python3
"""Exercise the real stdio server with a pinned independent MCP Inspector.

This is an interoperability smoke gate, not the official HTTP conformance
suite. It never enables an unavailable LibreOffice capability.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools/mcp-inspector"
NODE = TOOLS / "node_modules/node/bin/node"
INSPECTOR = TOOLS / "node_modules/@modelcontextprotocol/inspector/clients/launcher/build/index.js"
LOCK = TOOLS / "package-lock.json"
EXPECTED_TOOLS = {"lo_template", "lo_fill", "lo_convert", "lo_document", "lo_spreadsheet",
                  "lo_presentation", "lo_pdf", "lo_job"}
EXPECTED_PROMPTS = {"lomcp_doc_from_template", "lomcp_batch_fill_review"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def need(condition, message):
    if not condition:
        raise ValueError(message)


def pinned_tools():
    lock = json.loads(LOCK.read_text())
    declared = lock["packages"][""]["devDependencies"]
    need(declared == {"@modelcontextprotocol/inspector": "2.5.0", "node": "22.19.0"},
         "independent client toolchain is not pinned")
    inspector = json.loads((TOOLS / "node_modules/@modelcontextprotocol/inspector/package.json").read_text())
    need(inspector["version"] == declared["@modelcontextprotocol/inspector"],
         "installed Inspector differs from lock")
    version = subprocess.run([str(NODE), "--version"], capture_output=True, text=True,
                             timeout=10, check=True).stdout.strip()
    need(version == "v" + declared["node"], "installed Node differs from lock")
    return version, inspector["version"]


def workspace(base):
    root = base / "workspace"
    for directory in (root, root / "tenants", root / "tenants/local",
                      root / "tenants/local/inbox"):
        directory.mkdir(mode=0o700)
    config = base / "config.toml"
    config.write_text("[workspace]\nroot = " + json.dumps(str(root)) +
                      "\n[server]\nmax_concurrency = 2\n")
    config.chmod(0o600)
    return config


def invoke(server, config, home, method, *arguments):
    command = [str(NODE), str(INSPECTOR), "--cli", str(server), "serve", "--config",
               str(config), "--", "--method", method, "--format", "json",
               "--connect-timeout", "15000", *arguments]
    environment = {"PATH": str(NODE.parent) + ":/usr/bin:/bin", "HOME": str(home),
                   "LANG": "C.UTF-8", "NO_COLOR": "1", "MCP_AUTO_OPEN_ENABLED": "false"}
    result = subprocess.run(command, cwd=ROOT, env=environment, capture_output=True,
                            text=True, timeout=45, check=False)
    need(result.returncode == 0, method + " Inspector request failed")
    need(len(result.stdout) <= 2 * 1024 * 1024 and not result.stderr.strip(),
         method + " emitted diagnostics or exceeded the bounded response")
    response = json.loads(result.stdout)
    need(set(response) == {"result"} and isinstance(response["result"], dict),
         method + " returned an invalid Inspector envelope")
    return response["result"]


def exercise(server, config, home):
    init = invoke(server, config, home, "initialize")
    need(init["protocolVersion"] == "2025-11-25" and
         init["serverInfo"]["name"] == "lomcp" and
         {"tools", "resources", "prompts"} <= set(init["capabilities"]),
         "Inspector did not negotiate the expected stdio service")
    listed = invoke(server, config, home, "tools/list", "--strict")
    names = {row["name"] for row in listed["tools"]}
    need(names == EXPECTED_TOOLS and len(listed["tools"]) == len(EXPECTED_TOOLS),
         "Inspector tool set or strict schema check failed")
    resources = invoke(server, config, home, "resources/list")
    need({row["uri"] for row in resources["resources"]} ==
         {"lomcp://config", "lomcp://templates", "lomcp://diagnostics/io"},
         "Inspector resource list changed")
    templates = invoke(server, config, home, "resources/templates/list")
    need(any("/documents/{job_id}/text" in row["uriTemplate"]
             for row in templates["resourceTemplates"]),
         "Inspector did not receive document resource templates")
    content = invoke(server, config, home, "resources/read", "--uri", "lomcp://config")
    need(len(content["contents"]) == 1 and
         content["contents"][0]["uri"] == "lomcp://config", "config resource identity")
    public = json.loads(content["contents"][0]["text"])
    need(public["capabilities"]["native_fill"] is True and
         public["capabilities"]["sandbox_document_io"] is False and
         public["capabilities"]["lo_convert"] is False,
         "Inspector observed a false office capability")
    prompts = invoke(server, config, home, "prompts/list")
    need({row["name"] for row in prompts["prompts"]} == EXPECTED_PROMPTS,
         "Inspector prompt list changed")
    prompt = invoke(server, config, home, "prompts/get", "--prompt-name",
                    "lomcp_doc_from_template")
    need(len(prompt["messages"]) == 1 and
         prompt["messages"][0]["content"]["type"] == "text" and
         "idempotency" in prompt["messages"][0]["content"]["text"],
         "Inspector prompt content missing")
    called = invoke(server, config, home, "tools/call", "--tool-name", "lo_template",
                    "--tool-arg", "op=list")
    need(called["isError"] is False and
         called["structuredContent"] == {"next_cursor": None, "templates": []},
         "Inspector tool call returned an unexpected result")
    return {"protocol_version": init["protocolVersion"], "tools": len(names),
            "resources": len(resources["resources"]),
            "resource_templates": len(templates["resourceTemplates"]),
            "prompts": len(prompts["prompts"]), "strict_schema_warnings": 0,
            "independent_tool_call": True, "office_capability_falsely_advertised": False}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    stage = "toolchain"
    report = {"schema_version": 1, "status": "running", "scope": "independent Inspector stdio smoke",
              "official_http_conformance": False,
              "started_at": datetime.now(timezone.utc).isoformat()}
    try:
        server = args.server.resolve(strict=True)
        need(server.is_file(), "service binary missing")
        report["server_sha256"] = digest(server.read_bytes())
        report["node_version"], report["inspector_version"] = pinned_tools()
        report["package_lock_sha256"] = digest(LOCK.read_bytes())
        report["test_script_sha256"] = digest(Path(__file__).read_bytes())
        report["source_sha256"] = digest((ROOT / "crates/mcp-server/src/schema.rs").read_bytes())
        root = ROOT / "test-runtime/mcp-inspector-runs"
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        with tempfile.TemporaryDirectory(prefix="inspector-", dir=root) as directory:
            home = Path(directory)
            config = workspace(home)
            stage = "stdio"
            report["checks"] = exercise(server, config, home)
        need(digest(server.read_bytes()) == report["server_sha256"] and
             digest(LOCK.read_bytes()) == report["package_lock_sha256"] and
             digest(Path(__file__).read_bytes()) == report["test_script_sha256"] and
             digest((ROOT / "crates/mcp-server/src/schema.rs").read_bytes()) == report["source_sha256"],
             "service or toolchain changed during Inspector check")
        report["status"] = "passed"
    except Exception as error:
        report.update(status="failed", failed_stage=stage, error_type=type(error).__name__,
                      error=str(error)[:240], error_sha256=digest(str(error).encode()))
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = (json.dumps(report, ensure_ascii=False, indent=2) + "\n").encode()
    destination = ROOT / "test-results/mcp-inspector"
    destination.mkdir(parents=True, exist_ok=True)
    (destination / "result.json").write_bytes(encoded)
    content_hash = digest(encoded)
    (destination / (content_hash + ".json")).write_bytes(encoded)
    print("independent MCP Inspector stdio: " + report["status"] +
          "; test-results/mcp-inspector/" + content_hash + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
