#!/usr/bin/env python3
"""Check source-derived sandbox protocol docs and reusable test layout.

This catalogue documents actual Go declarations; it is not a substitute for
JSON Schema validation, execution tests, or Firecracker hardware acceptance.
"""
import argparse
import ast
import json
from pathlib import Path
import re

from apply_sandbox_overlay import reusable_materialization, verify_upstream_if_present, need

ROOT = Path(__file__).resolve().parents[1]
CATALOGUE = ROOT/"docs/contracts/sandbox-document-v1.catalog.json"
BEGIN = "<!-- sandbox-source-catalogue:begin -->"
END = "<!-- sandbox-source-catalogue:end -->"


def integer(expression):
    node = ast.parse(expression, mode="eval").body
    def visit(value):
        if isinstance(value, ast.Constant) and type(value.value) is int:
            return value.value
        if isinstance(value, ast.BinOp) and isinstance(value.op, (ast.LShift, ast.Add, ast.Mult)):
            left, right = visit(value.left), visit(value.right)
            if isinstance(value.op, ast.LShift):
                need(0 <= right <= 40, "constant shift out of range")
                return left << right
            return left+right if isinstance(value.op, ast.Add) else left*right
        raise ValueError("unsupported protocol constant expression")
    return visit(node)


def render(directory, lock):
    folder = directory/"internal/sandbox"
    files = {path.name:path.read_text() for path in folder.glob("*.go") if not path.name.endswith("_test.go")}
    joined = "\n".join(files.values())
    declarations = {}
    for name in ["DocumentRequest", "RunRequest", "DocumentStatus", "DocumentPolicy", "DocumentFile", "DocumentOutputSpec", "DocumentChunk", "CapabilityReport", "CapabilityFeatures", "CapabilityLimits"]:
        match = re.search(r"type "+name+r" struct \{(.*?)\n\}", joined, re.S)
        need(match, "protocol declaration missing: "+name)
        fields = []
        for go_name, go_type, tag in re.findall(r'^\s*(\w+)\s+([^`\n]+?)\s+`json:"([^"]+)"`', match[1], re.M):
            field, *options = tag.split(",")
            fields.append({"field":field, "go_type":go_type.strip(), "optional":"omitempty" in options})
        need(fields and len({row["field"] for row in fields}) == len(fields), "empty or duplicate protocol declaration")
        declarations[name] = fields
    constants = {}
    for name in ["documentRequestProtocol", "documentGuestProtocol", "documentArtifactProtocol", "documentRPCProtocol", "DocumentContentType", "DocumentBrokerHeader", "DocumentTenantHeader", "documentInputFileLimit", "documentInputTotalLimit", "documentFileLimit", "documentChunkLimit", "documentHeaderLimit"]:
        match = re.search(r"^const "+name+r"(?: int64)? = ([^\n]+)$", joined, re.M)
        need(match, "protocol constant missing: "+name)
        expression = match[1].strip()
        constants[name] = json.loads(expression) if expression.startswith('"') else integer(expression)
    routes = sorted(re.findall(r'register\("((?:GET|POST) /v1/document[^\"]*)"', files["http.go"]))
    need(len(routes) == len(set(routes)) and routes, "invalid document route catalogue")
    flags = {}
    for role in ["osv-sandboxd", "osv-sandbox-launcher"]:
        body = (directory/"cmd"/role/"main.go").read_text()
        flags[role] = sorted({name for kind,name in re.findall(r'flag\.(String|Bool|Int)\("([^\"]+)"', body)})
    return {"schema_version":1, "scope":"source-derived declaration catalogue; not JSON Schema or hardware acceptance", "source_tree_sha256":lock.get("source_tree_sha256"), "base_archive_sha256":lock["base_archive_sha256"], "patch_sha256":lock["patch_sha256"], "base_file_count":len(lock["base_files"]), "http_routes":routes, "constants":constants, "declarations":declarations, "cli_flags":flags, "reusable_layout":{"agent_environment":".venv-agent", "sandbox_sources":"test-runtime/sandbox-overlays", "sandbox_development":"test-runtime/sandbox-updates", "go_cache":"test-runtime/go-cache", "cargo_cache":"test-runtime/cargo-home", "guest_build":"test-runtime/sandbox-channel-target", "agent_wheels":"test-runtime/assets/agent-wheels", "arm_qemu_assets":"test-runtime/assets/arm-qemu"}}


