#!/usr/bin/env python3
"""Run the recorded 50-DOCX policy gate once for exact compiled source inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

ROOT=Path(__file__).resolve().parents[1]
REPORT=ROOT/'test-results/llm-suggestions/offline-quality.json'


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inputs():
    paths=[ROOT/name for name in ['Cargo.toml','Cargo.lock','rust-toolchain.toml','crates/lomcp-suggest/Cargo.toml','crates/lomcp-suggest/build.rs','crates/docx-template/Cargo.toml']]
    for directory in ['crates/lomcp-suggest/src','crates/lomcp-suggest/tests','crates/lomcp-suggest/examples','crates/docx-template/src','crates/docx-template/tests/common','prompts']:
        paths.extend(p for p in (ROOT/directory).rglob('*') if p.is_file() and p.suffix in {'.rs','.json','.txt'})
    return {p.relative_to(ROOT).as_posix():digest(p) for p in sorted(set(paths))}


def source_revision():
    value=hashlib.sha256()
    for name,sha in sorted(inputs().items()):
        value.update(name.encode()+b'\0'+bytes.fromhex(sha))
    return value.hexdigest()


def validate(record,compiler=None):
    if record.get('status')!='passed' or record.get('compiled_source_sha256')!=source_revision():return False
    asset=json.loads((ROOT/'prompts/suggestions/registry.json').read_text())['assets'][0]
    if record.get('fixture_sha256')!=digest(ROOT/'crates/lomcp-suggest/tests/quality/cases.json') or record.get('prompt_sha256')!=asset['sha256']:return False
    if compiler is not None and record.get('compiled_compiler_sha256')!=compiler:return False
    return record.get('templates')==50 and record.get('high_risk_templates')==20 and record.get('high_risk_automatic')==0 and record.get('assumed',51)<=15 and record.get('cloud_calls')==0 and len(record.get('rows',[]))==50


def cache_allowed():
    # A configured Cargo target/profile/flags needs a fresh actual test run.
    if any(os.environ.get(k) for k in ['RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','CARGO_BUILD_TARGET','RUSTC','RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER']):return False
    if any(k.startswith('CARGO_PROFILE_') for k in os.environ):return False
    cargo_home=Path(os.environ.get('CARGO_HOME',str(Path.home()/'.cargo')))
    paths=[cargo_home/'config',cargo_home/'config.toml']
    for directory in [ROOT,*ROOT.parents]:paths.extend([directory/'.cargo/config',directory/'.cargo/config.toml'])
    return not any(p.is_file() for p in paths)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--force',action='store_true')
    args=parser.parse_args()
    version=subprocess.check_output(['rustc','-vV'],cwd=ROOT)
    compiler=hashlib.sha256(version).hexdigest()
    host=next(line.split(': ',1)[1] for line in version.decode().splitlines() if line.startswith('host: '))
    cfg=subprocess.check_output(['rustc','--print','cfg'],cwd=ROOT).decode().splitlines()
    features=','.join(sorted(line.split('=',1)[1].strip('"') for line in cfg if line.startswith('target_feature=')))
    def standard_build(record):
        return record.get('compiled_target')==host and record.get('compiled_profile')=='debug' and record.get('compiled_flags_sha256')==hashlib.sha256(b'').hexdigest() and record.get('compiled_features_sha256')==hashlib.sha256(features.encode()).hexdigest()

    if not args.force and cache_allowed() and REPORT.is_file() and validate(json.loads(REPORT.read_text()),compiler) and standard_build(json.loads(REPORT.read_text())):
        print('LLM offline quality: verified unchanged compiled inputs');return
    env=dict(os.environ)
    env.setdefault('CARGO_HOME',str(ROOT/'test-runtime/cargo-home'))
    env.setdefault('CCACHE_DIR',str(ROOT/'test-runtime/ccache'))
    env.pop('LOMCP_LLM_QUALITY_REPORT',None)
    subprocess.run(['cargo','test','--locked','--offline','-p','lomcp-suggest','--test','quality'],cwd=ROOT,env=env,check=True)
    if not validate(json.loads(REPORT.read_text()),compiler):raise ValueError('LLM quality evidence does not match compiled source')
    print('LLM offline quality: passed 50 owned templates; no paid model calls')


if __name__=='__main__':main()
