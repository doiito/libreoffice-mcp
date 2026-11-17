#!/usr/bin/env python3
"""Real MCP create/edit/save/save_as/open and shared-template immutability."""
import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import tempfile

import anyio
from agent_e2e import prepare,require,template
from word_samples_e2e import download
from word_sample_corpus import oracle,unzip,DOCX_MIME

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"examples"))
from agent_mcp import AgentFailure,DocumentAgent,result_object  # noqa:E402
from mcp import Client  # noqa:E402
from mcp.client.stdio import StdioServerParameters  # noqa:E402
from mcp.shared.exceptions import MCPError  # noqa:E402

def digest(data): return hashlib.sha256(data).hexdigest()

async def conflict(agent,payload):
    try:
        await agent.call("lo_document",payload)
    except AgentFailure as error:
        require(str(error)=="DOCUMENT_CONFLICT","explicit name/revision conflict")
        return
    raise RuntimeError("conflicting document mutation succeeded")

async def edit(agent,file,replacement,key):
    text=await download(agent.client,{"artifact":file["artifact"]})
    expected=oracle(text)["texts"]["word/document.xml",1]
    request={"op":"edit","input":file["id"],"expected_input_sha256":file["artifact"]["sha256"],"edits":[{"target":{"kind":"range","part":"word/document.xml","paragraph":1,"start_byte":0,"end_byte":len(expected.encode())},"expected_text":expected,"replacement":replacement}],"mode":"async","idempotency_key":key}
    _,result=await agent.submit("lo_document",request)
    require(result["document"]["saved"] is False,"editing makes an independent draft")
    require(result["source"]["document_id"]==file["id"] and result["source"]["revision"]==file["revision"],"draft origin is pinned")
    output=await download(agent.client,result)
    before,after=oracle(text),oracle(output)
    expected_text=dict(before["texts"]);expected_text["word/document.xml",1]=replacement
    require(after["texts"]==expected_text,"draft independent text oracle")
    for part,data in before["parts"].items():
        if part!="word/document.xml": require(after["parts"][part]==data,"editing preserves unrelated package bytes")
    current=await agent.call("lo_document",{"op":"open","document_id":file["id"]})
    require(current["file"]==file,"edit does not implicitly save or advance the source version")
    return result,output

