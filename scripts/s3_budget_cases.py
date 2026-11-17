"""Real service deadline/EOF cases against the owned S3 fault-proxy scope.

Uses actual writes and failed jobs, without injecting publication metadata.
The small raw MCP peer proves EOF shutdown without SDK process termination.
"""
import json
import asyncio
import os
from pathlib import Path
import sqlite3
import time
import tomllib

import anyio
from agent_e2e import require
from s3_recovery_cases import row,scope,wait
from service_diagnostics import DiagnosticCapture,ServiceProcessFailure,collect,finish_collection,observe_live_io


def service_env():
    # Match SDK subprocess isolation: fixture/container selector variables must
    # not become unknown production LOMCP configuration overrides.
    return {key:value for key,value in os.environ.items() if not key.startswith("LOMCP_")}


class RawMcp:
    def __init__(self,process,workspace=None):
        self.process=process;self.buffer=b"";self.request_id=0
        self.workspace=workspace
        self.capture=DiagnosticCapture();self.capture_task=asyncio.create_task(collect(process.stderr,self.capture))
    async def send(self,value):
        await self.process.stdin.send(json.dumps(value,separators=(",",":")).encode()+b"\n")
    async def begin(self,method,params):
        self.request_id+=1;identifier=self.request_id
        await self.send({"jsonrpc":"2.0","id":identifier,"method":method,"params":params})
        return identifier
    async def rpc(self,method,params):
        identifier=await self.begin(method,params)
        for _ in range(100):
            while b"\n" not in self.buffer:
                self.buffer+=await self.process.stdout.receive(65536)
                require(len(self.buffer)<=1024*1024,"raw MCP response byte bound")
            line,self.buffer=self.buffer.split(b"\n",1)
            value=json.loads(line)
            if value.get("id")==identifier:
                require("error" not in value,"raw MCP request succeeds")
                return value["result"]
        raise RuntimeError("too many MCP notifications")
    async def initialize(self):
        await self.rpc("initialize",{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"lomcp-budget-acceptance","version":"1"}})
        await self.send({"jsonrpc":"2.0","method":"notifications/initialized"})
        tools=await self.rpc("tools/list",{})
        require(any(tool["name"]=="lo_document" for tool in tools["tools"]),"discover live document tool")
    async def call(self,tool,arguments):
        reply=await self.rpc("tools/call",{"name":tool,"arguments":arguments})
        require(not reply.get("isError",False),"raw MCP tool call succeeds")
        return reply["structuredContent"]
    async def eof(self,seconds=1.8):
        started=time.monotonic()
        await self.process.stdin.aclose()
        try:
            with anyio.fail_after(seconds):code=await self.process.wait()
        except TimeoutError:
            self.last_observation={"event":"eof_wait_timeout","exit_code":None,"elapsed_seconds":round(time.monotonic()-started,3),
                                   "stderr":self.capture.summary(),"terminated_by_fixture":False}
            raise ServiceProcessFailure(self.last_observation) from None
        elapsed=time.monotonic()-started
        observation={"event":"eof","exit_code":code,"elapsed_seconds":round(elapsed,3),
                     "stderr":await finish_collection(self.capture_task,self.capture)}
        if code!=0:
            self.last_observation=observation
            raise ServiceProcessFailure(observation)
        return elapsed


async def failed_creation(peer,proxy,name):
    from s3_fault_e2e import creation
    proxy.drop=True
    job=await peer.call("lo_document",creation(name,name))
    started=time.monotonic();last_state="not_observed"
    try:
        with anyio.fail_after(8):
            while True:
                status=await peer.call("lo_job",{"op":"status","job_id":job["job_id"]})
                last_state=status["state"] if status.get("state") in {"queued","running","failed"} else "unexpected"
                if status["state"]=="failed":
                    require(status["error_code"]=="STORAGE_UNCERTAIN","unknown write has stable failure code")
                    return job["job_id"],proxy.late
                require(status["state"] in {"queued","running"},"publication has no false successful outcome")
                await anyio.sleep(0.02)
    except TimeoutError:
        from s3_timeout_diagnostics import snapshot
        observation={"event":"job_status_timeout","exit_code":peer.process.returncode,
                     "elapsed_seconds":round(time.monotonic()-started,3),"last_state":last_state,
                     "observed":snapshot(peer.process,getattr(peer,"workspace",None)),
                     "stderr":peer.capture.summary(),"terminated_by_fixture":False}
        observation['io_diagnostic']=await observe_live_io(peer)
        peer.last_observation=observation
        raise ServiceProcessFailure(observation) from None


