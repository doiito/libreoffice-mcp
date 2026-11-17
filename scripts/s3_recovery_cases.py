"""Additional real MCP recovery cases, using only an owned acceptance prefix."""
import asyncio
import hashlib
import io
import os
from pathlib import Path
import signal
import sqlite3
import sys
import zipfile

import anyio
from agent_e2e import AgentFailure,prepare,require,template
from document_lifecycle_e2e import Client,DocumentAgent,StdioServerParameters
from mcp.shared.exceptions import MCPError
from s3_reference import S3Reference

ROOT=Path(__file__).resolve().parents[1]

def fixture_template(label):
    output=io.BytesIO(template())
    with zipfile.ZipFile(output,"a") as archive: archive.comment=label.encode()
    return output.getvalue()

def row(workspace,sql,params=()):
    with sqlite3.connect(workspace/"state/jobs.db") as db: return db.execute(sql,params).fetchone()

sqlite_row = row

async def wait(predicate,message,seconds=8):
    with anyio.move_on_after(seconds):
        while not predicate(): await anyio.sleep(0.02)
        return
    raise RuntimeError(message)

async def terminal(agent,job):
    for _ in range(400):
        result=await agent.call("lo_job",{"op":"status","job_id":job})
        if result["state"] in {"succeeded","failed","cancelled","expired"}:return result
        await anyio.sleep(0.02)
    raise RuntimeError("recovery test job did not terminate")

def disconnected(error):
    if isinstance(error,BaseExceptionGroup):return all(disconnected(e) for e in error.exceptions)
    return isinstance(error,(MCPError,AgentFailure,anyio.EndOfStream,anyio.ClosedResourceError,anyio.BrokenResourceError,BrokenPipeError,ConnectionResetError,asyncio.CancelledError))

