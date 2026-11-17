"""Same production audit SQL with isolated projections; no full backend claim."""
import hashlib
import json
from sql99_schema import Column, Table, render


def projection(engine):
    # Only columns used by these queries. Actual complete DDL constraints have
    # their separate three-engine schema contract and Rust migration tests.
    definitions={
      'llm_private_sessions':('job_id:v30 tenant:v64 execution_digest:v64 created_at:n expires_at:n',('job_id','tenant')),
      'llm_private_blobs':('id:v30 tenant:v64 origin_job_id:v30 call_id:v30 request_digest:v64 prompt_digest:v64 prompt_body:b65536 receipt_source:v16 body_state:v16 missing_reason:v32? outcome:v32 state:v16 reserved_bytes:n stored_bytes:n created_at:n updated_at:n response_body:b262144? decoded_body:b32768? response_status:i?',('id','tenant')),
      'llm_private_refs':('job_id:v30 tenant:v64 batch:i blob_id:v30 stored_bytes:n reserved_bytes:n expires_at:n request_digest:v64? ref_source:v16? state:v16? evaluation_body:b131072? created_at:n?',('job_id','tenant','batch')),
      'llm_private_blob_checks':('blob_id:v30 tenant:v64 payload_digest:v64 recorded_at:n',('blob_id','tenant')),
      'llm_private_job_days':('job_id:v30 tenant:v64 day:n',('job_id','tenant','day')),
      'llm_private_cache':('tenant:v64 cache_digest:v64 blob_id:v30 created_at:n expires_at:n',('tenant','cache_digest')),
      'llm_private_claims':('tenant:v64 cache_digest:v64 job_id:v30 job_attempt:n lease_token:v64 owner:v64 created_at:n expires_at:n',('tenant','cache_digest')),
      'llm_private_fill_authorizations':('job_id:v30 tenant:v64 preview_job_id:v30 execution_digest:v64 input_digest:v64 request_digest:v64 suggestion_digest:v64 values_digest:v64 policy_revision:v64 policy_digest:v64 component_digest:v64 prompt_version:v64 mode:v16 decision_body:b131072 stored_bytes:n state:v16 created_at:n expires_at:n consumed_at:n? report_digest:v64?',('job_id','tenant')),
      'llm_private_preview_requests':('job_id:v30 tenant:v64 input_digest:v64 request_digest:v64 request_body:b131072 stored_bytes:n created_at:n expires_at:n',('job_id','tenant')),
    }
    tables=[]
    for name,(fields,primary) in definitions.items():
        columns=[]
        for field in fields.split():
            key,kind=field.split(':')
            nullable=kind.endswith('?');kind=kind.rstrip('?')
            if kind.startswith('v'):column=Column(key,'VARCHAR',int(kind[1:]),nullable)
            elif kind.startswith('b'):column=Column(key,'BINARY LARGE OBJECT',int(kind[1:]),nullable)
            else:column=Column(key,'INTEGER' if kind=='i' else 'DECIMAL',None,nullable)
            columns.append(column)
        tables.append(Table(name,tuple(columns),primary,(),(),()))
    return render(tables,engine,'test-only-audit-query-projection',indexes=())