async def start(server,config):
    process=await anyio.open_process([str(server),"serve","--config",str(config)],env=service_env())
    peer=RawMcp(process,Path(tomllib.loads(config.read_text())["workspace"]["root"]))
    startup=tomllib.loads(config.read_text()).get("server",{}).get("startup_timeout_secs",60)
    try:
        with anyio.fail_after(startup+5):await peer.initialize()
    except BaseException as error:
        terminated=process.returncode is None
        if terminated:process.kill()
        await process.wait()
        observation={"event":"initialize_timeout" if isinstance(error,TimeoutError) else "initialize_failed", "terminated_by_fixture":terminated,
                     "exit_code":process.returncode,
                     "stderr":await finish_collection(peer.capture_task,peer.capture)}
        await process.aclose()
        raise ServiceProcessFailure(observation) from None
    return process,peer


async def finish(process,peer):
    terminated=process.returncode is None
    if terminated:process.kill()
    await process.wait();summary=await finish_collection(peer.capture_task,peer.capture)
    if hasattr(peer,"last_observation") and peer.last_observation["exit_code"] is None:
        peer.last_observation.update(terminated_by_fixture=terminated,cleanup_exit_code=process.returncode,stderr=summary)
    await process.aclose()


def lifecycle_config(config,startup=60):
    text=config.read_text()
    if "startup_timeout_secs=" in text:
        import re
        text=re.sub(r"(?m)^startup_timeout_secs=\d+$","startup_timeout_secs="+str(startup),text)
    else:text=text.replace("[server]\n","[server]\nstartup_timeout_secs="+str(startup)+"\nmaintenance_timeout_secs=2\nshutdown_timeout_secs=1\n")
    config.write_text(text.replace("timeout_secs = 3\n","timeout_secs = 10\n"))


