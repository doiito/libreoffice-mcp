#!/usr/bin/env python3
"""Build real suggestion test executables with the parent toolchain; run ARM under QEMU."""
import argparse
from datetime import datetime,timezone
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

from offline_release import ROOT,ARCHES,check_toolchain,verify_elf,need,sha
from llm_quality_gate import inputs,source_revision,validate

TESTS={'policy_plan','provider_http','provider_receipts','quality'}


def run(args):
    provenance=check_toolchain(args.parent,args.builder,args.host_gcc)
    source=inputs();revision=source_revision()
    checkers={name:sha(ROOT/name) for name in ["scripts/verify_llm_component_arch.py","scripts/llm_quality_gate.py"]}
    env=dict(os.environ,CARGO_NET_OFFLINE='true',CARGO_TARGET_DIR=str(ROOT/'test-runtime/llm-component-target'),
             CC=str(args.host_gcc/'bin/gcc'),CXX=str(args.host_gcc/'bin/g++'),RUSTC=provenance['compilers']['rustc']['path'])
    env.setdefault('CARGO_HOME',str(ROOT/'test-runtime/cargo-home'))
    env.setdefault('CCACHE_DIR',str(ROOT/'test-runtime/ccache'))
    for name in ['RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','RUSTC_BOOTSTRAP','CARGO_ENCODED_RUSTFLAGS']:
        env.pop(name,None)
    result_path=ROOT/'test-results/llm-suggestions/architectures.json'
    result_path.parent.mkdir(parents=True,exist_ok=True)
    if result_path.exists():
        history=result_path.parent/'history'/sha(result_path)
        history.mkdir(parents=True,exist_ok=True)
        for path in [result_path,*result_path.parent.glob('quality-*.json')]:
            shutil.copyfile(path,history/path.name)
    directory=result_path.parent/'verifications'/revision/datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%f')
    directory.mkdir(parents=True,exist_ok=False)
    record={'schema_version':1,'status':'running','scope':'suggestion policies, private Provider receipt components and real HTTP; complete durable audit/cache/MCP remain pending',
            'source_revision':revision,'source_sha256':source,'checkers_sha256':checkers,'architectures':[],'production_release':False,'toolchain':provenance}
    result_path.write_text(json.dumps(record,indent=2)+'\n')
    try:
        for arch in list(ARCHES) if args.arch=='all' else [args.arch]:
            target,_,triple=ARCHES[arch];prefix=args.builder/triple/'bin'/triple;key=target.replace('-','_')
            quality_path=directory/f'quality-{arch}.json'
            env.update({'CC_'+key:str(prefix)+'-gcc','CXX_'+key:str(prefix)+'-g++','AR_'+key:str(prefix)+'-ar',
                        'CARGO_TARGET_'+key.upper()+'_LINKER':str(prefix)+'-gcc','RUSTFLAGS':'-C target-feature=+crt-static',
                        'LOMCP_LLM_QUALITY_REPORT':str(quality_path)})
            command=['cargo','+1.98.1','test','-p','lomcp-suggest','--tests','--no-run','--release','--offline','--locked','--jobs','2','--target',target,'--message-format=json']
            completed=subprocess.run(command,cwd=ROOT,env=env,text=True,stdout=subprocess.PIPE,check=True)
            binaries=[]
            for line in completed.stdout.splitlines():
                item=json.loads(line)
                if item.get('reason')!='compiler-artifact' or not item.get('executable') or item['target']['name'] not in TESTS:continue
                binary=Path(item['executable']);artifact=verify_elf(binary,arch,Path(str(prefix)+'-readelf'))
                digest=sha(binary);fixed=ROOT/'test-runtime/acceptance-binaries'/digest/'test-program'
                fixed.parent.mkdir(parents=True,exist_ok=True,mode=0o700)
                if not fixed.exists():
                    shutil.copyfile(binary,fixed);fixed.chmod(0o700)
                need(sha(fixed)==digest,'fixed component program changed')
                invocation=[str(fixed)]
                if arch=='aarch64':
                    need(args.qemu.is_file(),'provide the reviewed QEMU user emulator')
                    invocation.insert(0,str(args.qemu))
                executed=subprocess.run(invocation,cwd=ROOT,env=env,text=True,capture_output=True,timeout=180)
                log=directory/(arch+'-'+item['target']['name']+'.log');log.write_text(executed.stdout+executed.stderr)
                print(executed.stdout,end='',flush=True)
                counts=re.search(r'test result: ok\. (\d+) passed; 0 failed; 0 ignored;',executed.stdout)
                need(executed.returncode==0 and counts and int(counts[1])>0,'suggestion target tests failed: '+str(log.relative_to(ROOT)))
                artifact.update(test=item['target']['name'],binary=str(fixed),command=invocation,status='passed',
                                passed_tests=int(counts[1]),log=str(log.relative_to(ROOT)),log_sha256=sha(log))
                binaries.append(artifact)
            need({item['test'] for item in binaries}==TESTS and len(binaries)==len(TESTS),'missing/duplicate real suggestion test executables')
            quality=json.loads(quality_path.read_text());need(validate(quality),'target quality evidence is stale')
            need(quality['compiled_target']==target and quality['compiled_profile']=='release','quality target/profile binding mismatch')
            record['architectures'].append({'architecture':arch,'executor':'native' if arch=='x86_64' else 'qemu-user-aarch64',
                'build_command':command,'tests':binaries,'quality':{'evidence':str(quality_path.relative_to(ROOT)),'sha256':sha(quality_path)}})
        need(inputs()==source and all(sha(ROOT/name)==value for name,value in checkers.items()),'suggestion sources/checkers changed during target verification')
        for item in record['architectures']:
            shutil.copyfile(ROOT/item['quality']['evidence'],result_path.parent/('quality-'+item['architecture']+'.json'))
        record.update(status='passed',toolchain=provenance,
                  qemu=None if args.arch=='x86_64' else {'sha256':sha(args.qemu),'version':subprocess.check_output([str(args.qemu),'--version'],text=True).splitlines()[0]},
                  paid_cloud_calls=0,arm_hardware_required=False)
    except BaseException:
        record['status']='failed';raise
    finally:
        record['recorded_at']=datetime.now(timezone.utc).isoformat()
        (directory/'result.json').write_text(json.dumps(record,indent=2)+'\n')
        result_path.write_text(json.dumps(record,indent=2)+'\n')
    print('suggestion component dual architecture: passed')


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--parent',type=Path,default=Path(os.environ.get('LOMCP_DOC_GRAPH_SOURCE',str(ROOT.parent))))
    parser.add_argument('--builder',type=Path,default=Path('/base-devp/rust-builder-linux-musl-14.2.0'))
    parser.add_argument('--host-gcc',type=Path,default=Path('/usr/local/gcc-14.2.0'))
    parser.add_argument('--qemu',type=Path,default=Path(os.environ.get('LOMCP_QEMU_AARCH64',str(ROOT/'test-runtime/tools/qemu-aarch64-static'))))
    parser.add_argument('--arch',choices=['all',*ARCHES],default='all')
    run(parser.parse_args())
