#!/usr/bin/env python3
"""Real three-engine contract for the actual generated private-audit DDL.

Uses disposable databases and existing container-internal authentication. Only
synthetic binary fixtures are read; reports contain digests, never raw payloads.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import re
import sqlite3
import subprocess

from sql99_engine_contract import client, command, in_database, literal, fault_cleanup
from sql99_gate import ROOT, need
import sql99_schema as SCHEMA

J1, J2 = 'job_' + '1'*26, 'job_' + '2'*26
BLOB, CALL = 'rcp_' + '3'*26, 'llm_' + '4'*26
DIGEST = 'a'*64
PAYLOADS = {'prompt_body': bytes(range(256))*256,
            'response_body': bytes(range(256))*1024,
            'decoded_body': bytes(range(256))*128,
            'evaluation_body': bytes(range(256))*512,
            'decision_body': bytes(range(256))*512,
            'request_body': bytes(range(256))*512}


def binary(engine, payload):
    encoded = payload.hex()
    return "decode('" + encoded + "','hex')" if engine == 'postgresql' else "X'" + encoded + "'"


def value(engine, item):
    return binary(engine, item) if isinstance(item, bytes) else literal(item)


def insert(engine, table, row):
    return 'INSERT INTO ' + table + '(' + ','.join(row) + ') VALUES(' + ','.join(value(engine,v) for v in row.values()) + ');'


def projection(engine):
    c = SCHEMA.Column
    t = SCHEMA.Table
    tables = (
        t('jobs', (c('id','VARCHAR',30,False), c('tenant','VARCHAR',64,False)), ('id','tenant'), (), (), ()),
        t('llm_days', (c('tenant','VARCHAR',64,False),c('day','DECIMAL',None,False)), ('tenant','day'), (), (), ()),
        t('attempts', (c('job_id','VARCHAR',30,False),c('attempt','INTEGER',None,False),c('token','VARCHAR',128,False)), ('job_id','attempt','token'), (), (), ()),
    )
    return SCHEMA.render(tables, engine, 'test-only-external-key-projection', indexes=())


def setup(engine):
    script = (projection(engine) + (ROOT/SCHEMA.OUTPUTS[engine]).read_text()
              + (ROOT/SCHEMA.RECEIPT_OUTPUTS[engine]).read_text()
              + (ROOT/SCHEMA.FILL_OUTPUTS[engine]).read_text()
              + (ROOT/SCHEMA.PREVIEW_OUTPUTS[engine]).read_text())
    for job, tenant in ((J1,'tenant-a'), (J2,'tenant-a')):
        script += insert(engine,'jobs',{'id':job,'tenant':tenant})
        script += insert(engine,'attempts',{'job_id':job,'attempt':1,'token':'token-'+job})
        script += insert(engine,'llm_private_sessions',{'job_id':job,'tenant':tenant,'execution_digest':DIGEST,
                        'created_at':4000000000,'expires_at':4000001000})
    script += insert(engine,'llm_days',{'tenant':'tenant-a','day':4000000000})
    script += insert(engine,'llm_private_blobs',{'id':BLOB,'tenant':'tenant-a','origin_job_id':J1,'call_id':CALL,
        'request_digest':DIGEST,'prompt_digest':DIGEST,'prompt_body':PAYLOADS['prompt_body'],
        'response_body':PAYLOADS['response_body'],'decoded_body':PAYLOADS['decoded_body'],
        'receipt_source':'http_json','body_state':'complete','missing_reason':None,'response_status':200,
        'outcome':'success','state':'recorded','reserved_bytes':0,'stored_bytes':360448,
        'created_at':4000000000,'updated_at':4000000001})
    for job in (J1,J2):
        script += insert(engine,'llm_private_refs',{'job_id':job,'tenant':'tenant-a','batch':0,'blob_id':BLOB,
            'request_digest':DIGEST,'ref_source':'network' if job==J1 else 'cache','state':'complete',
            'evaluation_body':PAYLOADS['evaluation_body'],'reserved_bytes':0,'stored_bytes':131072,
            'created_at':4000000000,'expires_at':4000001000})
    script += insert(engine,'llm_private_job_days',{'job_id':J1,'tenant':'tenant-a','day':4000000000})
    script += insert(engine,'llm_private_cache',{'tenant':'tenant-a','cache_digest':DIGEST,'blob_id':BLOB,
                       'created_at':4000000000,'expires_at':4000001000})
    script += insert(engine,'llm_private_claims',{'tenant':'tenant-a','cache_digest':DIGEST,'job_id':J1,
        'job_attempt':1,'lease_token':'token-'+J1,'owner':'owner','created_at':4000000000,'expires_at':4000000100})
    script += insert(engine,'llm_private_blob_checks',{'blob_id':BLOB,'tenant':'tenant-a','payload_digest':DIGEST,'recorded_at':4000000001})
    script += insert(engine,'llm_private_fill_authorizations',{
        'job_id':J2,'tenant':'tenant-a','preview_job_id':J1,'execution_digest':DIGEST,
        'input_digest':DIGEST,'request_digest':DIGEST,'suggestion_digest':DIGEST,
        'values_digest':DIGEST,'policy_revision':'policy-1','policy_digest':DIGEST,
        'component_digest':DIGEST,'prompt_version':'prompt-1','mode':'automatic',
        'decision_body':PAYLOADS['decision_body'],'stored_bytes':135168,'state':'authorized',
        'created_at':4000000000,'expires_at':4000001000,'consumed_at':None,'report_digest':None})
    script += insert(engine,'llm_private_preview_requests',{
        'job_id':J1,'tenant':'tenant-a','input_digest':DIGEST,'request_digest':DIGEST,
        'request_body':PAYLOADS['request_body'],'stored_bytes':135168,
        'created_at':4000000000,'expires_at':4000001000})
    return script


def negative_cases(engine):
    blob = 'UPDATE llm_private_blobs SET '
    ref = 'UPDATE llm_private_refs SET '
    cases = [
        ('prompt_limit',blob+'prompt_body='+binary(engine,PAYLOADS['prompt_body']+b'x')),
        ('response_limit',blob+'response_body='+binary(engine,PAYLOADS['response_body']+b'x')),
        ('decoded_limit',blob+'decoded_body='+binary(engine,PAYLOADS['decoded_body']+b'x')),
        ('evaluation_limit',ref+'evaluation_body='+binary(engine,PAYLOADS['evaluation_body']+b'x')),
        ('i64_overflow','UPDATE llm_private_sessions SET expires_at=9223372036854775808'),
        ('negative_time','UPDATE llm_private_sessions SET created_at=-1'),
        ('retention_order','UPDATE llm_private_sessions SET expires_at=created_at'),
        ('missing_complete_body',blob+'response_body=NULL'),
        ('missing_reason_for_present_body',blob+"missing_reason='no_response'"),
        ('unobserved_status',blob+"receipt_source='unobserved'"),
        ('error_status_body',blob+'response_status=401'),
        ('unknown_status_body',blob+'response_status=NULL'),
        ('invalid_status',blob+'response_status=600'),
        ('invalid_outcome',blob+"outcome='unreviewed_error_text'"),
        ('invalid_reserved_state',blob+"state='reserved',outcome='reserved',reserved_bytes=1"),
        ('audit_reservation_limit',blob+'stored_bytes=1048577'),
        ('invalid_batch',ref+'batch=64'),
        ('missing_evaluation',ref+'evaluation_body=NULL'),
        ('completed_reservation',ref+'reserved_bytes=1'),
        ('oversize_identity',"UPDATE llm_private_sessions SET execution_digest='"+'a'*65+"'"),
        ('session_source_pin',"DELETE FROM jobs WHERE id='"+J1+"'"),
        ('live_blob_pin','DELETE FROM llm_private_blobs'),
        ('duplicate_cache',insert(engine,'llm_private_cache',{'tenant':'tenant-a','cache_digest':DIGEST,'blob_id':BLOB,'created_at':1,'expires_at':2})),
        ('cross_tenant_blob',insert(engine,'llm_private_cache',{'tenant':'tenant-b','cache_digest':DIGEST,'blob_id':BLOB,'created_at':1,'expires_at':2})),
        ('cross_job_lease',"UPDATE llm_private_claims SET job_id='"+J2+"'"),
        ('unknown_day','UPDATE llm_private_job_days SET day=4000000001'),
        ('checksum_length',"UPDATE llm_private_blob_checks SET payload_digest='"+'a'*65+"'"),
        ('checksum_orphan',"UPDATE llm_private_blob_checks SET blob_id='rcp_"+'9'*26+"'"),
        ('checksum_tenant',"UPDATE llm_private_blob_checks SET tenant='tenant-b'"),
        ('fill_decision_limit',"UPDATE llm_private_fill_authorizations SET decision_body="+binary(engine,PAYLOADS['decision_body']+b'x')),
        ('fill_storage_min',"UPDATE llm_private_fill_authorizations SET stored_bytes=4095"),
        ('fill_storage_max',"UPDATE llm_private_fill_authorizations SET stored_bytes=135169"),
        ('fill_invalid_mode',"UPDATE llm_private_fill_authorizations SET mode='implicit'"),
        ('fill_invalid_state',"UPDATE llm_private_fill_authorizations SET state='pending'"),
        ('fill_incomplete_consumption',"UPDATE llm_private_fill_authorizations SET state='consumed'"),
        ('fill_retention_order',"UPDATE llm_private_fill_authorizations SET expires_at=created_at"),
        ('fill_consumed_before_created',"UPDATE llm_private_fill_authorizations SET state='consumed',consumed_at=3999999999,report_digest='"+DIGEST+"'"),
        ('fill_unknown_job',"UPDATE llm_private_fill_authorizations SET job_id='job_"+'8'*26+"'"),
        ('fill_unknown_preview',"UPDATE llm_private_fill_authorizations SET preview_job_id='job_"+'9'*26+"'"),
        ('fill_digest_length',"UPDATE llm_private_fill_authorizations SET values_digest='"+'a'*65+"'"),
        ('preview_request_limit',"UPDATE llm_private_preview_requests SET request_body="+binary(engine,PAYLOADS['request_body']+b'x')),
        ('preview_storage_min',"UPDATE llm_private_preview_requests SET stored_bytes=4095"),
        ('preview_storage_max',"UPDATE llm_private_preview_requests SET stored_bytes=135169"),
        ('preview_retention_order',"UPDATE llm_private_preview_requests SET expires_at=created_at"),
        ('preview_unknown_job',"UPDATE llm_private_preview_requests SET job_id='job_"+'8'*26+"'"),
        ('preview_digest_length',"UPDATE llm_private_preview_requests SET request_digest='"+'a'*65+"'"),
    ]
    return cases


def check_payloads(engine, execute):
    found = []
    for column, payload in PAYLOADS.items():
        table = ('llm_private_refs' if column=='evaluation_body' else
                 'llm_private_fill_authorizations' if column=='decision_body' else
                 'llm_private_preview_requests' if column=='request_body' else
                 'llm_private_blobs')
        expression = f"encode({column},'hex')" if engine=='postgresql' else 'hex('+column+')'
        where = (" WHERE job_id='"+J1+"'" if table=='llm_private_refs' else
                 " WHERE job_id='"+J2+"'" if table=='llm_private_fill_authorizations' else '')
        actual = bytes.fromhex(execute('SELECT '+expression+' FROM '+table+where+';').strip())
        need(actual==payload,'exact binary roundtrip mismatch: '+column)
        found.append({'case':column+'_exact_binary_boundary','bytes':len(actual),'sha256':hashlib.sha256(actual).hexdigest()})
    return found


def lifetime_script():
    return ("DELETE FROM llm_private_fill_authorizations; DELETE FROM llm_private_preview_requests; DELETE FROM llm_private_claims; DELETE FROM llm_private_job_days; "
            "DELETE FROM llm_private_refs WHERE job_id='"+J1+"'; "
            "DELETE FROM llm_private_sessions WHERE job_id='"+J1+"'; "
            "DELETE FROM attempts WHERE job_id='"+J1+"'; DELETE FROM jobs WHERE id='"+J1+"'; "
            "SELECT (SELECT COUNT(*) FROM jobs WHERE id='"+J1+"'),"
            "(SELECT COUNT(*) FROM llm_private_blobs),(SELECT COUNT(*) FROM llm_private_refs),"
            "(SELECT COUNT(*) FROM llm_private_cache);")


def sqlite_run():
    with sqlite3.connect(':memory:', isolation_level=None) as conn:
        conn.execute('PRAGMA foreign_keys=ON')
        conn.executescript(setup('sqlite'))
        def execute(sql):
            return '\n'.join('\t'.join(str(x) for x in row) for row in conn.execute(sql))
        cases = check_payloads('sqlite',execute)
        for name,sql in negative_cases('sqlite'):
            try:
                conn.execute(sql)
            except sqlite3.IntegrityError as error:
                cases.append({'case':name,'constraint_rejected':True,'sqlite_errorcode':error.sqlite_errorcode})
            else:
                raise ValueError('SQLite constraint not enforced: '+name)
        # All rejected statements leave the original payload intact.
        check_payloads('sqlite',execute)
        for statement in lifetime_script().split(';')[:-2]:
            if statement.strip():conn.execute(statement)
        final=execute(lifetime_script().split(';')[-2])
        need(final=='0\t1\t1\t1','independent Blob retention failed')
        cases.append({'case':'origin_job_removed_new_reference_retains_blob','passed':True})
        return {'engine':'sqlite','version':sqlite3.sqlite_version,'cases':cases}


def container_run(engine, container):
    identity=json.loads(command(['docker','inspect','--format','{{json .Id}}',container]))
    image=json.loads(command(['docker','inspect','--format','{{json .Image}}',container]))
    def run(argv,script):
        output=command(argv,script+"\nSELECT 'engine-version'; SELECT version();\n").splitlines()
        need(len(output)==2 and output[0]=='engine-version','DDL setup framing failed')
        version=output[1]
        need((engine=='postgresql' and version.startswith('PostgreSQL 16.')) or
             (engine=='mariadb' and version.startswith('10.11.') and 'MariaDB' in version),'unreviewed engine version')
        _,prefix=client(engine,container)
        execute=lambda sql:command(argv,prefix+sql)
        cases=check_payloads(engine,execute)
        for name,sql in negative_cases(engine):
            result=subprocess.run(argv,input=prefix+"SELECT 'constraint-entry';\n"+sql+';\n',text=True,
                                  capture_output=True,timeout=60,check=False)
            need(result.returncode!=0 and result.stdout.splitlines()==['constraint-entry'],
                 'actual constraint failure not observed: '+name)
            if engine=='postgresql':
                match=re.search(r'ERROR:\s+(23502|23503|23505|23514|22001|22003)\b',result.stderr)
            else:
                match=re.search(r'ERROR\s+(1048|1062|1264|1406|1451|1452|4025)\b',result.stderr)
            need(match,'unexpected SQL error instead of constraint rejection: '+name)
            cases.append({'case':name,'constraint_rejected':True,'error_code':match[1]})
        check_payloads(engine,execute)
        need(execute(lifetime_script()).strip()=='0\t1\t1\t1','independent Blob retention failed')
        cases.append({'case':'origin_job_removed_new_reference_retains_blob','passed':True})
        return {'engine':engine,'version':version,'container_id':identity,'image_id':image,'cases':cases,
                'namespace_removed':True}
    return in_database(engine,container,setup(engine),run)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--postgres-container',default='udkp-postgres')
    parser.add_argument('--mariadb-container',default='dqc-mariadb')
    args=parser.parse_args()
    report={'status':'running','scope':'generated private-audit schema and external-key projections; not full database backends',
            'full_backend_compatibility':False,'started_at':datetime.now(timezone.utc).isoformat(),'engines':[]}
    stage='source'
    try:
        report['schema']=SCHEMA.check()
        report['inputs']={name:hashlib.sha256((ROOT/name).read_bytes()).hexdigest() for name in
                         ('scripts/sql99_schema.py','scripts/sql99_schema_contract.py','scripts/sql99_engine_contract.py')}
        stage='sqlite';report['engines'].append(sqlite_run())
        for engine,container in [('postgresql',args.postgres_container),('mariadb',args.mariadb_container)]:
            stage=engine
            result=container_run(engine,container)
            result['failure_cleanup']=fault_cleanup(engine,container)
            report['engines'].append(result)
        need(len({len(row['cases']) for row in report['engines']})==1,'engine case coverage differs')
        report['status']='passed'
    except (ValueError,OSError,subprocess.SubprocessError,sqlite3.Error) as error:
        report.update(status='failed',failed_stage=stage,error_type=type(error).__name__,
                      error_sha256=hashlib.sha256(str(error).encode()).hexdigest())
    report['finished_at']=datetime.now(timezone.utc).isoformat()
    encoded=json.dumps(report,indent=2)+'\n';digest=hashlib.sha256(encoded.encode()).hexdigest()
    directory=ROOT/'test-results/sql99-schema';directory.mkdir(parents=True,exist_ok=True)
    (directory/(digest+'.json')).write_text(encoded);(directory/'result.json').write_text(encoded)
    print('SQL99 schema real engine contract: '+report['status']+'; test-results/sql99-schema/'+digest+'.json')
    return 0 if report['status']=='passed' else 1


if __name__=='__main__':raise SystemExit(main())
