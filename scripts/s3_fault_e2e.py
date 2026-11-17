#!/usr/bin/env python3
"""Real MCP/S3 failure recovery with a controlled acceptance-only proxy.

Direct RustFS/MinIO compatibility is tested separately. This proxy re-signs
upstream requests; it tests persistence/fencing, not SigV4 interoperability.
"""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import json
from pathlib import Path
import socket
import sqlite3
import tempfile
import time
import threading
import urllib.parse

import anyio
from agent_e2e import prepare,require
from document_lifecycle_e2e import DocumentAgent,Client,StdioServerParameters
from rustfs_storage_e2e import acceptance,PROVIDERS,ROOT,pinned_server
from word_samples_e2e import download
from service_diagnostics import ServiceProcessFailure


class FaultProxy:
    def __init__(self,reference):
        self.reference=reference
        self.hold=False;self.drop=False;self.block_delete=False
        self.drop_delete_ack=False;self.delete_acks_dropped=0
        self.block_markers=False;self.drop_marker_ack=False;self.marker_acks_dropped=0
        self.marker_puts=0
        self.blocked_keys=set();self.fenced_keys=set();self.deleted_fences=0
        self.drop_cas=False;self.block_cas_put=False;self.late_cas=None
        self.hold_cas_verify=False;self.cas_verify_key=None
        self.cas_entered=threading.Event();self.cas_release=threading.Event()
        self.race_original_on_marker=None
        self.entered=threading.Event();self.release=threading.Event()
        self.late=None;self.failed_deletes=0
        self.events=[];self.budget_trace=[];self.tracing_budget=False
        self.delay_outputs_seconds=0;self.delay_output_keys=set();self.delay_count=0;self.choose_slow_output=False
        self.delay_entered=threading.Event();self.delay_release=threading.Event()
        state=self
        class Handler(BaseHTTPRequestHandler):
            protocol_version="HTTP/1.1"
            def log_message(self,*_args): pass
            def do_GET(self): self.handle_s3()
            def do_PUT(self): self.handle_s3()
            def do_HEAD(self): self.handle_s3()
            def do_DELETE(self): self.handle_s3()
            def handle_s3(self):
                url=urllib.parse.urlsplit(self.path)
                path=urllib.parse.unquote(url.path).lstrip("/")
                bucket,sep,key=path.partition("/")
                require(bucket==state.reference.bucket and sep and key.startswith(state.reference.prefix+"/"),"proxy request stays inside its acceptance prefix")
                size=int(self.headers.get("Content-Length","0"))
                require(0<=size<=2*1024*1024,"fault fixture request byte bound")
                body=self.rfile.read(size)
                headers={name:self.headers[name] for name in ["Range","If-Match","If-None-Match"] if name in self.headers}
                output="/outputs/" in key
                cas="/cas/" in key
                marker=body.startswith(b"LOMCP_OBJECT_FENCE/v1\n")
                if output and state.tracing_budget and len(state.budget_trace)<200:
                    state.budget_trace.append([self.command,hashlib.sha256(key.encode()).hexdigest()[:8],round(time.monotonic(),3),marker])
                if marker and self.command=="PUT": state.marker_puts+=1
                if len(state.events)<200: state.events.append(self.command+" "+("output" if output else "cas" if "/cas/" in key else "owner"))
                if output and self.command=="PUT" and not marker and state.drop:
                    state.drop=False;state.late=(key,body,headers);state.entered.set()
                    self.close_connection=True
                    self.connection.shutdown(socket.SHUT_RDWR)
                    self.connection.close();return
                if cas and self.command=="PUT" and state.drop_cas:
                    state.drop_cas=False;state.late_cas=(key,body,headers)
                    self.close_connection=True;self.connection.shutdown(socket.SHUT_RDWR);self.connection.close();return
                if output and self.command=="PUT" and state.hold:
                    state.hold=False;state.entered.set()
                    require(state.release.wait(10),"test releases the held publication")
                if output and self.command=="GET" and state.delay_outputs_seconds and (not state.delay_output_keys or key in state.delay_output_keys):
                    if state.choose_slow_output:
                        state.delay_output_keys={key};state.choose_slow_output=False
                    state.delay_count+=1;state.delay_entered.set()
                    state.delay_release.wait(state.delay_outputs_seconds)
                if cas and self.command=="GET" and state.hold_cas_verify and key==state.cas_verify_key:
                    state.hold_cas_verify=False;state.cas_entered.set()
                    require(state.cas_release.wait(10),"test releases held CAS verification")
                if marker and self.command=="PUT" and state.race_original_on_marker:
                    original_key,original_body,original_headers=state.race_original_on_marker
                    require(original_key==key,"late original races only its own marker")
                    require(state.reference.request("PUT",key,data=original_body,headers=original_headers)[0]==200,"original wins conditional-create race")
                    state.race_original_on_marker=None
                if output and self.command=="DELETE" and key in state.fenced_keys: state.deleted_fences+=1
                if key in state.blocked_keys or (marker and state.block_markers) or (cas and self.command=="PUT" and state.block_cas_put):
                    code,returned,data=503,{},b""
                elif output and self.command=="DELETE" and state.block_delete:
                    state.failed_deletes+=1
                    code,returned,data=503,{},b""
                else:
                    code,returned,data=state.reference.request(self.command,key,data=body,
                        headers=headers,query=dict(urllib.parse.parse_qsl(url.query)),limit=2*1024*1024)
                if cas and self.command=="PUT" and code==200: state.cas_verify_key=key
                if marker and self.command=="PUT" and code==200:
                    state.fenced_keys.add(key)
                    if state.drop_marker_ack:
                        state.drop_marker_ack=False;state.marker_acks_dropped+=1
                        self.close_connection=True;self.connection.shutdown(socket.SHUT_RDWR);self.connection.close();return
                if output and self.command=="DELETE" and code in {200,204} and state.drop_delete_ack:
                    state.drop_delete_ack=False;state.delete_acks_dropped+=1
                    state.blocked_keys.add(key)
                    self.close_connection=True;self.connection.shutdown(socket.SHUT_RDWR);self.connection.close();return
                self.send_response(code)
                if len(state.events)<200: state.events.append("response "+str(code))
                allowed={"content-length","content-type","etag","content-range","last-modified","x-amz-version-id"}
                for name,value in returned.items():
                    if name.lower() in allowed: self.send_header(name,value)
                if not any(name.lower()=="content-length" for name in returned): self.send_header("Content-Length",str(len(data)))
                self.send_header("Connection","close");self.end_headers()
                if self.command!="HEAD":
                    try: self.wfile.write(data)
                    except (BrokenPipeError,ConnectionResetError): pass
                self.close_connection=True
        self.server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
        self.thread=threading.Thread(target=self.server.serve_forever,daemon=True)
        self.thread.start()
        self.endpoint="http://127.0.0.1:"+str(self.server.server_port)
    def close(self):
        self.release.set();self.cas_release.set();self.delay_release.set();self.server.shutdown();self.server.server_close();self.thread.join(5)
        require(not self.thread.is_alive(),"fault proxy terminates")