async def run(args,storage,reference,proxy,base,metadata=None):
    base.mkdir(mode=0o700)
    workspace,config=prepare(base)
    row = sqlite_row if metadata is None else lambda _workspace,sql,params=(): metadata.row(sql,params)
    scoped={**storage,"prefix":storage["prefix"]+"/recovery","endpoint":proxy.endpoint,"timeout_secs":3}
    with config.open("a") as out:
        import json
        out.write("\n[storage]\n")
        for key,value in scoped.items():out.write(key+" = "+json.dumps(value)+"\n")
    if metadata is not None: metadata.configure(config)
    independent=S3Reference({**scoped,"endpoint":reference.endpoint})
    pid_file=base/"service.pid"
    params=StdioServerParameters(command=sys.executable,args=[str(ROOT/"scripts/service_process_fixture.py"),str(args.server),str(config),str(pid_file)])
    inbox=workspace/"tenants/local/inbox"

    # Unknown CAS before the original PUT reaches S3. The only recovery copy
    # is the journaled private source; remove this test's inbox fixture.
    data=fixture_template("cas-before-remote")
    digest=hashlib.sha256(data).hexdigest();name="cas-before-remote.docx"
    path=inbox/name;path.write_bytes(data);path.chmod(0o600)
    proxy.drop_cas=True;proxy.block_cas_put=True
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        jobs_before=row(workspace,"SELECT count(*) FROM jobs")[0]
        try:await agent.call("lo_template",{"op":"analyze","template":name})
        except AgentFailure as error:require(str(error)=="STORAGE_UNCERTAIN","CAS disconnect is explicit")
        else:raise RuntimeError("dropped CAS PUT unexpectedly succeeded")
        require(row(workspace,"SELECT count(*) FROM jobs")[0]==jobs_before,"failed import has not enqueued a document job")
        require(row(workspace,"SELECT phase FROM cas_import_sources WHERE digest=?",(digest,))==("ready",),"source is durable before PUT")
        require(row(workspace,"SELECT escrow_bytes,size FROM storage_publications WHERE kind='cas' AND id=?",(digest,))==(2*len(data),len(data)),"both source and remote bytes remain reserved")
        source=workspace/"tenants/local/imports"/digest
        require(source.read_bytes()==data,"private source is a complete verified recovery copy")
        path.unlink()
    proxy.block_cas_put=False
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"restart completes CAS using its private source")
        require(not source.exists(),"temporary source removed after committed registration")
        require(independent.get("tenants/local/cas/"+digest)==data,"recovered CAS is authoritative in S3")
        _,result=await agent.submit("lo_document",{"op":"info","input":name,"mode":"async"})
        require(result["document"]["info"]["input_sha256"]==digest,"alias is restored without an inbox file")
        key,body,headers=proxy.late_cas
        require(reference.request("PUT",key,data=body,headers=headers)[0]==412,"late CAS create cannot overwrite the recovered bytes")

    # A genuine service SIGKILL after PUT and before verification/metadata.
    data=fixture_template("cas-committed-before-process-kill")
    digest=hashlib.sha256(data).hexdigest();name="cas-process-kill.docx"
    path=inbox/name;path.write_bytes(data);path.chmod(0o600)
    proxy.cas_entered.clear();proxy.cas_release.clear();proxy.cas_verify_key=None;proxy.hold_cas_verify=True
    killed=False
    try:
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            agent=DocumentAgent(client,timeout=30);await agent.discover()
            async with anyio.create_task_group() as tasks:
                async def analyze():
                    try:await agent.call("lo_template",{"op":"analyze","template":name})
                    except BaseException as error:
                        if not disconnected(error):raise
                tasks.start_soon(analyze)
                require(await anyio.to_thread.run_sync(proxy.cas_entered.wait,5),"CAS PUT completed before verification handshake")
                pid=int(pid_file.read_text())
                require(Path(f"/proc/{pid}/exe").resolve()==args.server.resolve(),"SIGKILL targets exactly this fixture's pinned service")
                command=Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
                require(str(config).encode() in command,"PID still belongs to the owned service configuration")
                os.kill(pid,signal.SIGKILL);killed=True;proxy.cas_release.set();tasks.cancel_scope.cancel()
    except BaseException as error:
        if not killed or not disconnected(error):raise
    require(killed,"actual service process was killed")
    require(row(workspace,"SELECT phase FROM cas_import_sources WHERE digest=?",(digest,))==("ready",),"SIGKILL preserves the pre-registration source journal")
    require(independent.get("tenants/local/cas/"+digest)==data,"PUT bytes survived the process crash")
    path.unlink()
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"restart registers confirmed CAS and releases source reservation")
        require(not list((workspace/"tenants/local/imports").iterdir()),"process recovery leaves no temporary source")
        _,result=await agent.submit("lo_document",{"op":"info","input":name,"mode":"async"})
        require(result["document"]["info"]["input_sha256"]==digest,"crash recovery restores the original alias")

    # Fault the local unlink after remote verification. A directory occupies
    # only this test's known source name; the service must retain its journal.
    data=fixture_template("cas-local-cleanup-failure")
    digest=hashlib.sha256(data).hexdigest();name="cas-cleanup.docx"
    path=inbox/name;path.write_bytes(data);path.chmod(0o600)
    source=workspace/"tenants/local/imports"/digest
    proxy.cas_entered.clear();proxy.cas_release.clear();proxy.cas_verify_key=None;proxy.hold_cas_verify=True
    failure=[]
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        async with anyio.create_task_group() as tasks:
            async def analyze_cleanup():
                try:await agent.call("lo_template",{"op":"analyze","template":name})
                except AgentFailure as error:failure.append(str(error))
            tasks.start_soon(analyze_cleanup)
            require(await anyio.to_thread.run_sync(proxy.cas_entered.wait,5),"remote verification reaches cleanup fault handshake")
            require(source.read_bytes()==data,"fault targets only a journaled temporary copy")
            source.unlink();source.mkdir(mode=0o700);proxy.cas_release.set()
        require(failure,"local cleanup failure is returned")
        require(row(workspace,"SELECT phase FROM cas_import_sources WHERE digest=?",(digest,))==("committed",),"committed CAS is retained when cleanup fails")
        require(row(workspace,"SELECT escrow_bytes FROM storage_publications WHERE kind='cas' AND id=?",(digest,))==(2*len(data),),"cleanup failure retains temporary-source escrow")
        require(row(workspace,"SELECT digest FROM template_aliases WHERE alias=?",(name,))==(digest,),"uncertain caller result does not undo committed template registration")
    source.rmdir()
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"cleanup retry releases escrow after confirmed absence")
        require(independent.get("tenants/local/cas/"+digest)==data,"cleanup never deletes authoritative CAS")

    # Force an original PUT to win the marker's first conditional Create.
    # Recovery must switch to verified ETag Update and must never DELETE.
    proxy.drop=True;proxy.block_markers=True
    from s3_fault_e2e import creation
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        job=await agent.call("lo_document",creation("marker-race.docx","marker-race"))
        require((await terminal(agent,job["job_id"]))["error_code"]=="STORAGE_UNCERTAIN","race begins with an unknown original PUT")
        await wait(lambda:row(workspace,"SELECT count(*) FROM object_fences WHERE state='installing'")[0]==1,"maintenance records an installing fence")
    key,body,headers=proxy.late
    proxy.race_original_on_marker=(key,body,headers);proxy.block_markers=False
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(proxy.race_original_on_marker is None,"original was injected at the marker Create race")
        require(row(workspace,"SELECT count(*) FROM object_fences WHERE state='sealed'")[0]==1,"conditional Update seals the raced key")
        require(reference.request("GET",key)[2].startswith(b"LOMCP_OBJECT_FENCE/v1\n"),"raced original becomes a permanent marker")
        require(proxy.deleted_fences==0,"no marker key is ever deleted")
        retry=creation("marker-race.docx","marker-race-new-intent")
        _,saved=await agent.submit("lo_document",retry)
        require(saved["document"]["file"]["revision"]==1,"a new intent can retry only after the old job is definitively failed")
        require((await terminal(agent,job["job_id"]))["state"]=="failed","a new intent never rewrites the old job outcome")
        require(row(workspace,"SELECT count(*) FROM documents")[0]==1,"retry produces one saved file and no duplicate old success")
    if metadata is None:
        await legacy_v4(args,storage,reference,proxy,base/"legacy-layout")
        await count_limits(args,storage,reference,proxy,base/"fence-limits")
    return {"cas_lost_put_recovered_without_inbox":True,"cas_source_double_escrow":True,"cas_late_create_rejected":True,
            "cas_sigkill_after_put_recovered":True,"cas_committed_cleanup_failure_retains_escrow":True,
            "cas_cleanup_retry_preserves_remote":True,"late_original_wins_create_then_conditional_update":True,"permanent_marker_never_deleted":True,
            "terminal_failure_retry_is_new_intent":True,"legacy_v4_layout_preserved_and_recovered":metadata is None,
            "legacy_missing_source_refuses_blind_cleanup":metadata is None,"tenant_and_global_fence_count_limits":metadata is None,
            "capacity_fixture_scope":"Count-limit tests inject synthetic sealed-fence metadata only; frozen-v4 test restores a canonical historical schema with a real service identity. Neither claims those fixtures were produced by an old running binary."}

