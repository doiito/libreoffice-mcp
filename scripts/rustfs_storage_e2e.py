#!/usr/bin/env python3
"""Run real MCP lifecycle against an isolated bucket in an existing container.

Reads only named S3 credential variables from the named container, never its
full environment. Credentials stay in a private ignored test-runtime file.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import tempfile
import time
import urllib.error
import uuid

import anyio
from s3_reference import S3Reference
from document_lifecycle_e2e import run

ROOT = Path(__file__).resolve().parents[1]
PROVIDERS = {
    "rustfs": ("rustfs-server",9900,"RUSTFS_ACCESS_KEY","RUSTFS_SECRET_KEY"),
    "minio": ("label-studio-1220-minio-1",9000,"MINIO_ROOT_USER","MINIO_ROOT_PASSWORD"),
}

@contextmanager
def pinned_server(server):
    base=ROOT/"test-runtime/s3-test-binaries"
    base.mkdir(parents=True,exist_ok=True,mode=0o700)
    with tempfile.TemporaryDirectory(dir=base,prefix="binary-") as temporary:
        target=Path(temporary)/"lomcp"
        # Copy from one open file so Cargo replacing its pathname cannot mix
        # a running service with a different native worker revision.
        with server.open("rb") as source,target.open("xb") as output:
            shutil.copyfileobj(source,output,length=1024*1024)
        target.chmod(0o700)
        yield target.resolve()

@contextmanager
def acceptance(provider):
    container,port,user_key,secret_key = PROVIDERS[provider]
    container=os.environ.get("LOMCP_TEST_"+provider.upper()+"_CONTAINER",container)
    template = '{{range .Config.Env}}{{if or (eq (index (split . "=") 0) "'+user_key+'") (eq (index (split . "=") 0) "'+secret_key+'")}}{{println .}}{{end}}{{end}}'
    found = subprocess.run(["docker","inspect","--format",template,container],capture_output=True,text=True,check=False)
    if found.returncode:
        raise RuntimeError("named acceptance container credentials could not be read; no environment values logged")
    values = dict(line.split("=",1) for line in found.stdout.splitlines() if "=" in line)
    if not values.get(user_key) or not values.get(secret_key):
        raise RuntimeError("named S3 credential variables are not configured in acceptance container")
    base = ROOT/"test-runtime/s3-acceptance"
    base.mkdir(parents=True,exist_ok=True,mode=0o700)
    with tempfile.TemporaryDirectory(dir=base,prefix=provider+"-") as temporary:
        credentials = Path(temporary)/"credentials.json"
        fd = os.open(credentials,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600)
        with os.fdopen(fd,"w") as out:
            json.dump({"access_key_id":values[user_key],"secret_access_key":values[secret_key]},out)
        # Never reuse or adopt an existing business bucket, even on collision.
        config = {"backend":"s3","endpoint":f"http://127.0.0.1:{port}",
                  "bucket":"lomcp-accept-"+uuid.uuid4().hex[:24],"region":"us-east-1",
                  "prefix":"runs/"+uuid.uuid4().hex,"credentials_file":str(credentials),
                  "allow_http":True,"timeout_secs":10}
        reference = S3Reference(config)
        for attempt in range(50):
            try:
                reference.request("HEAD")
                break
            except (urllib.error.URLError,ConnectionError,TimeoutError):
                if attempt==49: raise RuntimeError("acceptance S3 service did not become reachable") from None
                time.sleep(0.2)
        status,_,_ = reference.request("PUT")
        if status != 200:
            raise RuntimeError("could not create a fresh acceptance bucket; status "+str(status))
        try:
            probe=config["prefix"]+"/.lomcp-storage/conditional-probe"
            if reference.request("PUT",probe,data=b"first",headers={"If-None-Match":"*"})[0]!=200:
                raise RuntimeError("S3 conditional create was not accepted")
            if reference.request("PUT",probe,data=b"overwrite",headers={"If-None-Match":"*"})[0]!=412:
                raise RuntimeError("S3 conditional create failed to reject an existing object")
            if reference.get(".lomcp-storage/conditional-probe")!=b"first":
                raise RuntimeError("S3 conditional create changed the original object")
            if reference.request("DELETE",probe)[0] not in {200,204}:
                raise RuntimeError("acceptance conditional probe cleanup failed")
            reference.conditional_create_verified=True
            yield config,reference
        finally:
            # Only keys under our random prefix in the newly created bucket.
            for key in reference.objects():
                code,_,_ = reference.request("DELETE",key)
                if code not in {200,204}: raise RuntimeError("acceptance object cleanup failed")
            code,_,_ = reference.request("DELETE")
            if code not in {200,204}: raise RuntimeError("acceptance bucket cleanup failed")

def main(args):
    report=ROOT/("test-results/s3-storage/"+args.provider+"-lifecycle.json")
    report.parent.mkdir(parents=True,exist_ok=True)
    report.write_text(json.dumps({"status":"running","provider":args.provider,"server_sha256":hashlib.sha256(args.server.read_bytes()).hexdigest()})+"\n")
    with acceptance(args.provider) as (config,reference):
        args.storage=config;args.storage_reference=reference
        anyio.run(run,args)
    result=json.loads(report.read_text());result["isolated_bucket_removed"]=True
    report.write_text(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
    # A deployment owns its namespace. The separate block workspace must use
    # its own bucket/prefix, never share the lifecycle deployment's storage.
    from template_blocks_e2e import run as blocks_run
    with acceptance(args.provider) as (config,reference):
        args.storage=config;args.storage_reference=reference
        anyio.run(blocks_run,args)
    from image_injection_e2e import run as images_run
    with acceptance(args.provider) as (config,reference):
        args.storage=config;args.storage_reference=reference
        anyio.run(images_run,args)
    from template_lists_e2e import run as lists_run
    with acceptance(args.provider) as (config,reference):
        args.storage=config;args.storage_reference=reference
        anyio.run(lists_run,args)
    from inline_edit_e2e import run as inline_run
    with acceptance(args.provider) as (config,reference):
        args.storage=config;args.storage_reference=reference
        anyio.run(inline_run,args)

    from block_edit_e2e import run as block_edit_run
    with acceptance(args.provider) as (config,reference):
        args.storage=config;args.storage_reference=reference
        anyio.run(block_edit_run,args)

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider",choices=[*PROVIDERS,"all"],required=True)
    parser.add_argument("--server",type=Path,default=ROOT/"target/debug/lomcp")
    parser.add_argument("--with-faults",action="store_true",help="also run real S3 cancellation/GC/restart faults")
    args=parser.parse_args();args.server=args.server.resolve(strict=True)
    if args.provider=="all":
        selected=[argparse.Namespace(**{**vars(args),"provider":provider}) for provider in PROVIDERS]
    else: selected=[args]
    with pinned_server(args.server) as binary:
        for item in selected:
            item.server=binary
            main(item)
            if args.with_faults:
                from s3_fault_e2e import main as fault_main
                fault_main(item)
