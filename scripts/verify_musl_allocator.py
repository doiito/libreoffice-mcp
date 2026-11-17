#!/usr/bin/env python3
"""Verify real musl application allocators and compare one identical DOCX workload."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tarfile
import time
import tomllib
import sys

from offline_release import ROOT, ARCHES, check_toolchain, need, sha, source_revision, verify_build, verify_elf

CHECKERS=['scripts/verify_musl_allocator.py','scripts/offline_release.py','scripts/measure_allocator_child.py']
MEASURER=Path(__file__).with_name('measure_allocator_child.py')
DEFAULT_REPORT=ROOT/'test-results/musl-allocator/result.json'
MAX_TIME_RATIO=1.10
MAX_RSS_RATIO=1.25
MAX_RSS_EXTRA_KIB=32*1024


def observed_stats(raw):
    return 'mimalloc' in raw.lower() and 'heap stats' in raw.lower() and bool(re.search(r'reserved:\s+[1-9]',raw))


def clean_env():
    return {key:value for key,value in os.environ.items() if not key.startswith('MIMALLOC_')}


def preserve_prior_report():
    """Keep a prior pass/failure and its statistics before a new run replaces them."""
    if not DEFAULT_REPORT.is_file():
        return
    raw=DEFAULT_REPORT.read_bytes()
    record=json.loads(raw)
    if record.get('status') not in {'passed','failed'}:
        return
    previous_sha=sha(DEFAULT_REPORT)
    directory=DEFAULT_REPORT.parent/'history'/('report-'+previous_sha[:16])
    directory.mkdir(parents=True,exist_ok=True)
    archived=directory/'result.json'
    if archived.exists():
        need(json.loads(archived.read_text()).get('archived_original_sha256')==previous_sha,'allocator report archive collision')
        return
    for row in record.get('architectures',[]):
        for label in ['application','installer']:
            probe=row.get(label,{})
            if 'stats_evidence' not in probe:
                continue
            source=ROOT/probe['stats_evidence']
            need(source.is_file() and sha(source)==probe['stats_sha256'],'prior allocator statistics changed')
            destination=directory/(row['architecture']+'-'+label+'-stats.txt')
            shutil.copyfile(source,destination)
            probe['stats_evidence']=str(destination.relative_to(ROOT))
    record['archived_original_sha256']=previous_sha
    archived.write_text(json.dumps(record,ensure_ascii=False,indent=2)+'\n')


def measure(command,directory,timeout=300):
    """A fresh small interpreter excludes metadata/build-driver high-water RSS."""
    measured=subprocess.run([sys.executable,'-I','-S',str(MEASURER),str(directory),str(timeout),*command],
        cwd=ROOT,env=clean_env(),text=True,capture_output=True,timeout=timeout+15,check=True)
    record=json.loads(measured.stdout)
    return record['result'],record['usage']


def invocation(binary,arch,qemu):
    if arch=='x86_64':return [str(binary)]
    need(qemu.is_file(),'reviewed ARM QEMU user emulator is required')
    return [str(qemu),str(binary)]


def allocator_inputs(env):
    metadata=json.loads(subprocess.check_output(['cargo','+1.98.1','metadata','--offline','--locked','--format-version','1','--filter-platform',ARCHES['x86_64'][0]],cwd=ROOT,env=env))
    nodes={node['id']:node for node in metadata['resolve']['nodes']}
    result=[]
    for name,version in [('mimalloc','0.1.52'),('libmimalloc-sys','0.1.49')]:
        matches=[pkg for pkg in metadata['packages'] if pkg['name']==name]
        need(len(matches)==1 and matches[0]['version']==version,'allocator dependency version drift')
        pkg=matches[0];features=set(nodes[pkg['id']]['features'])
        need({'v2','local_dynamic_tls','no_thp'}<=features and not features&{'override','debug','debug_in_debug','v1'},'allocator feature contract changed')
        directory=Path(pkg['manifest_path']).parent
        archive=directory.parents[1].parent/'cache'/directory.parent.name/f'{name}-{version}.crate'
        lock=tomllib.loads((ROOT/'Cargo.lock').read_text())['package']
        expected=next(p['checksum'] for p in lock if p['name']==name and p['version']==version)
        need(sha(archive)==expected,'allocator dependency archive integrity failed')
        verified=0
        with tarfile.open(archive,'r:gz') as source:
            for entry in source.getmembers():
                if entry.isdir():continue
                path=Path(entry.name)
                need(entry.isfile() and not path.is_absolute() and '..' not in path.parts and path.parts[0]==f'{name}-{version}','unsafe allocator archive')
                raw=source.extractfile(entry).read()
                need(raw==(directory/Path(*path.parts[1:])).read_bytes(),'allocator cached source differs from locked archive')
                verified+=1
        item={'name':name,'version':version,'features':sorted(features),'registry_sha256':expected,'source_files_verified':verified,'license':pkg['license']}
        if name=='libmimalloc-sys':
            vendor=directory/'c_src/mimalloc/v2'
            header=(vendor/'include/mimalloc.h').read_text()
            value=int(re.search(r'#define MI_MALLOC_VERSION\s+(\d+)',header)[1])
            options=header.split('typedef enum mi_option_e {',1)[1].split('} mi_option_t;',1)[0]
            names=re.findall(r'^\s*(mi_option_[a-z0-9_]+)\s*(?:,|=)',options,re.M)
            need(names.index('mi_option_purge_delay')==15,'pinned mimalloc purge-delay ABI changed')
            item.update(implementation_version=f'{value//10000}.{value//100%100}.{value%100}',vendored_license_sha256=sha(vendor/'LICENSE'))
        result.append(item)
    return result


def check_report(path,build_report,arch):
    """Packaging consumes only matching completed evidence, never a label alone."""
    record=json.loads(path.read_text())
    artifact=verify_build(build_report,arch)
    need(record.get('status')=='passed' and record.get('source_revision')==source_revision(),'musl allocator evidence is missing or stale')
    need(record.get('cargo_lock_sha256')==sha(ROOT/'Cargo.lock') and record.get('build_report_sha256')==sha(build_report),'musl allocator build/lock binding mismatch')
    need(record.get('checkers_sha256')=={name:sha(ROOT/name) for name in CHECKERS},'musl allocator checker changed')
    rows=record.get('architectures',[])
    need({row['architecture'] for row in rows}==set(ARCHES) and len(rows)==2,'musl allocator target coverage missing')
    row=next(row for row in rows if row['architecture']==arch)
    for name,expected in [('application',artifact['sha256']),('installer',artifact['installer']['sha256'])]:
        probe=row[name]
        need(probe.get('binary_sha256')==expected and probe.get('allocator')=='mimalloc' and probe.get('observed_mimalloc_stats') is True,'application/installer allocator probe mismatch')
        need(sha(ROOT/probe['stats_evidence'])==probe['stats_sha256'],'mimalloc stats evidence changed')
        need(observed_stats((ROOT/probe['stats_evidence']).read_text()),'mimalloc statistics do not show active allocations')
    benchmark=record.get('native_comparison',{})
    need(benchmark.get('rounds',0)>=5 and benchmark.get('equal_document_results') is True,'equivalent multi-round allocator comparison missing')
    measurements=benchmark.get('measurements',{})
    need(set(measurements)=={'system','mimalloc'},'allocator comparison variants missing')
    expected=None
    for allocator,rounds in measurements.items():
        need(len(rounds)==benchmark['rounds'],'allocator comparison rounds missing')
        need([row['round'] for row in rounds]==list(range(benchmark['rounds'])),'allocator round sequence changed')
        for row in rounds:
            workload=row['workload'];usage=row['usage']
            need(workload['allocator']==allocator and workload['completed_documents']==benchmark['threads']*benchmark['jobs_per_thread'] and workload['source_preserved'],'allocator comparison workload mismatch')
            need(workload['elapsed_nanos']>0 and usage['max_rss_kib']>0,'allocator measurement missing')
            equal=tuple(workload[key] for key in ['input_sha256','output_digest','total_output_bytes','completed_documents'])
            if expected is None:expected=equal
            need(expected==equal,'allocator comparison document results differ')
        need(benchmark['medians'][allocator]=={'elapsed_nanos':statistics.median(row['workload']['elapsed_nanos'] for row in rounds),'max_rss_kib':statistics.median(row['usage']['max_rss_kib'] for row in rounds)},'allocator comparison medians changed')
    base=benchmark['medians']['system'];candidate=benchmark['medians']['mimalloc']
    need(candidate['elapsed_nanos']<=base['elapsed_nanos']*MAX_TIME_RATIO and candidate['max_rss_kib']<=max(base['max_rss_kib']*MAX_RSS_RATIO,base['max_rss_kib']+MAX_RSS_EXTRA_KIB),'musl allocator performance regression')
    return record


def run(args):
    need(5<=args.rounds<=15 and 1<=args.threads<=16 and 1<=args.jobs<=256,'invalid allocator comparison bounds')
    need(hasattr(os,'wait4'),'Linux wait4 is required to record per-child peak RSS')
    provenance=check_toolchain(args.parent,args.builder,args.host_gcc)
    before=source_revision()
    artifacts={arch:verify_build(args.build_report,arch) for arch in ARCHES}
    build_sha=sha(args.build_report)
    checkers={name:sha(ROOT/name) for name in CHECKERS}
    directory=DEFAULT_REPORT.parent
    directory.mkdir(parents=True,exist_ok=True)
    preserve_prior_report()
    record={'schema_version':1,'status':'running','production_release':False,'source_revision':before,
            'cargo_lock_sha256':sha(ROOT/'Cargo.lock'),'build_report_sha256':build_sha,'checkers_sha256':checkers,'architectures':[]}
    DEFAULT_REPORT.write_text(json.dumps(record,indent=2)+'\n')
    env=clean_env()
    env.update(CARGO_NET_OFFLINE='true',CC=str(args.host_gcc/'bin/gcc'),CXX=str(args.host_gcc/'bin/g++'),RUSTC=provenance['compilers']['rustc']['path'])
    env.setdefault('CARGO_HOME',str(ROOT/'test-runtime/cargo-home'))
    env.setdefault('CCACHE_DIR',str(ROOT/'test-runtime/ccache'))
    for name in ['RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','RUSTC_BOOTSTRAP','CARGO_ENCODED_RUSTFLAGS']:
        env.pop(name,None)
    env['CARGO_TARGET_DIR']=str(args.build_report.parent/'target')
    record['allocator_dependencies']=allocator_inputs(env)
    comparisons={}
    smoke_reference=None
    for arch in ARCHES:
        artifact=artifacts[arch]
        target,_,triple=ARCHES[arch]
        prefix=args.builder/triple/'bin'/triple
        row={'architecture':arch,'executor':'native' if arch=='x86_64' else 'qemu-user-aarch64'}
        for name,binary,expected in [('application',Path(artifact['binary']),'lomcp'),('installer',Path(artifact['installer']['binary']),'lomcp-install')]:
            probe_env=clean_env();probe_env.update(MIMALLOC_SHOW_STATS='1',MIMALLOC_VERBOSE='1')
            command=[*invocation(binary,arch,args.qemu),'--version']
            probe=subprocess.run(command,env=probe_env,cwd=ROOT,capture_output=True,text=True,timeout=60,check=True)
            version=json.loads(probe.stdout)
            # mi_stats_print includes both the allocator identity and heap totals.
            observed=observed_stats(probe.stderr)
            need(version['name']==expected and version.get('allocator')=='mimalloc' and observed,'musl binary did not demonstrate active mimalloc')
            stats=directory/f'{arch}-{name}-stats.txt';stats.write_text(probe.stderr)
            row[name]={'binary_sha256':sha(binary),'allocator':version['allocator'],'observed_mimalloc_stats':True,
                       'command':command,'stats_evidence':str(stats.relative_to(ROOT)),'stats_sha256':sha(stats)}
        key=target.replace('-','_')
        env.update({'CC_'+key:str(prefix)+'-gcc','CXX_'+key:str(prefix)+'-g++','AR_'+key:str(prefix)+'-ar',
                    'CARGO_TARGET_'+key.upper()+'_LINKER':str(prefix)+'-gcc','RUSTFLAGS':'-C target-feature=+crt-static'})
        command=['cargo','+1.98.1','build','--offline','--locked','--release','--jobs','2','--target',target,'-p','lomcp-cli',
                 '--example','allocator_system','--example','allocator_mimalloc']
        subprocess.run(command,cwd=ROOT,env=env,check=True)
        probes={}
        for allocator in ['system','mimalloc']:
            binary=args.build_report.parent/'target'/target/'release/examples'/('allocator_'+allocator)
            details=verify_elf(binary,arch,Path(str(prefix)+'-readelf'))
            smoke=subprocess.run([*invocation(binary,arch,args.qemu),'2','2'],env=clean_env(),cwd=ROOT,capture_output=True,text=True,timeout=180,check=True)
            result=json.loads(smoke.stdout)
            need(result['allocator']==allocator and result['completed_documents']==4 and result['source_preserved'],'allocator DOCX functional probe failed')
            equal={key:result[key] for key in ['input_sha256','output_digest','total_output_bytes','completed_documents']}
            if smoke_reference is None:smoke_reference=equal
            need(equal==smoke_reference,'allocator/architecture document results differ')
            probes[allocator]={**details,'binary':str(binary),'functional':result}
            if arch=='x86_64':comparisons[allocator]=binary
        row['document_workloads']=probes
        record['architectures'].append(row)
    measurements={'system':[],'mimalloc':[]}
    expected=None
    # Warm both paths before alternating the order for every measured round.
    for binary in comparisons.values():
        subprocess.run([str(binary),str(args.threads),'2'],cwd=ROOT,env=clean_env(),capture_output=True,check=True,timeout=180)
    for round_index in range(args.rounds):
        order=['system','mimalloc'] if round_index%2==0 else ['mimalloc','system']
        for allocator in order:
            begin=time.perf_counter_ns()
            result,usage=measure([str(comparisons[allocator]),str(args.threads),str(args.jobs)],directory)
            wall_ns=time.perf_counter_ns()-begin
            need(result['allocator']==allocator and result['completed_documents']==args.threads*args.jobs and result['source_preserved'],'measured document workload incomplete')
            equal={key:result[key] for key in ['input_sha256','output_digest','total_output_bytes','completed_documents']}
            if expected is None:expected=equal
            need(equal==expected,'native comparison changed document results')
            need(result['elapsed_nanos']>0 and usage['max_rss_kib']>0,'invalid native measurement')
            measurements[allocator].append({'round':round_index,'order':order.index(allocator),'process_wall_nanos':wall_ns,'workload':result,'usage':usage})
        print(f'allocator native comparison round {round_index+1}/{args.rounds}: passed',flush=True)
    medians={name:{'elapsed_nanos':statistics.median(r['workload']['elapsed_nanos'] for r in rows),
                   'max_rss_kib':statistics.median(r['usage']['max_rss_kib'] for r in rows)} for name,rows in measurements.items()}
    need(before==source_revision() and build_sha==sha(args.build_report) and checkers=={name:sha(ROOT/name) for name in CHECKERS},'allocator inputs changed while verifying')
    passed=medians['mimalloc']['elapsed_nanos']<=medians['system']['elapsed_nanos']*MAX_TIME_RATIO and medians['mimalloc']['max_rss_kib']<=max(medians['system']['max_rss_kib']*MAX_RSS_RATIO,medians['system']['max_rss_kib']+MAX_RSS_EXTRA_KIB)
    record.update(status='passed' if passed else 'failed',recorded_at=datetime.now(timezone.utc).isoformat(),toolchain=provenance,
        qemu={'sha256':sha(args.qemu),'version':subprocess.check_output([str(args.qemu),'--version'],text=True).splitlines()[0]},
        native_comparison={'rounds':args.rounds,'threads':args.threads,'jobs_per_thread':args.jobs,'equal_document_results':True,'measurements':measurements,'medians':medians,
            'guardrails':{'max_mimalloc_over_system_elapsed':MAX_TIME_RATIO,'max_rss_ratio':MAX_RSS_RATIO,'max_rss_extra_kib':MAX_RSS_EXTRA_KIB},
            'system_over_mimalloc_elapsed_ratio':medians['system']['elapsed_nanos']/medians['mimalloc']['elapsed_nanos'],
            'mimalloc_over_system_rss_ratio':medians['mimalloc']['max_rss_kib']/medians['system']['max_rss_kib'],
            'scope':'one synthetic business DOCX workload on this native x64 host; not a universal performance claim; ARM QEMU only validates functionality'})
    DEFAULT_REPORT.write_text(json.dumps(record,ensure_ascii=False,indent=2)+'\n')
    need(passed,'musl allocator workload regressed; full measurements retained')
    for arch in ARCHES:check_report(DEFAULT_REPORT,args.build_report,arch)
    print('musl mimalloc: static application/installer probes, dual-architecture DOCX results and native comparison passed')


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-report',type=Path,default=ROOT/'test-results/offline-build/application-build.json')
    parser.add_argument('--parent',type=Path,default=Path(os.environ.get('LOMCP_DOC_GRAPH_SOURCE',str(ROOT.parent))))
    parser.add_argument('--builder',type=Path,default=Path('/base-devp/rust-builder-linux-musl-14.2.0'))
    parser.add_argument('--host-gcc',type=Path,default=Path('/usr/local/gcc-14.2.0'))
    parser.add_argument('--qemu',type=Path,default=Path(os.environ.get('LOMCP_QEMU_AARCH64',str(ROOT/'test-runtime/tools/qemu-aarch64-static'))))
    parser.add_argument('--rounds',type=int,default=7)
    parser.add_argument('--threads',type=int,default=4)
    parser.add_argument('--jobs',type=int,default=32)
    try:
        run(parser.parse_args())
    except BaseException as error:
        if DEFAULT_REPORT.is_file():
            failed=json.loads(DEFAULT_REPORT.read_text())
            failed.update(status='failed',failure_type=type(error).__name__)
            DEFAULT_REPORT.write_text(json.dumps(failed,ensure_ascii=False,indent=2)+'\n')
        raise