def scope(base,storage,reference,proxy,suffix):
    import json
    base.mkdir(mode=0o700)
    workspace,config=prepare(base)
    scoped={**storage,"prefix":storage["prefix"]+"/"+suffix,"endpoint":proxy.endpoint,"timeout_secs":3}
    with config.open("a") as out:
        out.write("\n[storage]\n")
        for key,value in scoped.items():out.write(key+" = "+json.dumps(value)+"\n")
    return workspace,config,scoped,S3Reference({**scoped,"endpoint":reference.endpoint})

async def legacy_v4(args,storage,reference,proxy,base):
    workspace,config,scoped,independent=scope(base,storage,reference,proxy,"legacy-v4")
    params=StdioServerParameters(command=str(args.server),args=["serve","--config",str(config)])
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        await DocumentAgent(client,timeout=30).discover()
    # Restore a canonical frozen-v4 DB, copying only columns present in v4.
    # This private, otherwise empty fixture has a real owner and no fence data.
    database=workspace/"state/jobs.db";canonical=base/"canonical-v4.db"
    previous=sqlite3.connect(database);restored=sqlite3.connect(canonical)
    try:
        restored.executescript((ROOT/"crates/job-store/src/schema_v4.sql").read_text())
        restored.execute("PRAGMA application_id=0x4c4f4d43")
        restored.execute("PRAGMA user_version=4")
        for (table,) in restored.execute("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'").fetchall():
            columns=[entry[1] for entry in restored.execute("PRAGMA table_info("+table+")")]
            fields=",".join(columns)
            rows=previous.execute("SELECT "+fields+" FROM "+table).fetchall()
            if rows:restored.executemany("INSERT INTO "+table+"("+fields+") VALUES("+",".join("?" for _ in columns)+")",rows)
        data=fixture_template("legacy-v4-unconfirmed-cas")
        digest=hashlib.sha256(data).hexdigest()
        owner=restored.execute("SELECT deployment_id FROM storage_identity").fetchone()[0]
        restored.execute("INSERT INTO storage_publications(kind,id,tenant,digest,size,owner,created_at) VALUES('cas',?1,'local',?1,?2,?3,0)",(digest,len(data),owner))
        restored.commit()
        previous.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    finally:previous.close();restored.close()
    canonical.chmod(0o600)
    require(not (workspace/"state/jobs.db-wal").exists(),"v4 fixture replacement has no live WAL")
    os.replace(canonical,database)
    from s3_fault_e2e import reject_start
    await reject_start(args.server,config,list(reference.credentials.values()))
    require(row(workspace,"PRAGMA user_version")[0]==10,"v4 schema upgrade commits before safe recovery refusal")
    require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==1,"missing legacy source remains charged")
    recovery=workspace/"tenants/local/inbox"/("recover_"+digest+".docx")
    recovery.write_bytes(data);recovery.chmod(0o600)
    async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
        agent=DocumentAgent(client,timeout=30);await agent.discover()
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"exact operator recovery source resolves v4 CAS")
        require(independent.get("tenants/local/cas/"+digest)==data,"legacy CAS is recovered with its exact original SHA")
        _,result=await agent.submit("lo_document",{"op":"info","input":digest,"mode":"async"})
        require(result["document"]["info"]["input_sha256"]==digest,"recovered legacy digest is authorized through MCP")
        require(row(workspace,"SELECT count(*) FROM template_aliases")[0]==0,"legacy recovery never guesses an unknown alias")