def steps(direct,shared,inspect):
    request='d'*64;execution='e'*64
    prompt=json.dumps({'schema':'suggestion-audit-prompt/v1','request_digest':request,'prompt_version':'1.0.0',
                      'prompt_sha256':'f'*64,'system':'rules','user':'owned synthetic audit fixture',
                      'response_schema':{},'limits':{}},separators=(',',':')).encode()
    digest=hashlib.sha256(prompt).hexdigest();stored=4096+len(prompt);reserve=430080
    direct("INSERT INTO jobs(id,tenant,state,attempt,owner,lease_token,lease_until) VALUES('private-job','A','running',3,'worker','lease-token',90)")
    direct("INSERT INTO attempts(job_id) VALUES('private-job')")
    direct("INSERT INTO llm_jobs(job_id,tenant,charged,token_limit,preview_only,updated_at,execution_digest) VALUES('private-job','A',0,100,0,1,'"+execution+"')")
    direct("INSERT INTO llm_calls(id,job_id,tenant,state,owner,request_digest) VALUES('private-call','private-job','A','reserved','old-owner','dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd')")
    preview_body=b'{"private_preview_fixture":true}'
    preview_stored=4096+len(preview_body)
    preview_input='i'*64
    shared('private_preview_insert',('private-job','A',preview_input,request,preview_body,
        preview_stored,10,100))
    shared('private_preview_existing',('private-job','A'),'private_preview_existing_bound',
           (preview_input,request,100))
    shared('private_preview_load',('private-job','A'),'private_preview_load_visible',(1,))
    shared('private_preview_load',('private-job','a'),'private_preview_load_tenant_isolated',(0,))
    shared('private_preview_gc',(99,))
    inspect('private_preview_before_ttl_retained',"SELECT COUNT(*) FROM llm_private_preview_requests",(1,))
    shared('private_preview_gc',(100,))
    inspect('private_preview_active_job_retained',"SELECT COUNT(*) FROM llm_private_preview_requests",(1,))
    shared('audit_required',('private-job','A'),'audit_empty_session',(0,))
    shared('audit_session_insert',(execution,10,100,'private-job','A'))
    shared('audit_session',('private-job','A'),'audit_session_identity',(execution,100))
    shared('audit_required',('private-job','A'),'audit_required_bound',(1,))
    shared('audit_claim_insert',('claim',10,'A','private-job',3,'lease-token','worker',9))
    shared('audit_claim_lookup',('A','claim'),'audit_claim_identity',(90,))
    shared('audit_pending',('private-job','A','private-job','A'),'audit_pending_claim',(1,))
    shared('audit_claim_renew',(95,'A','private-job',3,'lease-token','worker',9))
    inspect('audit_claim_renewed',"SELECT created_at,expires_at FROM llm_private_claims WHERE tenant='A' AND cache_digest='claim'",(10,95))
    shared('audit_claim_delete',('A','claim','private-job',3,'lease-token','wrong-worker'))
    inspect('audit_wrong_claim_handle_retained',"SELECT COUNT(*) FROM llm_private_claims WHERE tenant='A' AND cache_digest='claim'",(1,))
    shared('audit_claim_delete',('A','claim','private-job',3,'lease-token','worker'))
    inspect('audit_exact_claim_handle_deleted',"SELECT COUNT(*) FROM llm_private_claims WHERE tenant='A' AND cache_digest='claim'",(0,))
    shared('audit_claim_insert',('claim',11,'A','private-job',3,'lease-token','worker',9))
    direct("INSERT INTO llm_private_claims(tenant,cache_digest,job_id,job_attempt,lease_token,owner,created_at,expires_at) VALUES"
           "('A','stale-attempt','private-job',2,'lease-token','worker',11,95),"
           "('A','stale-owner','private-job',3,'lease-token','old-worker',11,95),"
           "('A','expired','private-job',3,'lease-token','worker',11,49),"
           "('A','missing-job','absent',3,'lease-token','worker',11,95)")
    shared('audit_gc_claims',(49,))
    inspect('audit_gc_retains_only_current_claim',"SELECT COUNT(*) FROM llm_private_claims",(1,))
    shared('audit_claim_delete_job',('a','private-job'))
    inspect('audit_claim_delete_job_tenant_fenced',"SELECT COUNT(*) FROM llm_private_claims",(1,))
    shared('audit_claim_delete_job',('A','private-job'))
    inspect('audit_claim_delete_job_exact',"SELECT COUNT(*) FROM llm_private_claims",(0,))
    for name in ('one','two'):
        call='private-call' if name=='one' else 'second-call'
        if name=='two':direct("INSERT INTO llm_calls(id,job_id,tenant,state,owner,request_digest) VALUES('second-call','private-job','A','unknown','old-owner','dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd')")
        shared('audit_blob_insert',(name,call,request,digest,prompt,reserve,stored,10,10,'private-job','A'))
    total=512+preview_stored+2*(stored+reserve)
    shared('audit_usage',('A','A','private-job','A'),'audit_reserved_usage',(total,total,total,8,8))
    shared('audit_usage',('a','a','private-job','a'),'audit_usage_case_isolation',(total,0,0,8,0))
    shared('storage_usage',('A',),'audit_in_normal_storage',(total+8192+1024,total+8192+1024))
    for job,tenant,now,name,want in [('private-job','A',99,'visible',1),('private-job','a',99,'tenant',0),
        ('other','A',99,'job',0),('private-job','A',100,'expired',0)]:
        shared('audit_prompt',('private-call',tenant,job,now),'audit_prompt_'+name,(want,))
    shared('audit_pending',('private-job','A','private-job','A'),'audit_pending_two',(2,))
    shared('audit_close_call',(11,'private-call','a'))
    shared('audit_pending',('private-job','A','private-job','A'),'audit_close_wrong_tenant',(2,))
    shared('audit_close_call',(11,'private-call','A'))
    shared('audit_pending',('private-job','A','private-job','A'),'audit_one_released',(1,))
    shared('audit_recover',(12,'old-owner'))
    shared('audit_pending',('private-job','A','private-job','A'),'audit_same_owner_retained',(1,))
    shared('audit_recover',(12,'new-owner'))
    shared('audit_pending',('private-job','A','private-job','A'),'audit_old_owner_closed',(0,))
    inspect('audit_call_states_unchanged',"SELECT COUNT(*) FROM llm_calls WHERE state IN ('reserved','unknown')",(2,))
    shared('audit_v7_unchecked',(),'audit_no_old_receipts',(0,))
    direct("INSERT INTO llm_calls(id,job_id,tenant,state,request_digest,batch) VALUES('third-call','private-job','A','settled','"+request+"',1)")
    shared('audit_blob_insert',('three','third-call',request,digest,prompt,reserve,stored,12,12,'private-job','A'))
    raw=b'{"owned":true}';decoded=b'{}'
    shared('audit_record',(raw,decoded,'http_json','complete',None,200,'success',stored+len(raw)+len(decoded),13,'three','A',reserve))
    shared('audit_check_insert',('three','A',digest,13))
    shared('audit_receipt',('third-call','A','private-job',99),'audit_record_visible',(1,))
    shared('audit_receipt',('third-call','a','private-job',99),'audit_record_wrong_tenant',(0,))
    shared('audit_evaluation_insert',('private-job','A',1,'three',request,b'{"query_fixture":true}',4096+22,13,100))
    shared('audit_evaluation',('private-job','A',1,99),'audit_evaluation_visible',(1,))
    shared('audit_evaluation',('private-job','A',1,100),'audit_evaluation_expired',(0,))
    shared('audit_v7_unchecked',(),'audit_migration_refuses_unchecked_record',(1,))
    shared('audit_cache_insert',('A','cache','three',13,100))
    shared('audit_cache_index',('A','cache',99),'audit_cache_index_visible',('three',13,100))
    shared('audit_cache_origin',('three','A'),'audit_cache_origin_bound',('private-job','third-call'))
    shared('audit_cache_published',('A','cache','three',99),'audit_cache_published_visible',(1,))
    shared('audit_cache_published',('A','cache','three',100),'audit_cache_published_expired',(0,))
    shared('audit_cache_ref_insert',('private-job','A',2,'three',request,b'{"cache_query_fixture":true}',4096+28,13,100))
    inspect('audit_cache_ref_semantics',"SELECT COUNT(*) FROM llm_private_refs WHERE job_id='private-job' AND tenant='A' AND batch=2 AND blob_id='three' AND ref_source='cache' AND state='complete' AND reserved_bytes=0",(1,))
    input_digest='i'*64;values_digest='v'*64;suggestion_digest='s'*64;component='c'*64
    direct("INSERT INTO jobs(id,tenant,state,operation,input_digest) VALUES('fill-job','A','queued','fill','"+input_digest+"')")
    shared('audit_fill_preview',('private-job','A'),'audit_fill_preview_bound',
           ('running','fill',input_digest,execution,100,0))
    shared('audit_fill_refs',('private-job','A',99),'audit_fill_refs_verified',(2,))
    decision=b'{"private":"bounded fixture"}';authorization_stored=4096+len(decision)
    shared('audit_fill_insert',('fill-job','A','private-job',execution,input_digest,request,
        suggestion_digest,values_digest,'policy-1',digest,component,'1.0.0','automatic',decision,
        authorization_stored,13,100))
    shared('audit_fill_required',('fill-job','A'),'audit_fill_required_bound',(1,))
    shared('audit_fill_existing',('fill-job','A'),'audit_fill_existing_bound',
           (request,input_digest,'authorized',100))
    shared('audit_fill_load',('fill-job','A'),'audit_fill_load_bound',(1,))
    shared('audit_fill_consume',(99,digest,'fill-job','A',request,99))
    inspect('audit_fill_consumed',"SELECT COUNT(*) FROM llm_private_fill_authorizations WHERE job_id='fill-job' AND state='consumed' AND consumed_at=99 AND report_digest='"+digest+"'",(1,))
    shared('audit_gc_fill',(100,))
    inspect('audit_fill_active_job_retained',"SELECT COUNT(*) FROM llm_private_fill_authorizations WHERE job_id='fill-job'",(1,))
    direct("UPDATE jobs SET state='expired' WHERE id='fill-job'")
    shared('audit_gc_fill',(100,))
    inspect('audit_fill_expired_reclaimed',"SELECT COUNT(*) FROM llm_private_fill_authorizations WHERE job_id='fill-job'",(0,))
    direct("DELETE FROM jobs WHERE id='fill-job'")
    direct("INSERT INTO llm_private_refs(job_id,tenant,batch,blob_id,stored_bytes,reserved_bytes,expires_at) VALUES('private-job','A',0,'one',4096,131072,50)")
    direct("INSERT INTO llm_days VALUES('A',1,0,100,0,1)")
    direct("INSERT INTO llm_private_job_days VALUES('private-job','A',1)")
    for name in ('audit_gc_cache','audit_gc_claims','audit_gc_refs','audit_gc_job_days','audit_gc_sessions'):
        shared(name,(49,))
    inspect('audit_gc_before_ttl',"SELECT COUNT(*) FROM llm_private_sessions",(1,))
    shared('audit_gc_sessions',(100,))
    inspect('audit_active_job_pins_session',"SELECT COUNT(*) FROM llm_private_sessions",(1,))
    direct("UPDATE jobs SET state='expired' WHERE id='private-job'")
    shared('private_preview_gc',(100,))
    inspect('private_preview_terminal_job_reclaimed',"SELECT COUNT(*) FROM llm_private_preview_requests",(0,))
    for name in ('gc_llm_jobs','gc_attempts','gc_jobs'):shared(name,(100,))
    inspect('audit_normal_gc_preserves_job',"SELECT COUNT(*) FROM jobs",(1,))
    inspect('audit_normal_gc_preserves_cost',"SELECT COUNT(*) FROM llm_jobs",(1,))
    for name in ('audit_gc_cache','audit_gc_claims','audit_gc_refs','audit_gc_job_days'):
        shared(name,(100,))
    direct("INSERT INTO jobs(id,tenant,state) VALUES('cached-job','A','expired')")
    shared('audit_session_insert',(execution,20,200,'cached-job','A'))
    direct("INSERT INTO llm_private_refs(job_id,tenant,batch,blob_id,stored_bytes,reserved_bytes,expires_at) VALUES('cached-job','A',0,'one',4096,0,200)")
    shared('audit_gc_sessions',(100,));shared('audit_gc_checks',());shared('audit_gc_blobs',())
    inspect('audit_new_reference_keeps_old_blob',"SELECT COUNT(*) FROM llm_private_blobs",(1,))
    shared('audit_prompt',('private-call','A','private-job',100),'audit_old_job_access_not_revived',(0,))
    for name in ('gc_llm_jobs','gc_attempts','gc_jobs'):shared(name,(100,))
    # The projection deliberately does not claim production cascade behavior.
    direct('DELETE FROM llm_calls');shared('gc_llm_days',(2,100))
    for name in ('audit_gc_refs','audit_gc_job_days','audit_gc_sessions'):shared(name,(200,))
    shared('audit_gc_checks',());shared('audit_gc_blobs',());shared('gc_jobs',(200,))
    shared('audit_usage',('A','A','private-job','A'),'audit_fully_reclaimed',(0,0,0,0,0))
    inspect('audit_jobs_fully_reclaimed','SELECT COUNT(*) FROM jobs',(0,))


def output_sql(sql,name):
    # CLI framing never emits Prompt bytes. The original query executes as a
    # derived relation to check existence/tenant/TTL; real BLOB retrieval is
    # exercised by Rust and the separate exact-binary DDL contract.
    return 'SELECT COUNT(*) FROM ('+sql.rstrip(';')+') AS private_prompt_rows' if name in {'audit_prompt','audit_receipt','audit_evaluation','audit_fill_refs','audit_fill_load','private_preview_load'} else sql