def configure(path,storage):
    with path.open("a") as out:
        out.write("\n[storage]\n")
        for key,value in storage.items(): out.write(key+" = "+json.dumps(value)+"\n")

def scalar(workspace,sql,params=()):
    with sqlite3.connect(workspace/"state/jobs.db") as db: return db.execute(sql,params).fetchone()[0]

sqlite_scalar = scalar

async def until(predicate,message):
    for _ in range(300):
        if predicate(): return
        await anyio.sleep(0.02)
    raise RuntimeError(message)

def creation(name,key):
    return {"op":"create","name":name,"document":{"body":[{"kind":"paragraph","runs":[{"text":"immutable source"}]}]},"mode":"async","idempotency_key":key}

async def status(agent,job):
    for _ in range(300):
        value=await agent.call("lo_job",{"op":"status","job_id":job})
        if value["state"] in {"succeeded","failed","cancelled","expired"}: return value
        await anyio.sleep(0.02)
    raise RuntimeError("job did not reach a terminal state")

async def reject_start(server,config,secrets):
    from s3_budget_cases import service_env
    with anyio.fail_after(15):
        result=await anyio.run_process([str(server),"serve","--config",str(config)],input=b"",check=False,env=service_env())
    require(result.returncode!=0,"invalid storage identity/unresolved publication refuses startup")
    require(all(secret.encode() not in result.stdout+result.stderr for secret in secrets),"startup errors redact credentials")