async def count_limits(args,storage,reference,proxy,base):
    from s3_fault_e2e import creation,reject_start
    base.mkdir(mode=0o700)
    for global_limit in [False,True]:
        workspace,config,scoped,independent=scope(base/("global" if global_limit else "tenant"),storage,reference,proxy,"count-global" if global_limit else "count-tenant")
        params=StdioServerParameters(command=str(args.server),args=["serve","--config",str(config)])
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            agent=DocumentAgent(client,timeout=30);await agent.discover()
            marker_hash=hashlib.sha256(b"count-only-fixture").hexdigest()
            groups=10 if global_limit else 1
            with sqlite3.connect(workspace/"state/jobs.db") as db:
                rows=[("limit-"+str(group) if global_limit else "local","out_"+f"{index:026d}","0"*64,marker_hash) for group in range(groups) for index in range(1,1001)]
                db.executemany("INSERT INTO object_fences(tenant,id,original_digest,original_size,marker_digest,marker_size,state,created_at,publication_kind) VALUES(?1,?2,?3,0,?4,18,'sealed',0,NULL)",rows)
            before=proxy.marker_puts;proxy.drop=True
            job=await agent.call("lo_document",creation("count-limit.docx","count-limit"))
            require((await terminal(agent,job["job_id"]))["error_code"]=="STORAGE_UNCERTAIN","count test retains an unknown original")
        await reject_start(args.server,config,list(reference.credentials.values()))
        require(proxy.marker_puts==before,"count limit rejects before any marker request")
        require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==1,"count limit never clears the original reservation")
        require(row(workspace,"SELECT count(*) FROM object_fences WHERE state='installing'")[0]==0,"count limit creates no unbudgeted installing fence")
        with sqlite3.connect(workspace/"state/jobs.db") as db:
            db.execute("DELETE FROM object_fences WHERE created_at=0 AND marker_digest=?",(marker_hash,))
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            await DocumentAgent(client,timeout=30).discover()
            require(row(workspace,"SELECT count(*) FROM storage_publications")[0]==0,"removing only synthetic history permits recovery")
            key,_,_=proxy.late
            require(reference.request("GET",key)[2].startswith(b"LOMCP_OBJECT_FENCE/v1\n"),"permitted recovery creates a real marker")