async def run(args,storage,reference,proxy,base):
    workspace,config,scoped,independent=scope(base,storage,reference,proxy,"io-budgets")
    lifecycle_config(config)
    process,peer=await start(args.server,config)
    late=[];proxy.block_markers=True
    try:
        for number in range(3):
            _,original=await failed_creation(peer,proxy,"startup-budget-"+str(number)+".docx")
            late.append(original)
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==3,"three genuine unknown writes survive for cumulative startup test")
        await peer.eof()
    finally:await finish(process,peer)
    proxy.block_markers=False
    proxy.delay_outputs_seconds=0.9;proxy.delay_entered.clear();proxy.delay_release.clear()
    lifecycle_config(config,startup=5)
    started=time.monotonic()
    with anyio.fail_after(6):
        rejected=await anyio.run_process([str(args.server),"serve","--config",str(config)],input=b"",check=False,env=service_env())
    startup_elapsed=time.monotonic()-started
    require(rejected.returncode!=0 and startup_elapsed<5.8,"startup uses five seconds across the entire recovery batch")
    require(row(workspace,"SELECT count(*) FROM storage_publications")[0]>=1,"startup deadline retains unresolved journals")
    require(row(workspace,"SELECT sum(escrow_bytes) FROM storage_publications")[0]>0,"startup deadline retains quota")
    require(proxy.delay_count>=2,"multiple recovery IO stages share the same startup deadline")
    proxy.delay_outputs_seconds=0;proxy.delay_release.set()
    lifecycle_config(config,startup=60)
    process,peer=await start(args.server,config)
    try:
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"healthy restart resumes unfinished batch")
        require(row(workspace,"SELECT count(*) FROM object_fences WHERE state='sealed'")[0]==3,"all unknown originals become permanent fences")
        for key,body,headers in late:
            require(reference.request("PUT",key,data=body,headers=headers)[0]==412,"late originals remain fenced after startup timeout")
        # Keep the journals pending while actual workers create the inputs;
        # background maintenance may run during slow host process startup.
        proxy.block_markers=True
        for name in ["maintenance-slow.docx","maintenance-fast-0.docx","maintenance-fast-1.docx"]:
            await failed_creation(peer,proxy,name)
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==3,"all live maintenance candidates are durably pending")
        # Select whichever row the next pass actually attempts. Its remaining
        # peers stay healthy, independently of a previous cursor position.
        proxy.budget_trace.clear();proxy.tracing_budget=True
        proxy.delay_output_keys.clear();proxy.choose_slow_output=True;proxy.delay_outputs_seconds=3
        proxy.delay_release.clear();proxy.delay_entered.clear();proxy.block_markers=False
        await wait(lambda:proxy.delay_entered.is_set(),"maintenance starts its slow first row",seconds=7)
        proxy.delay_entered.clear()
        try:
            await wait(lambda:row(workspace,"SELECT count(*) FROM storage_publications")[0]==1,
                       "next bounded maintenance pass recovers the two healthy later rows",seconds=18)
        except RuntimeError:
            with sqlite3.connect(workspace/"state/jobs.db") as db:
                summary={"publications":db.execute("SELECT state,count(*) FROM storage_publications GROUP BY state").fetchall(),
                         "fences":db.execute("SELECT state,count(*) FROM object_fences GROUP BY state").fetchall(),
                         "requests":proxy.budget_trace,"delays":proxy.delay_count}
            raise RuntimeError("maintenance progress diagnostic: "+json.dumps(summary)) from None
        await wait(lambda:proxy.delay_entered.is_set(),"maintenance returns to its retained slow row",seconds=7)
        require(proxy.delay_count>=2,"slow object was retried in separate bounded passes")
        close_elapsed=await peer.eof()
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==1,"EOF does not discard pending maintenance work")
    finally:
        proxy.delay_outputs_seconds=0;proxy.delay_output_keys.clear();proxy.choose_slow_output=False;proxy.delay_release.set()
        await finish(process,peer)
    process,peer=await start(args.server,config)
    try:
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"restart completes cancelled maintenance")
        # Stop while an actual output PUT is still held outside the backend.
        from s3_fault_e2e import creation
        proxy.entered.clear();proxy.release.clear();proxy.hold=True
        job=await peer.call("lo_document",creation("shutdown-inflight.docx","shutdown-inflight"))
        await wait(lambda:proxy.entered.is_set(),"output PUT enters the hold")
        with sqlite3.connect(workspace/"state/jobs.db") as db:
            pending=db.execute("SELECT tenant,id,escrow_bytes FROM storage_publications WHERE job_id=?",(job["job_id"],)).fetchone()
        require(pending is not None and pending[2]>0,"upload journal exists before network hold")
        inflight_elapsed=await peer.eof()
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==1,"shutdown cancellation keeps the unknown upload charged")
    finally:
        proxy.release.set();await finish(process,peer)
    # The proxy may commit after the service exits. Its conditional write must
    # remain recoverable; do not interpret cancelling the client as a rollback.
    key="tenants/"+pending[0]+"/outputs/"+pending[1]
    with anyio.fail_after(4):
        while independent.request("HEAD",independent.config["prefix"]+"/"+key)[0]!=200:await anyio.sleep(0.02)
    process,peer=await start(args.server,config)
    try:
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"restart resolves a write committed after EOF")
        require(row(workspace,"SELECT count(*) FROM documents")[0]==0,"failed and cancelled uploads never become saved documents")
        require(row(workspace,"SELECT count(*) FROM object_fences WHERE state='sealed'")[0]==6,"all unknown absent uploads remain fenced")
        await peer.eof()
    finally:await finish(process,peer)
    return {"startup_batch_seconds":round(startup_elapsed,3),"maintenance_eof_seconds":round(close_elapsed,3),
            "inflight_publication_eof_seconds":round(inflight_elapsed,3),"configured_startup_seconds":5,"configured_maintenance_seconds":2,
            "configured_shutdown_seconds":1,"s3_operation_seconds":10,"startup_deadline_retains_journals":True,
            "maintenance_rotates_past_slow_object":True,"eof_without_external_process_termination":True,
            "inflight_write_commits_after_eof_then_recovers":True,"quota_and_fences_preserved":True,
            "fixture_scope":"Actual MCP jobs and journal writes; controlled delayed S3 proxy, not a latency benchmark of the direct backend."}