async def workflow(args,storage,reference,proxy,base,metadata=None):
    workspace,config=prepare(base)
    scalar = sqlite_scalar if metadata is None else lambda _workspace,sql,params=(): metadata.scalar(sql,params)
    storage={**storage,"endpoint":proxy.endpoint,"timeout_secs":3}
    configure(config,storage)
    if metadata is not None: metadata.configure(config)
    params=StdioServerParameters(command=str(args.server),args=["serve","--config",str(config)])
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        _,saved=await agent.submit("lo_document",creation("retained.docx","retained"))
        persistent=saved["document"]["file"]
        original=await download(client,saved)
        fills=await agent.batch("contract.docx",[{"id":"expiry","values":{"name":"test","amount":"1"}}])
        require(fills[0]["state"]=="succeeded","create a normal expiring draft")
        expired=fills[0]["artifact"]["id"]
        proxy.hold=True;proxy.block_delete=True
        request=await agent.call("lo_document",creation("cancelled.docx","cancelled"))
        require(await anyio.to_thread.run_sync(proxy.entered.wait,5),"publication reached held PUT")
        await agent.call("lo_job",{"op":"cancel","job_id":request["job_id"]})
        proxy.release.set()
        await until(lambda:proxy.failed_deletes>0,"cancelled publication attempted cleanup")
        require((await status(agent,request["job_id"]))["state"]=="cancelled","cancellation wins over delayed upload commit")
        require(scalar(workspace,"SELECT count(*) FROM documents")==1,"cancelled upload cannot register a file")
        require(scalar(workspace,"SELECT count(*) FROM storage_publications")==1,"failed cleanup retains the publication reservation")
    proxy.block_delete=False
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(scalar(workspace,"SELECT count(*) FROM storage_publications")==0,"restart verifies and deletes the orphan before readiness")
        require(await download(client,{"artifact":persistent["artifact"]})==original,"recovery preserves the registered saved file")
        proxy.entered.clear();proxy.release.clear();proxy.hold=True;proxy.drop_delete_ack=True
        request=await agent.call("lo_document",creation("lost-delete-ack.docx","lost-delete-ack"))
        require(await anyio.to_thread.run_sync(proxy.entered.wait,5),"second publication reaches held PUT")
        await agent.call("lo_job",{"op":"cancel","job_id":request["job_id"]});proxy.release.set()
        await until(lambda:proxy.delete_acks_dropped==1,"remote DELETE committed before its acknowledgement was lost")
        require(scalar(workspace,"SELECT count(*) FROM storage_publications WHERE state='aborting'")==1,"durable abort marker fences completion while deletion confirmation is unknown")
    proxy.blocked_keys.clear()
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(scalar(workspace,"SELECT count(*) FROM storage_publications")==0,"a lost DELETE ack is recoverable because the original PUT was already confirmed")
        proxy.entered.clear();proxy.drop=True;proxy.block_markers=True
        request=await agent.call("lo_document",creation("unknown.docx","unknown"))
        failed=await status(agent,request["job_id"])
        require(failed["state"]=="failed" and failed["error_code"]=="STORAGE_UNCERTAIN" and failed["attempt"]==1,"unknown publication is explicit and never retried")
        require(scalar(workspace,"SELECT count(*) FROM storage_publications")==1,"404 does not discard the remote write reservation")
        require(scalar(workspace,"SELECT count(*) FROM documents")==1,"unknown write has no document success")
    secrets=list(reference.credentials.values())
    await reject_start(args.server,config,secrets)
    require(scalar(workspace,"SELECT count(*) FROM storage_publications")==1,"unconfirmed fence retains unknown write evidence")
    require(scalar(workspace,"SELECT count(*) FROM object_fences WHERE state='installing'")==1,"fence intent is durable before marker requests")
    key,body,headers=proxy.late
    proxy.block_markers=False;proxy.drop_marker_ack=True
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(scalar(workspace,"SELECT count(*) FROM storage_publications")==0,"restart seals a permanent fence even when the original PUT never arrived")
        code,_,marker=reference.request("GET",key)
        require(code==200 and marker.startswith(b"LOMCP_OBJECT_FENCE/v1\n"),"permanent marker occupies the original output key")
        require(proxy.marker_acks_dropped==1,"lost marker acknowledgement reconciled by exact-byte observation")
        require(reference.request("PUT",key,data=body,headers=headers)[0]==412,"late original conditional PUT cannot overwrite the permanent marker")
        require(reference.request("GET",key)[2]==marker,"late original never changes the marker")
        require(scalar(workspace,"SELECT count(*) FROM object_fences WHERE state='sealed'")==1,"sealed fence remains outside normal artifact TTL")
        require((await agent.call("lo_document",{"op":"open","document_id":persistent["id"]}))["file"]==persistent,"automatic recovery preserves saved file version")
        # Corrupt only our test-created output, never a shared template.
        artifact=persistent["artifact"]
        object_key=storage["prefix"]+"/tenants/local/outputs/"+artifact["id"]
        require(reference.request("PUT",object_key,data=b"corrupt")[0]==200,"inject controlled stored-byte corruption")
        response=await agent.call("lo_document",{"op":"info","input":persistent["id"],"mode":"async"})
        require((await status(agent,response["job_id"]))["error_code"]=="STORAGE_INTEGRITY","corrupt input never reaches document processing")
        require(reference.request("PUT",object_key,data=original)[0]==200,"restore acceptance output")
        require(await download(client,{"artifact":artifact})==original,"restored object validates")
    # Expire an unpinned draft while deliberately failing remote DELETE.
    if metadata is not None: metadata.expire_artifact(expired)
    else:
        with sqlite3.connect(workspace/"state/jobs.db") as db: db.execute("UPDATE artifacts SET expires_at=0 WHERE id=?",(expired,))
    proxy.block_delete=True
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        await until(lambda:scalar(workspace,"SELECT count(*) FROM artifact_deletions WHERE id=?",(expired,))==1,"GC outbox survives failed remote deletion")
        require(scalar(workspace,"SELECT count(*) FROM artifacts WHERE id=?",(expired,))==1,"failed DELETE retains charged artifact metadata")
        require(await download(client,{"artifact":persistent["artifact"]})==original,"GC failure preserves pinned document")
    proxy.block_delete=False
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        await until(lambda:scalar(workspace,"SELECT count(*) FROM artifacts WHERE id=?",(expired,))==0,"GC retry confirms delete and releases metadata")
        require(reference.request("GET",storage["prefix"]+"/tenants/local/outputs/"+expired)[0]==404,"GC deletion is remote, not only local")
    foreign=base/"foreign";foreign.mkdir(mode=0o700)
    _,foreign_config=prepare(foreign);configure(foreign_config,storage)
    if metadata is not None: metadata.configure_foreign(foreign_config)
    before=set(reference.objects())
    await reject_start(args.server,foreign_config,secrets)
    changed=base/"changed.toml"
    changed.write_text(config.read_text().replace(storage["prefix"],storage["prefix"]+"-different"))
    await reject_start(args.server,changed,secrets)
    require(set(reference.objects())==before,"identity mismatch never changes the registered namespace")
    owner_key=storage["prefix"]+"/.lomcp-storage/owner.json"
    owner=reference.get(".lomcp-storage/owner.json",limit=4096)
    require(reference.request("DELETE",owner_key)[0] in {200,204},"inject loss of the acceptance owner marker")
    await reject_start(args.server,config,secrets)
    require(reference.request("GET",owner_key)[0]==404,"active deployment never recreates a missing owner marker")
    require(reference.request("PUT",owner_key,data=owner,headers={"If-None-Match":"*"})[0]==200,"restore the original acceptance owner marker")
    if metadata is None:
        with sqlite3.connect(workspace/"state/jobs.db") as db:
            require(not db.execute("PRAGMA foreign_key_check").fetchall(),"fault recovery preserves all foreign keys")
            require(db.execute("SELECT count(*) FROM documents").fetchone()[0]==1,"only confirmed creation registered")
    else:
        metadata.assert_relationships()
        require(metadata.scalar("SELECT count(*) FROM documents")==1,"only confirmed external creation registered")
    extra={}
    if metadata is None:
        extra=await sqlite_additional_cases(args,storage,reference,proxy,base)
    return {**extra,"cancel_fence":True,"failed_cleanup_reservation":True,"orphan_restart_recovery":True,
            "unknown_put_retained_after_404":True,"unconfirmed_fence_refuses_readiness":True,"missing_put_automatically_fenced":True,"late_put_rejected":True,"lost_marker_ack_reconciled":True,
            "corrupt_input_rejected":True,"gc_delete_failure_outbox":True,"gc_retry_confirmed":True,
            "foreign_deployment_refused":True,"changed_prefix_refused":True,"lost_owner_refused":True,"lost_delete_ack_recovered":True}


