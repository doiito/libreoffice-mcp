#!/usr/bin/env python3
"""Review-bound user DOCX corpus and independent XML oracle (stdlib only)."""
from collections import Counter
import hashlib
import io
import json
from pathlib import Path
import re
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def require(condition, message):
    if not condition:
        raise ValueError(message)


W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
M = "{http://schemas.openxmlformats.org/officeDocument/2006/math}"
MC = "{http://schemas.openxmlformats.org/markup-compatibility/2006}"
DOCX_MIME = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
EDITOR_MARKERS = {"_GoBack", "CURMOUSEPOS"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unzip(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return {name:archive.read(name) for name in archive.namelist()}


def story_names(parts):
    names = [name for name in parts if name in {"word/document.xml", "word/footnotes.xml", "word/endnotes.xml", "word/comments.xml"}
             or re.fullmatch(r"word/(?:header|footer)[0-9]+\.xml", name)]
    return sorted(names, key=lambda name:(name != "word/document.xml", name))


def oracle(data):
    """Independent ElementTree traversal, not the Rust report or scanner."""
    parts = unzip(data)
    texts = {}
    bookmarks = []
    tables = 0
    plain = []
    for part in story_names(parts):
        root = ET.fromstring(parts[part])
        parents = {child:parent for parent in root.iter() for child in parent}

        def ancestors(node):
            while node is not None:
                yield node
                node = parents.get(node)

        def selected(node):
            return not any(n.tag in {W+"del", W+"moveFrom", MC+"Choice"} or n.tag in {W+"footnote", W+"endnote"}
                           and n.get(W+"type") in {"separator", "continuationSeparator", "continuationNotice"} for n in ancestors(node))

        paragraphs = {node:index for index,node in enumerate(n for n in root.iter(W+"p") if selected(n))}
        offsets = Counter()
        starts = {}
        ends = {}
        tables += sum(selected(n) for n in root.iter(W+"tbl"))
        for node,index in paragraphs.items():
            texts[part,index] = ""
            allowed = {W+name for name in ("p", "pPr", "r", "rPr", "t", "bookmarkStart", "bookmarkEnd", "proofErr")}
            ordinary = all(n.tag in allowed or any(a.tag in {W+"pPr", W+"rPr"} for a in ancestors(n)) for n in node.iter())
            if ordinary and not any(n.tag in {W+"bookmarkStart", W+"bookmarkEnd"} for n in node.iter()):
                plain.append((part,index))
        for node in root.iter():
            p = next((n for n in ancestors(node) if n.tag == W+"p"), None)
            if node.tag in {W+"bookmarkStart", W+"bookmarkEnd"}:
                position = {"paragraph":paragraphs[p], "byte_offset":offsets[p]} if selected(node) and p in paragraphs else None
                (starts if node.tag == W+"bookmarkStart" else ends)[int(node.get(W+"id"))] = (node,position)
            if not selected(node) or p not in paragraphs:
                continue
            if node.tag in {W+"t", M+"t"}:
                token = node.text or ""
            elif node.tag == W+"tab" and any(n.tag == W+"r" for n in ancestors(node)):
                token = "\t"
            else:
                token = {W+"br":"\n", W+"cr":"\n", W+"noBreakHyphen":"\u2011", W+"softHyphen":"\xad"}.get(node.tag, "")
            offsets[p] += len(token.encode())
            texts[part,paragraphs[p]] += token
        require(starts.keys() == ends.keys(), "reference has paired bookmark IDs")
        for identity,(node,start) in starts.items():
            end = ends[identity][1]
            bookmarks.append({"part":part, "id":node.get(W+"id"), "name":node.get(W+"name"), "start":start, "end":end})
    return {"parts":parts, "texts":texts, "bookmarks":bookmarks, "tables":tables, "plain":plain}


def summary(path, data=None):
    data = path.read_bytes() if data is None else data
    parsed = oracle(data)
    bookmarks = parsed["bookmarks"]
    editor = sum(b["name"] in EDITOR_MARKERS for b in bookmarks)
    return {"file":path.name, "sha256":digest(data), "size_bytes":len(data), "parts":len(parsed["parts"]),
            "story_parts":story_names(parsed["parts"]), "paragraphs":len(parsed["texts"]), "tables":parsed["tables"],
            "bookmarks":len(bookmarks), "editor_markers":editor, "business_bookmarks":len(bookmarks)-editor,
            "cross_paragraph_bookmarks":sum(b["start"] is not None and b["end"] is not None and b["start"]["paragraph"] != b["end"]["paragraph"] for b in bookmarks)}


def check_corpus(root=ROOT):
    data = json.loads((root/"tests/word_samples.manifest.json").read_text())
    require(data["schema_version"] == 1 and data["source"] == "user-provided" and not data["external_distribution_authorized"], "reviewed corpus provenance")
    files = sorted(path for path in (root/"tests/word_samples").iterdir() if path.suffix.lower() == ".docx")
    require([path.name for path in files] == [row["file"] for row in data["files"]], "reference corpus file set changed")
    actual = []
    for path,expected in zip(files,data["files"],strict=True):
        require(not path.is_symlink() and path.is_file() and path.stat().st_size == expected["size_bytes"], "reference size/type changed")
        with path.open("rb") as stream:
            raw = stream.read(50*1024*1024+1)
        require(len(raw) <= 50*1024*1024 and len(raw) == expected["size_bytes"] and digest(raw) == expected["sha256"], "reference digest changed")
        # Only parse reviewed immutable bytes after checking the size and digest.
        actual.append(summary(path,raw))
    require(actual == data["files"], "reference corpus changed: review hashes/structure before updating manifest")
    require(len(actual) >= 7 and any(row["business_bookmarks"] == 0 for row in actual) and any(row["business_bookmarks"] > 0 for row in actual), "reference coverage cannot lose either bookmark class")
    return actual


if __name__ == "__main__":
    rows = check_corpus()
    print(f"reference corpus: {len(rows)} files; {sum(row['bookmarks'] for row in rows)} bookmarks; hashes/structure passed")