async def isolated_diagnostic_shutdown(args,storage,reference,proxy):
    import tempfile
    with tempfile.TemporaryDirectory(prefix="lomcp-sqlite-diagnostic-") as temporary:
        return await diagnostic_shutdown(args,storage,reference,proxy,Path(temporary).resolve()/"case")


async def diagnostic_shutdown(args,storage,reference,proxy,base):
    from s3_fault_e2e import creation
    workspace,config,_,independent=scope(base,storage,reference,proxy,"shutdown-diagnostic")
    lifecycle_config(config)
    process,peer=await start(args.server,config)
    db=None;observed=None
    try:
        proxy.entered.clear();proxy.release.clear();proxy.hold=True
        job=await peer.call("lo_document",creation("shutdown-diagnostic.docx","shutdown-diagnostic"))
        await wait(lambda:proxy.entered.is_set(),"diagnostic upload enters hold")
        pending=row(workspace,"SELECT tenant,id FROM storage_publications WHERE job_id=?",(job["job_id"],))
        # A controlled writer on our own DB delays metadata completion. This is
        # explicitly a negative shutdown test, not the unexplained earlier EOF.
        db=sqlite3.connect(workspace/"state/jobs.db",timeout=0)
        with anyio.fail_after(3):
            while True:
                try:db.execute("BEGIN IMMEDIATE");break
                except sqlite3.OperationalError as error:
                    if str(error)!="database is locked":raise
                    await anyio.sleep(0.007)
        await anyio.sleep(0.35)
        # These requests wait on the service's connection mutex behind the
        # blocked writer. They must not occupy the protocol event loop, and
        # cancelling their SDK futures on EOF must not erase actual IO work.
        for _ in range(2):
            await peer.begin("tools/call",{"name":"lo_job","arguments":{"op":"status","job_id":job["job_id"]}})
        await anyio.sleep(0.1)
        try:await peer.eof()
        except ServiceProcessFailure as error:observed=error.observation
        else:raise RuntimeError("held SQLite writer must prevent a falsely successful drain")
        if not (observed["exit_code"]==1 and observed["elapsed_seconds"]<1.8):
            observed["context"]="controlled_sqlite_writer"
            raise ServiceProcessFailure(observed)
        diagnostics=observed["stderr"]["diagnostics"]
        require(len(diagnostics)==1 and not observed["stderr"]["collector_failed"],"collect one complete bounded lifecycle error")
        value=diagnostics[0]
        require(value["message"]=="SHUTDOWN_TIMEOUT" and value["lifecycle"]["phase"]=="shutdown","deadline has a precise safe failure category")
        shutdown=value["lifecycle"]["shutdown"]
        require(shutdown["reason"]=="deadline" and shutdown["unjoined_worker_tasks"]>=1,"deadline retains unjoined worker evidence")
        require(any(shutdown["phases"].get(phase,0) for phase in ["publishing","recording_failure"]),"snapshot identifies blocked publication/failure completion")
        require(shutdown["io"]["operations"].get("metadata_query",0)>=2,"dropped MCP metadata requests remain registered until their real work completes")
        require(not shutdown["io"]["accepting"],"shutdown seals new blocking operations")
        print(json.dumps({"event":"controlled_shutdown_observed","service_failure":observed}),flush=True)
    finally:
        if db is not None:db.rollback();db.close()
        proxy.release.set();await finish(process,peer)
    key=independent.prefix+"/tenants/"+pending[0]+"/outputs/"+pending[1]
    with anyio.fail_after(4):
        while independent.request("HEAD",key)[0]!=200:await anyio.sleep(0.02)
    process,peer=await start(args.server,config)
    try:
        require(row(workspace,"SELECT count(*) FROM storage_publications WHERE kind='artifact' AND id=?",(pending[1],))[0]==0,"restart resolves the original upload journal before retry")
        with anyio.fail_after(8):
            while True:
                status=await peer.call("lo_job",{"op":"status","job_id":job["job_id"]})
                if status["state"]=="succeeded":break
                require(status["state"] in {"queued","running"},"restart retries the same interrupted job")
                await anyio.sleep(0.02)
        require(status["attempt"]==2,"interrupted metadata completion has one bounded retry")
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"successful retry has no unconfirmed publication")
        require(row(workspace,"SELECT count(*) FROM documents")[0]==1,"retry commits one saved document")
        await peer.eof()
    finally:await finish(process,peer)
    return {"controlled_sqlite_writer_shutdown_failure":observed,"same_job_restart_retry":True,"one_saved_document":True,
            "dropped_mcp_queries_remain_tracked":True,
            "fixture_scope":"Held writer belongs only to this temporary acceptance DB; proves error classification, not the cause of the earlier unexplained EOF."}