async def run(args):
    runs=ROOT/"test-runtime/native-document-lifecycle-runs"
    runs.mkdir(parents=True,exist_ok=True,mode=0o700)
    with tempfile.TemporaryDirectory(dir=runs,prefix="mcp-") as temporary:
        workspace,config=prepare(Path(temporary).resolve())
        storage=getattr(args,"storage",None)
        reference=getattr(args,"storage_reference",None)
        if storage:
            with config.open("a") as out:
                out.write("\n[storage]\n")
                for key,value in storage.items(): out.write(key+" = "+json.dumps(value)+"\n")
        common=workspace/"tenants/local/inbox/common.docx"
        original=template();common.write_bytes(original);common.chmod(0o600)
        original_sha=digest(original)
        params=StdioServerParameters(command=str(args.server),args=["serve","--config",str(config)])
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            agent=DocumentAgent(client,timeout=30);await agent.discover()
            require(agent.config["capabilities"]["native_document_lifecycle"] and agent.config["capabilities"]["shared_templates_readonly"],"file lifecycle and read-only template capabilities")
            require(agent.config["capabilities"]["s3_storage"]==bool(reference) and agent.config["capabilities"]["document_storage_backend"]==("s3" if reference else "local"),"advertised storage is the active backend")
            specification={"properties":{"title":"审理材料<&>"},"page":{"paper":"a4","left":1000},
                "header":[{"kind":"paragraph","runs":[{"text":"页眉"}]}],"footer":[{"kind":"paragraph","runs":[{"text":"页脚"}]}],
                "body":[{"kind":"paragraph","style":"title","runs":[{"text":"庭审材料"}]},
                    {"kind":"paragraph","runs":[{"text":"原文<&>🙂","format":{"bold":True}}]},
                    {"kind":"paragraph","list":"decimal","runs":[{"text":"Record{{name}}"}]},
                    {"kind":"table","column_widths":[2000,2000],"rows":[{"cells":[{"blocks":[{"kind":"paragraph","runs":[{"text":"甲"}]}]},{"blocks":[{"kind":"paragraph","runs":[{"text":"乙"}]}]}]}]}]}
            creation={"op":"create","name":"Case.docx","document":specification,"mode":"async","idempotency_key":"create-case"}
            create_id,created=await agent.submit("lo_document",creation)
            file=created["document"]["file"]
            require(created["document"]["saved"] and file["revision"]==1 and file["name"]=="Case.docx","create persists a named initial version")
            source=await download(client,created)
            parsed=oracle(source)
            require(parsed["texts"]=={("word/document.xml",0):"庭审材料",("word/document.xml",1):"原文<&>🙂",("word/document.xml",2):"Record{{name}}",("word/document.xml",3):"甲",("word/document.xml",4):"乙",("word/footer1.xml",0):"页脚",("word/header1.xml",0):"页眉"},"created DOCX independent story/text oracle")
            require(parsed["tables"]==1 and "word/styles.xml" in parsed["parts"] and "word/numbering.xml" in parsed["parts"],"real DOCX structures and supporting parts")
            by_name=await agent.call("lo_document",{"op":"open","name":"CASE.DOCX"})
            require(by_name["file"]==file,"name normalization and ID refer to same file")
            for input_reference in [file["id"],file["artifact"]["id"],file["artifact"]["sha256"]]:
                _,info=await agent.submit("lo_document",{"op":"info","input":input_reference,"mode":"async"})
                require(info["document"]["info"]["input_sha256"]==file["artifact"]["sha256"],"saved ID, artifact ID and authorized content digest read the same immutable bytes")
            draft,edited=await edit(agent,file,"新内容<&>🙂","edit-v1")
            save_request={"op":"save","input":draft["artifact"]["id"],"expected_input_sha256":draft["artifact"]["sha256"],"document_id":file["id"],"expected_revision":1,"mode":"async","idempotency_key":"save-v1"}
            save_id,saved=await agent.submit("lo_document",save_request)
            second=saved["document"]["file"]
            require(saved["document"]["saved"] and second["id"]==file["id"] and second["revision"]==2,"save advances only the specified version")
            require(second["artifact"]["id"]!=draft["artifact"]["id"] and await download(client,saved)==edited,"save persists a separate physical snapshot with exact ZIP bytes")
            replay_id,replay=await agent.submit("lo_document",save_request)
            require(replay_id==save_id and replay["document"]["file"]==second,"save replay precedes stale target revision checking")
            await conflict(agent,{**save_request,"idempotency_key":"stale-save"})
            copy_request={"op":"save_as","input":second["id"],"expected_input_sha256":second["artifact"]["sha256"],"name":"独立副本.docx","mode":"async","idempotency_key":"copy-v2"}
            copy_id,copied=await agent.submit("lo_document",copy_request)
            copy=copied["document"]["file"]
            require(copy["id"]!=second["id"] and copy["revision"]==1 and copy["artifact"]["id"]!=second["artifact"]["id"],"save_as creates an independent file and bytes object")
            require(await download(client,copied)==edited,"save_as exact byte copy")
            await conflict(agent,{**copy_request,"name":"case.DOCX","idempotency_key":"collision"})
            draft3,bytes3=await edit(agent,second,"第三版","edit-v2")
            _,saved3=await agent.submit("lo_document",{**save_request,"input":draft3["artifact"]["id"],"expected_input_sha256":draft3["artifact"]["sha256"],"expected_revision":2,"idempotency_key":"save-v2"})
            third=saved3["document"]["file"]
            require(third["revision"]==3,"subsequent save has a fresh version precondition")
            replay_id,replay=await agent.submit("lo_document",copy_request)
            require(replay_id==copy_id and replay["document"]["file"]==copy,"save_as replay survives a moved source head")
            require((await agent.call("lo_document",{"op":"open","document_id":copy["id"]}))["file"]==copy,"editing original never alters its saved-as copy")

            # Shared templates are immutable inputs, including when a saved
            # document is reused as a template. Each output is independent.
            records=[{"id":str(i),"values":{"name":"用户"+str(i)}} for i in range(3)]
            outputs=await agent.batch("common.docx",records)
            require(all(row["state"]=="succeeded" for row in outputs) and len({row["artifact"]["id"] for row in outputs})==3,"parallel filling returns three distinct new documents")
            for row in outputs:
                data=await download(client,{"artifact":row["artifact"]})
                require(digest(data)!=original_sha and data!=original,"filling generates new bytes")
            require(common.read_bytes()==original,"shared inbox template bytes unchanged")
            aliases=await agent.call("lo_template",{"op":"list"})
            require(next(t["sha256"] for t in aliases["templates"] if t["name"]=="common.docx")==original_sha,"shared template alias and CAS binding unchanged")
            stored_template = reference.get("tenants/local/cas/"+original_sha) if reference else (workspace/"tenants/local/cas"/original_sha).read_bytes()
            require(stored_template==original,"shared CAS template bytes unchanged")
            saved_fills=await agent.batch(third["id"],records[:2])
            require(all(row["state"]=="succeeded" for row in saved_fills),"saved document analysis and immutable digest filling compose through MCP")
            require((await agent.call("lo_document",{"op":"open","document_id":third["id"]}))["file"]==third,"fill never auto-saves or changes shared saved source revision")
            require(await download(client,{"artifact":third["artifact"]})==bytes3,"saved source package bytes unchanged after repeated fills")
            for target in ["common.docx",str(common)]:
                try:
                    result_object(await client.call_tool("lo_document",{**save_request,"document_id":target,"idempotency_key":"forbidden-template-target"}))
                except (MCPError,AgentFailure):
                    pass
                else:
                    raise RuntimeError("a template alias/path was accepted as overwrite target")
            bad=await agent.call("lo_document",{**copy_request,"expected_input_sha256":"0"*64,"name":"never-created.docx","idempotency_key":"bad-source-sha"})
            for _ in range(200):
                status=await agent.call("lo_job",{"op":"status","job_id":bad["job_id"]})
                if status["state"] in {"failed","succeeded","cancelled","expired"}:break
                await anyio.sleep(0.02)
            require(status["state"]=="failed" and status["error_code"]=="DOCUMENT_CONFLICT" and status["attempt"]==1,"wrong source SHA fails without retry")
            files=await agent.call("lo_document",{"op":"list","limit":1})
            listed=list(files["files"])
            while files["next_cursor"]:
                files=await agent.call("lo_document",{"op":"list","cursor":files["next_cursor"],"limit":1})
                listed+=files["files"]
            require({row["id"] for row in listed}=={third["id"],copy["id"]},"saved file pagination excludes drafts and failed writes")
        # Fixture clock advancement: expire job results/artifacts only after
        # the process has closed, then exercise real startup/maintenance/read.
        with sqlite3.connect(workspace/"state/jobs.db") as db:
            db.execute("PRAGMA foreign_keys=ON")
            database_schema=db.execute("PRAGMA user_version").fetchone()[0]
            require(database_schema==10,"schema ten")
            for current in [third,copy]:
                db.execute("UPDATE jobs SET result_expires_at=0 WHERE id=(SELECT job_id FROM artifacts WHERE id=?)",(current["artifact"]["id"],))
                db.execute("UPDATE artifacts SET expires_at=0 WHERE id=?",(current["artifact"]["id"],))
            if reference:
                db.execute("UPDATE artifacts SET expires_at=0 WHERE id=?",(file["artifact"]["id"],))
                # Canonical installing-fence fixture drives the SDK's direct
                # authenticated ETag Update, without the fault proxy re-signer.
                direct_id="out_"+bad["job_id"].removeprefix("job_")
                require(db.execute("SELECT count(*) FROM artifacts WHERE id=?",(direct_id,)).fetchone()[0]==0,"direct fence fixture uses a new owned output ID")
                deployment=db.execute("SELECT deployment_id FROM storage_identity").fetchone()[0]
                direct_marker=f"LOMCP_OBJECT_FENCE/v1\n{deployment}\nlocal\n{direct_id}\n{third['artifact']['sha256']}\n".encode()
                token=db.execute("SELECT token FROM attempts WHERE job_id=? ORDER BY attempt DESC LIMIT 1",(bad["job_id"],)).fetchone()[0]
                db.execute("INSERT INTO storage_publications(kind,id,tenant,digest,size,job_id,lease_token,owner,created_at,escrow_bytes) VALUES('artifact',?1,'local',?2,?3,?4,?5,?6,0,?3)",(direct_id,third["artifact"]["sha256"],len(bytes3),bad["job_id"],token,deployment))
                db.execute("INSERT INTO object_fences(tenant,id,original_digest,original_size,marker_digest,marker_size,state,created_at,publication_kind) VALUES('local',?1,?2,?3,?4,?5,'installing',0,'artifact')",(direct_id,third["artifact"]["sha256"],len(bytes3),digest(direct_marker),len(direct_marker)))
        if reference:
            direct_key=storage["prefix"]+"/tenants/local/outputs/"+direct_id
            require(reference.request("PUT",direct_key,data=bytes3,headers={"If-None-Match":"*"})[0]==200,"installing fixture has a late original at its own output key")
            # These are disposable caches only; S3 mode never stores authoritative
            # CAS/output bytes here. Fail if a silent local mirror was created.
            for category in ["cas","outputs","cache","imports"]:
                directory=workspace/"tenants/local"/category
                require(not list(directory.iterdir()),"S3 authority has no required local document mirror")
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            agent=DocumentAgent(client,timeout=30);await agent.discover()
            for current in [third,copy]:
                reopened=await agent.call("lo_document",{"op":"open","document_id":current["id"]})
                require(reopened["file"]==current,"persistent file reopens after originating job/artifact TTL")
                require(digest(await download(client,{"artifact":current["artifact"]}))==current["artifact"]["sha256"],"retained file bytes remain downloadable")
                _,info=await agent.submit("lo_document",{"op":"info","input":current["id"],"mode":"async"})
                require(info["document"]["info"]["input_sha256"]==current["artifact"]["sha256"],"retained saved input is usable by new jobs")
            if reference:
                require(reference.request("GET",direct_key)[2]==direct_marker,"direct SDK conditional Update verifies authentication and seals the marker")
                with sqlite3.connect(workspace/"state/jobs.db") as db:
                    require(db.execute("SELECT state FROM object_fences WHERE id=?",(direct_id,)).fetchone()==("sealed",),"direct Update receipt commits the fence")
                for _ in range(250):
                    with sqlite3.connect(workspace/"state/jobs.db") as db:
                        deleted=db.execute("SELECT count(*) FROM artifacts WHERE id=?",(file["artifact"]["id"],)).fetchone()[0]==0
                    if deleted: break
                    await anyio.sleep(0.02)
                require(deleted,"remote GC removes expired unpinned source version")
                code,_,_=reference.request("GET",storage["prefix"]+"/tenants/local/outputs/"+file["artifact"]["id"])
                require(code==404,"quota/metadata release follows real S3 deletion")
            require(common.read_bytes()==original,"restart never touches the common template")
        with sqlite3.connect(workspace/"state/jobs.db") as db:
            require(db.execute("PRAGMA foreign_key_check").fetchall()==[],"file/reference foreign keys")
            require(db.execute("SELECT count(*) FROM artifacts WHERE job_id=?",(bad["job_id"],)).fetchone()[0]==0,"failed write has no artifact")
            registered={row[0] for row in db.execute("SELECT id FROM artifacts")}
            if reference:
                objects=set(reference.objects())
                expected={storage["prefix"]+"/.lomcp-storage/owner.json"}
                for tenant,sha,size in db.execute("SELECT tenant,digest,size FROM cas_objects"):
                    key="tenants/"+tenant+"/cas/"+sha
                    data=reference.get(key)
                    require(digest(data)==sha and len(data)==size,"independent remote CAS SHA/size")
                    expected.add(storage["prefix"]+"/"+key)
                for tenant,identifier,sha,size in db.execute("SELECT tenant,id,digest,size FROM artifacts"):
                    key="tenants/"+tenant+"/outputs/"+identifier
                    data=reference.get(key,limit=512*1024*1024)
                    require(digest(data)==sha and len(data)==size,"independent remote artifact SHA/size")
                    expected.add(storage["prefix"]+"/"+key)
                for tenant,identifier,sha,size,state in db.execute("SELECT tenant,id,marker_digest,marker_size,state FROM object_fences"):
                    key="tenants/"+tenant+"/outputs/"+identifier
                    data=reference.get(key,limit=256)
                    require(state=="sealed" and digest(data)==sha and len(data)==size,"independent permanent fence SHA/size")
                    expected.add(storage["prefix"]+"/"+key)
                require(objects==expected,"remote namespace equals registered CAS/artifacts, permanent fences and owner, with no orphans")
                require(db.execute("SELECT count(*) FROM storage_publications").fetchone()[0]==0,"no unconfirmed publication reservation")
                require(db.execute("SELECT backend,phase FROM storage_identity").fetchall()==[("s3","active")],"persistent backend identity activated")
            else:
                physical={p.name for p in (workspace/"tenants/local/outputs").iterdir()}
                require(physical==registered,"no partial or unregistered output remains")
        result={"schema_version":1,"status":"passed","scope":"real Agent MCP create -> read immutable inputs -> edit -> versioned save -> independent save_as -> restart/TTL retention; shared template copy-only fill",
                "server_sha256":digest(args.server.read_bytes()),"create":True,"save":True,"save_as":True,"open_list":True,"artifact_and_saved_inputs":True,
                "exact_zip_copy":True,"source_head_replay":True,"restart_after_job_artifact_expiry":True,"parallel_template_copies":3,"saved_source_copies":2,"shared_template_sha256":original_sha,
                "shared_templates_preserved":True,"source_versions_preserved_on_fill":True,"schema":database_schema,"real_libreoffice":False,"rustfs_storage":bool(reference),"s3_conditional_create_verified":bool(getattr(reference,"conditional_create_verified",False)),"s3_direct_conditional_update_fixture_verified":bool(reference),"remote_gc_unpinned_version":bool(reference),"storage_backend":"s3" if reference else "local","provider":getattr(args,"provider","local"),"rich_content_edit_complete":False}
        output=ROOT/("test-results/s3-storage/"+args.provider+"-lifecycle.json" if reference else "test-results/native-document/lifecycle-e2e.json");output.parent.mkdir(parents=True,exist_ok=True)
        output.write_text(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
        print(json.dumps(result,ensure_ascii=False))

if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument("--server",type=Path,default=ROOT/"target/debug/lomcp")
    args=parser.parse_args();args.server=args.server.resolve(strict=True);anyio.run(run,args)
