#!/usr/bin/env python3
"""Open all seven source and edited DOCX files in pinned offline LibreOffice.

This is an automated LibreOffice consumer check. It does not attest to a
human Word/WPS review or to Firecracker execution of LibreOffice.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile
import uuid
import xml.etree.ElementTree as ET

import anyio

from agent_e2e import prepare, require
from document_lifecycle_e2e import Client, DocumentAgent, StdioServerParameters
from word_sample_corpus import EDITOR_MARKERS, check_corpus, digest, oracle
from word_samples_e2e import download, snapshot, verify_edit


ROOT = Path(__file__).resolve().parents[1]
IMAGE = "sha256:d4d65ef03563721faecb1b04c18550bd83557c1b0e0bb08b628eceee7f4eac87"
OFFICE = "{urn:oasis:names:tc:opendocument:xmlns:office:1.0}"
TEXT = "{urn:oasis:names:tc:opendocument:xmlns:text:1.0}"
MARKER = "验收内容<&>🙂"


def run_command(argv, timeout=240):
    completed = subprocess.run(argv, cwd=ROOT, capture_output=True, timeout=timeout, check=False)
    require(completed.returncode == 0, "offline LibreOffice consumer command failed")
    return completed.stdout


def image_identity():
    identity = run_command(["docker", "image", "inspect", "lomcp-lo-runtime:7.4.7-deb12u14",
                            "--format", "{{.Id}}"], timeout=30).decode().strip()
    require(identity == IMAGE, "LibreOffice consumer image changed")
    return identity


async def generate(server, corpus, inputs, workspace_parent):
    workspace_parent.mkdir(mode=0o700)
    workspace, config = prepare(workspace_parent)
    inbox = workspace / "tenants/local/inbox"
    originals = {}
    for index, row in enumerate(corpus):
        data = (ROOT / "tests/word_samples" / row["file"]).read_bytes()
        require(digest(data) == row["sha256"], "reference template changed")
        originals[row["file"]] = data
        target = inbox / row["file"]
        target.write_bytes(data)
        target.chmod(0o600)
        (inputs / f"source-{index:02d}.docx").write_bytes(data)
    params = StdioServerParameters(command=str(server), args=["serve", "--config", str(config)])
    generated = []
    async with Client(params, mode="legacy", read_timeout_seconds=75) as client:
        agent = DocumentAgent(client, timeout=45)
        await agent.discover()
        require(agent.config["capabilities"]["native_document_text_edit"], "real MCP edit capability")
        for index, row in enumerate(corpus):
            data = originals[row["file"]]
            expected = oracle(data)
            _, inventory = await agent.submit("lo_document", {
                "op": "bookmarks", "input": row["file"], "mode": "async",
            })
            books, _, _ = await snapshot(client, inventory)
            require(len(books) == row["bookmarks"], "MCP reference bookmark inventory")
            if row["business_bookmarks"]:
                selected = next((book for book in books if book["text_editable"]), None)
                require(selected is not None, "business bookmark edit target")
                part, paragraph = selected["part"], selected["start"]["paragraph"]
                start, end = selected["start"]["byte_offset"], selected["end"]["byte_offset"]
                target = {"kind": "bookmark", "part": part, "name": selected["name"]}
            else:
                part, paragraph = next((key for key in expected["plain"] if expected["texts"][key]), (None, None))
                require(part is not None, "plain paragraph edit target")
                start, end = 0, len(expected["texts"][part, paragraph].encode())
                target = {"kind": "range", "part": part, "paragraph": paragraph,
                          "start_byte": start, "end_byte": end}
            value = expected["texts"][part, paragraph].encode()[start:end].decode()
            _, edited = await agent.submit("lo_document", {
                "op": "edit", "input": row["sha256"], "expected_input_sha256": row["sha256"],
                "edits": [{"target": target, "expected_text": value, "replacement": MARKER}],
                "mode": "async", "idempotency_key": "lo-consumer-" + row["sha256"],
            })
            output = await download(client, edited)
            verify_edit(data, output, target, value, MARKER,
                        (part, paragraph, start, end))
            require(edited["document"]["saved"] is False and output != data,
                    "consumer candidate is an independent draft")
            (inputs / f"edited-{index:02d}.docx").write_bytes(output)
            require((inbox / row["file"]).read_bytes() == data,
                    "shared reference template was modified")
            generated.append({"file": row["file"], "sha256": row["sha256"],
                              "edited_sha256": digest(output),
                              "business_names": sorted({book["name"] for book in books
                                                        if book["name"] not in EDITOR_MARKERS}),
                              "index": index})
    return generated


def convert(inputs, rendered, files, extension):
    command = [
        "docker", "run", "--rm", "--network", "none", "--read-only",
        "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
        "--pids-limit", "128", "--memory", "768m", "--cpus", "2",
        "--tmpfs", "/tmp:rw,nosuid,nodev,size=256m",
        "--env", "HOME=/tmp", "--env", "XDG_CACHE_HOME=/tmp/cache",
        "--mount", f"type=bind,src={inputs},dst=/input,readonly",
        "--mount", f"type=bind,src={rendered},dst=/output",
        IMAGE, "-env:UserInstallation=file:///tmp/lo-profile",
        "--headless", "--convert-to", extension, "--outdir", "/output",
        *["/input/" + name for name in files],
    ]
    run_command(command, timeout=300)
    for name in files:
        target = rendered / (Path(name).stem + "." + extension)
        require(target.is_file() and target.stat().st_size > 100,
                "LibreOffice omitted a converted reference document")


def odf_properties(path):
    root = ET.parse(path).getroot()
    style_names = ("styles", "master-styles")
    styles = {name: hashlib.sha256(ET.tostring(root.find(OFFICE + name))).hexdigest()
              for name in style_names if root.find(OFFICE + name) is not None}
    starts, ends = set(), set()
    for node in root.iter():
        if node.tag == TEXT + "bookmark-start":
            starts.add(node.get(TEXT + "name"))
        elif node.tag == TEXT + "bookmark-end":
            ends.add(node.get(TEXT + "name"))
        elif node.tag == TEXT + "bookmark":
            starts.add(node.get(TEXT + "name"))
            ends.add(node.get(TEXT + "name"))
    require(starts == ends, "LibreOffice consumer bookmark endpoints differ")
    return {"styles": styles, "bookmark_names": starts}


def pdf_properties(path):
    info = run_command(["pdfinfo", str(path)], timeout=30).decode(errors="replace")
    pages = re.search(r"(?m)^Pages:\s+([0-9]+)$", info)
    require(pages is not None and int(pages[1]) > 0, "LibreOffice PDF has no pages")
    extracted = run_command(["pdftotext", "-layout", str(path), "-"], timeout=30).decode(errors="replace")
    require(bool(extracted.strip()), "LibreOffice PDF has no extractable text")
    return int(pages[1]), "".join(extracted.split())


def inspect(rendered, generated):
    results = []
    for row in generated:
        index = row["index"]
        source = rendered / f"source-{index:02d}"
        edited = rendered / f"edited-{index:02d}"
        before = odf_properties(source.with_suffix(".fodt"))
        after = odf_properties(edited.with_suffix(".fodt"))
        expected = set(row["business_names"])
        require(expected <= before["bookmark_names"] and expected <= after["bookmark_names"],
                "LibreOffice lost a business bookmark")
        require(before["styles"] == after["styles"] and before["styles"],
                "LibreOffice changed named/page styles after native edit")
        source_pages, _ = pdf_properties(source.with_suffix(".pdf"))
        edited_pages, extracted = pdf_properties(edited.with_suffix(".pdf"))
        require("验收内容" in extracted, "LibreOffice PDF omitted the edited content")
        results.append({"file": row["file"], "sha256": row["sha256"],
                        "edited_sha256": row["edited_sha256"],
                        "source_pages": source_pages, "edited_pages": edited_pages,
                        "business_bookmarks_seen": len(expected),
                        "named_and_page_styles_preserved": True,
                        "edited_text_rendered": True,
                        "source_pdf_sha256": digest(source.with_suffix(".pdf").read_bytes()),
                        "edited_pdf_sha256": digest(edited.with_suffix(".pdf").read_bytes())})
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/lomcp")
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    corpus = check_corpus()
    inputs = {path: digest((ROOT / path).read_bytes()) for path in (
        "scripts/lo_consumer_e2e.py", "scripts/word_samples_e2e.py",
        "scripts/word_sample_corpus.py", "tests/word_samples.manifest.json",
    )}
    report = {"schema_version": 1, "status": "running",
              "started_at": datetime.now(timezone.utc).isoformat(),
              "consumer": "LibreOffice 7.4.7 offline pinned image",
              "consumer_image": IMAGE, "server_sha256": digest(server.read_bytes()),
              "manifest_sha256": inputs["tests/word_samples.manifest.json"],
              "source_inputs": inputs, "samples": [],
              "word_wps_manual_review": False, "firecracker_lo_verified": False}
    stage = "image"
    try:
        image_identity()
        root = ROOT / "test-runtime/lo-consumer-runs"
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        with tempfile.TemporaryDirectory(dir=root, prefix="consumer-" + uuid.uuid4().hex[:8] + "-") as temporary:
            run = Path(temporary).resolve()
            inputs_dir, rendered = run / "input", run / "rendered"
            inputs_dir.mkdir(mode=0o700)
            rendered.mkdir(mode=0o700)
            stage = "mcp"
            generated = anyio.run(generate, server, corpus, inputs_dir, run / "mcp")
            files = [f"{kind}-{index:02d}.docx" for index in range(len(generated))
                     for kind in ("source", "edited")]
            stage = "fodt"
            convert(inputs_dir, rendered, files, "fodt")
            stage = "pdf"
            convert(inputs_dir, rendered, files, "pdf")
            stage = "review"
            report["samples"] = inspect(rendered, generated)
        require(len(report["samples"]) == len(corpus) == 7,
                "LibreOffice consumer sample matrix incomplete")
        require(digest(server.read_bytes()) == report["server_sha256"] and
                all(digest((ROOT / path).read_bytes()) == value for path, value in inputs.items()) and
                check_corpus() == corpus, "consumer sources changed during acceptance")
        report["status"] = "passed"
    except Exception as error:
        report.update(status="failed", failed_stage=stage,
                      error_type=type(error).__name__,
                      error_sha256=digest(str(error).encode()))
    report["finished_at"] = datetime.now(timezone.utc).isoformat()
    encoded = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    evidence = ROOT / "test-results/native-document"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "lo-consumer-e2e.json").write_text(encoded)
    content_sha = digest(encoded.encode())
    (evidence / (content_sha + ".json")).write_text(encoded)
    print("LibreOffice reference consumer: " + report["status"] +
          "; test-results/native-document/" + content_sha + ".json")
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