async def sqlite_additional_cases(args,storage,reference,proxy,base):
    from s3_recovery_cases import run as recovery_cases
    extra=await recovery_cases(args,storage,reference,proxy,base/"extra-recovery")
    from s3_budget_cases import run as budget_cases
    extra["io_budgets"]=await budget_cases(args,storage,reference,proxy,base/"io-budgets")
    from s3_budget_cases import isolated_diagnostic_shutdown
    extra["shutdown_diagnostic"]=await isolated_diagnostic_shutdown(args,storage,reference,proxy)
    from s3_budget_cases import metadata_cancellation
    extra["metadata_cancellation"]=await metadata_cancellation(args,storage,reference,proxy,base/"metadata-cancellation")
    return extra

def main(args):
    report=ROOT/("test-results/s3-storage/"+args.provider+"-faults.json")
    report.parent.mkdir(parents=True,exist_ok=True)
    base_result={"schema_version":1,"status":"running","provider":args.provider,
        "server_sha256":hashlib.sha256(args.server.read_bytes()).hexdigest(),"scope":"real MCP/SQLite and actual S3 bytes through a controlled fault proxy; direct protocol compatibility is separate"}
    report.write_text(json.dumps(base_result)+"\n")
    with acceptance(args.provider) as (storage,reference):
        proxy=FaultProxy(reference)
        try:
            with tempfile.TemporaryDirectory(dir=ROOT/"test-runtime/s3-acceptance",prefix="fault-workspace-") as temporary:
                result=anyio.run(workflow,args,storage,reference,proxy,Path(temporary).resolve())
        except BaseException as error:
            report.write_text(json.dumps({**base_result,"status":"failed","proxy_trace":proxy.events,
                "service_failure":error.observation if isinstance(error,ServiceProcessFailure) else None})+"\n")
            raise
        finally: proxy.close()
    result={**base_result,**result,"status":"passed","isolated_bucket_removed":True}
    report.write_text(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
    print(json.dumps(result,ensure_ascii=False))

if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider",choices=[*PROVIDERS,"all"],required=True)
    parser.add_argument("--server",type=Path,default=ROOT/"target/debug/lomcp")
    args=parser.parse_args();args.server=args.server.resolve(strict=True)
    with pinned_server(args.server) as binary:
        args.server=binary
        if args.provider=="all":
            for provider in PROVIDERS: main(argparse.Namespace(**{**vars(args),"provider":provider}))
        else: main(args)