def declaration_markdown(catalogue):
    lines = [BEGIN, "## 实现声明目录（自动生成）", "",
             "由锁定源码生成。`optional`仅表示JSON序列化的omitempty属性，业务必填规则仍以上文及服务端校验为准。", "",
             "| 常量 | 当前值（数字为字节或数量） |", "|---|---|"]
    for name, value in catalogue["constants"].items():
        lines.append(f"| `{name}` | `{value}` |")
    for name, fields in catalogue["declarations"].items():
        lines.extend(["", f"### {name}", "", "| JSON字段 | Go类型 | optional |", "|---|---|---|"])
        for field in fields:
            lines.append(f"| `{field['field']}` | `{field['go_type']}` | {str(field['optional']).lower()} |")
    lines.extend(["", "### CLI选项", "", "完整选项名来自实际入口；生产部署参数见sandbox操作文档。", ""])
    for role, flags in catalogue["cli_flags"].items():
        lines.extend([f"- `{role}`：" + "、".join(f"`--{flag}`" for flag in flags), ""])
    lines.append(END)
    return "\n".join(lines)


def markdown_section(body):
    need(body.count(BEGIN) == 1 and body.count(END) == 1, "generated declaration section missing or duplicated")
    start, finish = body.index(BEGIN), body.index(END)+len(END)
    need(start < finish-len(END), "invalid generated declaration section")
    return start, finish


def verify_markdown(catalogue, body):
    documented = {method+" "+path.split("?",1)[0] for method,path in re.findall(r"\| (GET|POST) `([^`]+)`", body)}
    need(documented == set(catalogue["http_routes"]), "document API route table differs from implementation")
    start, finish = markdown_section(body)
    # Generated tables cannot conceal stale instructions in the handwritten
    # wire contract. Both must describe the actual version and required pins.
    manual = body[:start]+body[finish:]
    for key in ["documentRequestProtocol", "documentGuestProtocol", "documentArtifactProtocol", "documentRPCProtocol", "DocumentContentType", "DocumentBrokerHeader", "DocumentTenantHeader"]:
        need(catalogue["constants"][key] in manual, "protocol documentation missing current constant: "+key)
    request_version = re.search(r"^\| protocol \| `([^`]+)` \|$", manual, re.M)
    need(request_version and request_version[1] == catalogue["constants"]["documentRequestProtocol"], "request protocol table differs from implementation")
    rpc_version = re.search(r"内部root RPC为`([^`]+)`", manual)
    need(rpc_version and rpc_version[1] == catalogue["constants"]["documentRPCProtocol"], "RPC instructions differ from implementation")
    need(body[start:finish] == declaration_markdown(catalogue), "generated fields, limits or CLI documentation differs from implementation")


def check(write=False, frozen_snapshot=False):
    directory, lock = reusable_materialization()
    if not frozen_snapshot:
        verify_upstream_if_present(lock)
    catalogue = render(directory, lock)
    contract = ROOT/"docs/contracts/sandbox-document-v1.md"
    body = contract.read_text()
    if write:
        start, finish = markdown_section(body)
        body = body[:start]+declaration_markdown(catalogue)+body[finish:]
    verify_markdown(catalogue, body)
    layout_body = (ROOT/"docs/testing/runtime-layout.md").read_text()
    for path in catalogue["reusable_layout"].values():
        need(path in layout_body, "reusable runtime documentation missing: "+path)
    need("/test-runtime/" in (ROOT/".gitignore").read_text(), "generated test runtime must be excluded from source releases")
    value = json.dumps(catalogue, ensure_ascii=False, indent=2)+"\n"
    if write:
        CATALOGUE.write_text(value)
        contract.write_text(body)
    else:
        need(CATALOGUE.is_file() and CATALOGUE.read_text() == value, "sandbox protocol catalogue is stale; review docs and run sync_sandbox_contract.py --write")
    print("sandbox source/contract/reusable-layout synchronization: passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--frozen-snapshot", action="store_true", help="synchronize the locked source while upstream changes; does not satisfy the latest-source gate")
    args = parser.parse_args()
    check(write=args.write, frozen_snapshot=args.frozen_snapshot)