async def metadata_cancellation(args,storage,reference,proxy,base):
    from s3_fault_e2e import creation
    workspace,config,_,_=scope(base,storage,reference,proxy,"metadata-cancellation")
    lifecycle_config(config)
    process,peer=await start(args.server,config)
    try:
        proxy.entered.clear();proxy.release.clear();proxy.hold=True
        arguments=creation("shared-intent.docx","shared-intent")
        original=await peer.call("lo_document",arguments)
        await wait(lambda:proxy.entered.is_set(),"original publication enters hold")
        replay=await peer.begin("tools/call",{"name":"lo_document","arguments":{**arguments,"mode":"sync"}})
        # The deterministic receipt ownership test is in lomcp-runtime. This
        # real wire case additionally exercises SDK cancellation and liveness.
        await anyio.sleep(0.2)
        await peer.send({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":replay}})
        with anyio.fail_after(2):await peer.rpc("ping",{})
        await anyio.sleep(0.2)
        status=await peer.call("lo_job",{"op":"status","job_id":original["job_id"]})
        require(status["state"]=="running","cancelled idempotent waiter cannot implicitly cancel original job")
        proxy.release.set()
        async def terminal(identifier):
            with anyio.fail_after(8):
                while True:
                    value=await peer.call("lo_job",{"op":"status","job_id":identifier})
                    if value["state"] in {"succeeded","cancelled","failed"}:return value
                    await anyio.sleep(0.02)
        status=await terminal(original["job_id"])
        require(status["state"]=="succeeded" and status["attempt"]==1,"original intent succeeds once after waiter cancellation")
        require(row(workspace,"SELECT count(*) FROM jobs")[0]==1,"replay has no duplicate job")
        require(row(workspace,"SELECT count(*) FROM documents")[0]==1,"replay has one saved document")

        proxy.entered.clear();proxy.release.clear();proxy.hold=True
        owned=await peer.begin("tools/call",{"name":"lo_document","arguments":{**creation("owned-intent.docx","owned-intent"),"mode":"sync"}})
        await wait(lambda:proxy.entered.is_set(),"owned sync publication enters hold")
        identifier=row(workspace,"SELECT id FROM jobs ORDER BY created_at DESC,id DESC LIMIT 1")[0]
        require(identifier!=original["job_id"],"new sync submission owns a distinct job")
        await peer.send({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":owned}})
        with anyio.fail_after(2):await peer.rpc("ping",{})
        status=await terminal(identifier)
        require(status["state"]=="cancelled","undelivered owned sync result schedules real cancellation")
        proxy.release.set()
        await wait(lambda:row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"cancelled publication reconciles before close")
        require(row(workspace,"SELECT count(*) FROM documents")[0]==1,"owned cancelled job never saves a second document")
        elapsed=await peer.eof()
    finally:proxy.release.set();await finish(process,peer)
    return {"reused_waiter_cannot_cancel_original":True,"owned_waiter_cancels_new_job":True,
            "protocol_ping_during_cancellation":True,"normal_eof_seconds":round(elapsed,3),
            "scope":"Real SDK cancellation over stdio; deterministic post-enqueue ownership is covered by runtime unit tests."}


async def stress_eof(args,storage,reference,proxy,base):
    from s3_fault_e2e import creation
    workspace,config,_,independent=scope(base,storage,reference,proxy,"eof-stress")
    lifecycle_config(config)
    elapsed=[]
    for number in range(args.stress_eof):
        process,peer=await start(args.server,config)
        try:
            proxy.entered.clear();proxy.release.clear();proxy.hold=True
            job=await peer.call("lo_document",creation("stress-"+str(number)+".docx","stress-"+str(number)))
            await wait(lambda:proxy.entered.is_set(),"stress upload enters hold")
            pending=row(workspace,"SELECT tenant,id FROM storage_publications WHERE job_id=?",(job["job_id"],))
            elapsed.append(await peer.eof())
        except ServiceProcessFailure as error:
            raise ServiceProcessFailure({"stress_round":number,**error.observation}) from None
        finally:proxy.release.set();await finish(process,peer)
        key=independent.prefix+"/tenants/"+pending[0]+"/outputs/"+pending[1]
        with anyio.fail_after(4):
            while independent.request("HEAD",key)[0]!=200:await anyio.sleep(0.02)
    process,peer=await start(args.server,config)
    try:
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"stress restart clears all late writes")
        await peer.eof()
    finally:await finish(process,peer)
    return {"eof_repetitions":len(elapsed),"max_eof_seconds":round(max(elapsed),3)}


def main(args):
    import hashlib
    import tempfile
    from rustfs_storage_e2e import acceptance,ROOT
    from s3_fault_e2e import FaultProxy
    suffix="-metadata-cancellation.json" if getattr(args,"metadata_cancellation",False) else "-budgets.json"
    report=ROOT/("test-results/s3-storage/"+args.provider+suffix)
    report.parent.mkdir(parents=True,exist_ok=True)
    result={"status":"running","provider":args.provider,"server_sha256":hashlib.sha256(args.server.read_bytes()).hexdigest()}
    report.write_text(json.dumps(result)+"\n")
    with acceptance(args.provider) as (storage,reference):
        proxy=FaultProxy(reference)
        try:
            # This controlled SQL-lock case uses disposable data on the system
            # temporary filesystem; reusable programs/SDKs/cache remain in ROOT.
            # It does not claim a physical deployment-disk latency benchmark.
            directory=None if getattr(args,"diagnostic_shutdown",False) else ROOT/"test-runtime/s3-acceptance"
            with tempfile.TemporaryDirectory(dir=directory,prefix="lomcp-budget-") as temporary:
                operation=metadata_cancellation if getattr(args,"metadata_cancellation",False) else diagnostic_shutdown if getattr(args,"diagnostic_shutdown",False) else stress_eof if getattr(args,"stress_eof",0) else run
                checks=anyio.run(operation,args,storage,reference,proxy,Path(temporary).resolve()/"cases")
        except BaseException as error:
            report.write_text(json.dumps({**result,"status":"failed","proxy_trace":proxy.events,
                "service_failure":error.observation if isinstance(error,ServiceProcessFailure) else None})+"\n")
            raise
        finally:proxy.close()
    result.update(status="passed",io_budgets=checks,isolated_bucket_removed=True)
    report.write_text(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
    print(json.dumps(result,ensure_ascii=False))


if __name__=="__main__":
    import argparse
    from rustfs_storage_e2e import ROOT,PROVIDERS,pinned_server
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server",type=Path,default=ROOT/"target/debug/lomcp")
    parser.add_argument("--provider",choices=PROVIDERS,required=True)
    parser.add_argument("--stress-eof",type=int,default=0,choices=range(0,101))
    parser.add_argument("--diagnostic-shutdown",action="store_true")
    parser.add_argument("--metadata-cancellation",action="store_true")
    args=parser.parse_args();args.server=args.server.resolve(strict=True)
    with pinned_server(args.server) as server:
        args.server=server;main(args)
