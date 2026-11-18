#!/usr/bin/env python3
"""Render and validate the repository's requirement ledger (no dependencies)."""
import argparse
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "docs/requirements/requirements.json"
MATRIX = ROOT / "docs/requirements/matrix.md"
STATES = {"planned", "designed", "implemented", "partial", "verified", "blocked"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def render(public_source=False):
    data = json.loads(SOURCE.read_text())
    require(data['schema_version'] == 1, 'traceability validation failed')
    require((ROOT / data['baseline']).is_file(), 'traceability validation failed')
    require(hashlib.sha256((ROOT / data['baseline']).read_bytes()).hexdigest() == data['baseline_sha256'], 'baseline changed; review and update requirements before accepting a new baseline')
    ids = set()
    lines = ["# 需求跟踪矩阵", "", "事实源：`requirements.json`。由 `python3 scripts/traceability.py` 生成；手工编辑本表会被CI拒绝。", "", "状态：planned=待设计；designed=设计及事前自评审；implemented=已编码待验；partial=部分证据；verified=该条完整验收；blocked=外部条件阻塞。分期不缩减总范围。", "", "| ID | 来源 | 分期/批次 | 需求与验收 | ADR | 状态 | 证据 |", "|---|---|---|---|---|---|---|"]
    for r in data["requirements"]:
        require(r['id'] not in ids, f"duplicate: {r['id']}")
        ids.add(r["id"])
        require(r['status'] in STATES, 'traceability validation failed')
        require(all((r[k] for k in ('source', 'phase', 'batch', 'requirement', 'acceptance', 'adr'))), 'traceability validation failed')
        adr_links = []
        for adr in r["adr"]:
            matches = list((ROOT / "docs/adr").glob(f"{adr}-*.md"))
            require(len(matches) == 1, f'ADR missing: {adr}')
            adr_links.append(f"[{adr}](../adr/{matches[0].name})")
        if r["status"] in {"designed", "implemented", "partial", "verified"}:
            batch = list((ROOT / "docs/delivery").glob(f"{r['batch'].lower()}-*.md"))
            require(len(batch) == 1, f"batch missing: {r['id']}")
            body = batch[0].read_text()
            require('## 设计' in body and '## 自评审' in body, 'traceability validation failed')
        if r["status"] in {"partial", "verified"}:
            require(r['evidence'], f"evidence missing: {r['id']}")
        evidence = []
        for path in r["evidence"]:
            target = path.split("#", 1)[0]
            withheld = target.startswith('test-results/') or target == 'tests/word_samples.manifest.json'
            if not (public_source and withheld):
                require((ROOT / target).is_file(), f'evidence file missing: {path}')
            evidence.append(f"[{path}](../../{path})")
        cells = [r["id"], r["source"], f"{r['phase']}/{r['batch']}", f"{r['requirement']}：{r['acceptance']}", ", ".join(adr_links), r["status"], "<br>".join(evidence) or "待提供"]
        lines.append("| " + " | ".join(c.replace("|", "\\|").replace("\n", " ") for c in cells) + " |")
    expected = {f"F-{i:02}" for i in range(1, 15)} | {f"N-{i:02}" for i in range(1, 6)} | {f"SLA-{i}" for i in range(1, 6)}
    expected |= {"USR-LO-PARALLEL", "USR-AGENT-EXAMPLE", "USR-AGENT-SKILL", "USR-AGENT-GATES", "USR-SANDBOX-FC"}
    expected |= {"USR-OFFLINE-INSTALL", "USR-OFFLINE-ARCH", "USR-BUILD-TOOLCHAIN"}
    expected |= {"USR-SANDBOX-LATEST", "USR-TEST-PERSIST", "USR-DOC-SYNC"}
    expected |= {"USR-DOCX-EDIT"}
    expected |= {"USR-WORD-SAMPLES"}
    expected |= {"USR-FILL-COPY","USR-RUSTFS"}
    expected |= {"USR-MUSL-MIMALLOC"}
    expected |= {"USR-SQL99"}
    expected |= {"USR-SANDBOX-GITHUB"}
    require(expected <= ids, f'baseline requirements missing: {expected - ids}')
    corpus = ROOT / "tests/fixtures/adversarial-cases.json"
    if corpus.is_file():
        cases = json.loads(corpus.read_text())["cases"]
        require(len(cases) >= 24 and len({c['id'] for c in cases}) == len(cases), 'traceability validation failed')
        for case in cases:
            source = (ROOT / case["source"]).read_text()
            require(f'''"{case['id']}"''' in source and f"fn {case['test']}()" in source, 'traceability validation failed')
            require(case['provenance'] == 'synthetic' and case['outcome'] in {'success', 'defect'}, 'traceability validation failed')
    lines += ["", f"共 {len(ids)} 条。verified 仅代表该行验收范围；项目结项还需全部原文及用户要求逐条审计。", ""]
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--public-source", action="store_true",
                        help="validate source and redacted evidence links while local runtime reports remain private")
    args = parser.parse_args()
    result = render(public_source=args.public_source)
    if args.check:
        require(MATRIX.is_file() and MATRIX.read_text() == result, 'matrix is stale; run scripts/traceability.py')
    else:
        MATRIX.write_text(result)
    print("traceability: OK")
