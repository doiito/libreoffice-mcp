#!/usr/bin/env python3
"""Fail-closed validator for manually produced Word/WPS/LibreOffice sample evidence."""
import argparse
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / 'tests/word_samples.manifest.json'
DEFAULT_RECORD = ROOT / 'test-results/external-consumer/word-samples.json'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate(record):
    value = json.loads(record.read_text())
    require(value.get('schema_version') == 1 and value.get('status') == 'passed', 'consumer record is not a passed v1 record')
    require(value.get('manifest_sha256') == hashlib.sha256(MANIFEST.read_bytes()).hexdigest(), 'consumer record is not bound to the current sample manifest')
    consumers = value.get('consumers')
    require(isinstance(consumers, list) and consumers and len(consumers) == len(set(consumers)), 'at least one named external consumer is required')
    manifest = json.loads(MANIFEST.read_text())['files']
    samples = value.get('samples')
    require(isinstance(samples, list) and len(samples) == len(manifest), 'every manifest sample needs a consumer result')
    expected = {(row['file'], row['sha256']) for row in manifest}
    actual = {(row.get('file'), row.get('sha256')) for row in samples if isinstance(row, dict)}
    require(actual == expected, 'consumer sample names or hashes do not match the manifest')
    for row in samples:
        require(set(row.get('consumers', [])) == set(consumers), 'each sample must cover every declared consumer')
        require(all(row.get(field) is True for field in ('opened', 'content_reviewed', 'formatting_reviewed', 'bookmarks_reviewed')), 'sample lacks an explicit consumer review result')
    return {'status': 'passed', 'consumers': consumers, 'samples': len(samples)}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--record', type=Path, default=DEFAULT_RECORD)
    args = parser.parse_args()
    try:
        print(json.dumps(validate(args.record.resolve(strict=True)), ensure_ascii=False))
    except (OSError, ValueError, json.JSONDecodeError) as error:
        print('external consumer acceptance unavailable: ' + str(error))
        raise SystemExit(1)
