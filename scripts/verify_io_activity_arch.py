#!/usr/bin/env python3
"""Run actual IO ownership, journal and SQL tests on static x64 and ARM QEMU."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

from offline_release import ROOT, ARCHES, check_toolchain, need, sha, source_revision, verify_elf
from verify_suggestion_runner_arch import inputs as runner_inputs


def inputs():
    result = runner_inputs()
    for name in ('scripts/verify_io_activity_arch.py', 'tests/fixtures/io-activity-hold-writer.sql'):
        result[name] = sha(ROOT/name)
    return result


def execute(binary, artifact, arch, label, filters, directory, env, qemu):
    digest = sha(binary)
    fixed = ROOT/'test-runtime/acceptance-binaries'/digest/'test-program'
    fixed.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    if not fixed.exists():
        with binary.open('rb') as source, fixed.open('xb') as destination:
            shutil.copyfileobj(source, destination)
        fixed.chmod(0o700)
    need(sha(fixed) == digest, 'target program changed')
    command = [str(fixed), *filters]
    if arch == 'aarch64':
        command.insert(0, str(qemu))
    completed = subprocess.run(command, cwd=ROOT, env=env, text=True, capture_output=True, timeout=180)
    log = directory/(arch+'-'+label+'.log')
    log.write_text(completed.stdout+completed.stderr)
    count = re.search(r'test result: ok\. (\d+) passed; 0 failed; 0 ignored;', completed.stdout)
    need(completed.returncode == 0 and count and int(count[1]) > 0, 'target tests failed: '+str(log.relative_to(ROOT)))
    return {**artifact, 'binary':str(fixed), 'command':command, 'passed_tests':int(count[1]),
            'log':str(log.relative_to(ROOT)), 'log_sha256':sha(log)}


def run(args):
    revision = source_revision()
    sources = inputs()
    directory = ROOT/'test-results/io-activity/targets'/revision
    directory.mkdir(parents=True, exist_ok=True)
    need(not (directory/'result.json').exists(), 'target evidence already exists; preserve it')
    toolchain = check_toolchain(args.parent, args.builder, args.host_gcc)
    need(args.qemu.is_file(), 'reviewed ARM QEMU missing')
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_TARGET_DIR=str(ROOT/'test-runtime/llm-component-target'),
               CARGO_HOME=str(ROOT/'test-runtime/cargo-home'), CCACHE_DIR=str(ROOT/'test-runtime/ccache'),
               CC=str(args.host_gcc/'bin/gcc'), CXX=str(args.host_gcc/'bin/g++'),
               RUSTC=toolchain['compilers']['rustc']['path'])
    for name in ('RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER', 'RUSTC_BOOTSTRAP', 'CARGO_ENCODED_RUSTFLAGS'):
        env.pop(name, None)
    suites = [
        ('lomcp-workspace', ['--lib'], {'lomcp_workspace': [('activity', ['activity::tests::'])]}),
        ('lomcp-runtime', ['--lib'], {'lomcp_runtime': [('io', ['io::tests::']), ('runner', ['suggestions::tests::'])]}),
        ('lomcp-job-store', sum((['--test', name] for name in (
            'lifecycle', 'document_lifecycle', 'storage_publications', 'suggestion_budget', 'schema_migration')), []),
         {name:[(name, [])] for name in ('lifecycle', 'document_lifecycle', 'storage_publications', 'suggestion_budget', 'schema_migration')}),
    ]
    report = {'status':'running', 'production_release':False, 'source_revision':revision,
              'source_sha256':sources, 'toolchain':toolchain, 'architectures':[], 'qemu_sha256':sha(args.qemu),
              'scope':'real static IO ownership, Runner and job-store tests; ARM QEMU, no hardware or full offline application claim'}
    try:
        for arch, (target, _, triple) in ARCHES.items():
            prefix = args.builder/triple/'bin'/triple
            key = target.replace('-', '_')
            env.update({'CC_'+key:str(prefix)+'-gcc', 'CXX_'+key:str(prefix)+'-g++', 'AR_'+key:str(prefix)+'-ar',
                        'CARGO_TARGET_'+key.upper()+'_LINKER':str(prefix)+'-gcc', 'RUSTFLAGS':'-C target-feature=+crt-static'})
            artifacts = {}
            commands = []
            for package, selection, expected in suites:
                command = ['cargo', '+1.98.1', 'test', '-p', package, *selection, '--no-run', '--release', '--offline',
                           '--locked', '--jobs', '2', '--target', target, '--message-format=json']
                print('IO activity static tests: '+arch+' '+package+' building', flush=True)
                built = subprocess.run(command, cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True, check=True)
                commands.append(command)
                seen = set()
                for line in built.stdout.splitlines():
                    item = json.loads(line)
                    if item.get('reason') != 'compiler-artifact' or not item.get('executable'):
                        continue
                    name = item['target']['name']
                    if name not in expected:
                        continue
                    need(name not in seen, 'duplicate target test program')
                    seen.add(name)
                    binary = Path(item['executable'])
                    elf = verify_elf(binary, arch, Path(str(prefix)+'-readelf'))
                    for label, filters in expected[name]:
                        artifacts[label] = execute(binary, elf, arch, label, filters, directory, env, args.qemu)
                need(seen == set(expected), 'missing target test program')
            report['architectures'].append({'architecture':arch, 'executor':'native' if arch == 'x86_64' else 'qemu-user-aarch64',
                                            'build_commands':commands, 'tests':artifacts})
            print('IO activity static tests: '+arch+' passed '+str(sum(item['passed_tests'] for item in artifacts.values())), flush=True)
        need(source_revision() == revision and inputs() == sources, 'IO activity inputs changed during target verification')
        report.update(status='passed', paid_cloud_calls=0, arm_hardware_required=False)
    except BaseException:
        report['status'] = 'failed'
        raise
    finally:
        report['recorded_at'] = datetime.now(timezone.utc).isoformat()
        (directory/'result.json').write_text(json.dumps(report, indent=2)+'\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--parent', type=Path, default=Path(os.environ.get('LOMCP_DOC_GRAPH_SOURCE', str(ROOT.parent))))
    parser.add_argument('--builder', type=Path, default=Path('/base-devp/rust-builder-linux-musl-14.2.0'))
    parser.add_argument('--host-gcc', type=Path, default=Path('/usr/local/gcc-14.2.0'))
    parser.add_argument('--qemu', type=Path, default=Path(os.environ.get('LOMCP_QEMU_AARCH64', str(ROOT/'test-runtime/tools/qemu-aarch64-static'))))
    run(parser.parse_args())
