#!/usr/bin/env python3
"""Real MCP explicit blocks, parallel Agent fill and immutable template copies.

Synthetic fixtures, independent ZIP/ElementTree oracle; no Office consumer claim.
Supports the same existing S3 acceptance configuration as file lifecycle tests.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
import anyio
from agent_e2e import prepare, require, template
from word_samples_e2e import download

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'examples'))
from agent_mcp import DocumentAgent, AgentFailure  # noqa:E402
from mcp import Client  # noqa:E402
from mcp.client.stdio import StdioServerParameters  # noqa:E402
W='{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'

def digest(data): return hashlib.sha256(data).hexdigest()
def p(text): return '<w:p><w:pPr><w:pStyle w:val="Body"/></w:pPr><w:r><w:t>'+text+'</w:t></w:r></w:p>'
def fixture(body):
    output=io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(template())) as source,zipfile.ZipFile(output,'w',compression=zipfile.ZIP_STORED) as target:
        for info in source.infolist():
            data=source.read(info.filename)
            if info.filename=='word/document.xml':
                data=('<w:document xmlns:w="'+W[1:-1]+'"><w:body>'+body+'<w:sectPr/></w:body></w:document>').encode()
            target.writestr(info,data)
    return output.getvalue()
def row(left,right):
    return '<w:tr><w:trPr><w:cantSplit/></w:trPr><w:tc><w:tcPr/>'+p(left)+'</w:tc><w:tc><w:tcPr/>'+p(right)+'</w:tc></w:tr>'
def table(rows): return '<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="2000"/></w:tblGrid>'+rows+'</w:tbl>'
def oracle(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        parts={name:archive.read(name) for name in archive.namelist()}
    root=ET.fromstring(parts['word/document.xml'])
    return parts,root,''.join(n.text or '' for n in root.iter(W+'t'))

async def run(args):
    runs=ROOT/'test-runtime/template-block-runs';runs.mkdir(parents=True,exist_ok=True,mode=0o700)
    report_path=ROOT/'test-results/template-blocks'/((getattr(args,'provider',None) or 'local')+'.json')
    report_path.parent.mkdir(parents=True,exist_ok=True)
    evidence={'status':'running','server_sha256':digest(args.server.read_bytes()),'provider':getattr(args,'provider',None) or 'local'}
    report_path.write_text(json.dumps(evidence)+'\n')
    with tempfile.TemporaryDirectory(dir=runs,prefix='mcp-') as temporary:
        workspace,config=prepare(Path(temporary).resolve())
        storage=getattr(args,'storage',None);reference=getattr(args,'storage_reference',None)
        if storage:
            with config.open('a') as out:
                out.write('\n[storage]\n')
                for key,value in storage.items(): out.write(key+' = '+json.dumps(value)+'\n')
        loop=p('{{#each rows}}')+p('{{name}}:{{amount:format=0.00}}')+p('{{#if enabled}}')+p('YES')+p('{{/if}}')+p('{{/each}}')
        rows=table(row('first {{name}}','{{#each rows}}')+row('last {{name}}','{{/each}}'))
        bad=p('{{#each rows}}')+'<w:p><w:pPr><w:sectPr/></w:pPr></w:p>'+p('{{/each}}')
        templates={'blocks.docx':fixture(loop),'rows.docx':fixture(rows),'bad-blocks.docx':fixture(bad)}
        for name,data in templates.items():
            path=workspace/'tenants/local/inbox'/name;path.write_bytes(data);path.chmod(0o600)
        params=StdioServerParameters(command=str(args.server),args=['serve','--config',str(config)])
        async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
            agent=DocumentAgent(client,timeout=30);await agent.discover()
            require(agent.config['capabilities']['native_template_blocks'] and agent.config['capabilities']['template_block_max_depth']==2,'block capabilities')
            _,analysis=await agent.submit('lo_template',{'op':'analyze','template':'blocks.docx','mode':'async','idempotency_key':'block-analysis'})
            analysis=analysis['analysis'];require(analysis['schema_version']==3 and not analysis['defects'],'complete block analysis')
            blocks=[t for t in analysis['tags'] if t['kind'] in {'each_block','if_block'}]
            require(len(blocks)==2 and next(t for t in blocks if t['name']=='enabled')['scopes']==['rows'],'analysis carries lexical scopes')
            tags=await client.read_resource('lomcp://templates/'+digest(templates['blocks.docx'])+'/tags')
            require(len([t for t in json.loads(tags.contents[0].text)['tags'] if 'block' in t])==2,'version-bound resource contains block descriptors')
            records=[{'id':str(i),'values':{'rows':{'type':'rows','value':[{'name':f'客户{i}<&>','amount':{'type':'number','value':'9007199254740993.005'},'enabled':{'type':'bool','value':True}},{'name':'末行','amount':{'type':'number','value':'1.2'},'enabled':{'type':'bool','value':False}}]}}} for i in range(3)]
            outputs=await agent.batch('blocks.docx',records)
            require(all(r['state']=='succeeded' for r in outputs),'three concurrent Agent fills')
            replay=await agent.batch('blocks.docx',records)
            require([r['job_id'] for r in outputs]==[r['job_id'] for r in replay],'block request idempotency')
            for i,result in enumerate(outputs):
                data=await download(client,result);parts,root,text=oracle(data)
                require(text==f'客户{i}<&>:9007199254740993.01YES末行:1.20','independent paragraph/condition/decimal oracle')
                require(len(list(root.iter(W+'p')))==3,'boundary paragraphs removed')
                require(parts['customXml/readonly.xml']==oracle(templates['blocks.docx'])[0]['customXml/readonly.xml'],'readonly bytes preserved')
                require(result['summary']['block_count']==3 and result['summary']['block_iterations']==3 and result['summary']['unfilled_count']==0,'block summary')
                require(b'_lomcp_scope' not in parts['word/document.xml'] and b'_lomcp_block' not in parts['word/document.xml'],'no temporary wrapper or slot leaks')
                if reference: require(reference.get('tenants/local/outputs/'+result['artifact']['id'])==data,'S3 output bytes match independently')
            _,row_result=await agent.submit('lo_fill',{'op':'fill','template':'rows.docx','values':records[0]['values'],'mode':'async','idempotency_key':'row-fill'})
            row_bytes=await download(client,row_result);_,root,text=oracle(row_bytes)
            require(text=='first 客户0<&>last 客户0<&>first 末行last 末行' and len(list(root.iter(W+'tr')))==4,'inclusive first/last data rows')
            require(len(list(root.iter(W+'cantSplit')))==4 and len(list(root.iter(W+'tblGrid')))==1,'row properties and grid preserved')
            _,saved=await agent.submit('lo_document',{'op':'save_as','input':row_result['artifact']['id'],'expected_input_sha256':digest(row_bytes),'name':'Expanded.docx','mode':'async','idempotency_key':'blocks-save-as'})
            require(await download(client,saved)==row_bytes and saved['document']['saved'],'save_as keeps exact output')
            _,missing=await agent.submit('lo_fill',{'op':'fill','template':'blocks.docx','values':{},'mode':'async'})
            require(oracle(await download(client,missing))[0]==oracle(templates['blocks.docx'])[0],'missing keeps whole template parts')
            require(missing['summary']['unfilled_count']==1 and missing['summary']['block_iterations']==0,'missing block reported')
            _,empty=await agent.submit('lo_fill',{'op':'fill','template':'blocks.docx','values':{'rows':{'type':'rows','value':[]}},'mode':'async'})
            require(oracle(await download(client,empty))[2]=='','empty rows remove body')
            bad_jobs=[]
            for name,values,code in [('blocks.docx',{'rows':'wrong'},'INVALID_VALUE'),('bad-blocks.docx',records[0]['values'],'UNSUPPORTED_TEMPLATE')]:
                try: await agent.submit('lo_fill',{'op':'fill','template':name,'values':values,'mode':'async'})
                except AgentFailure as error:
                    require(str(error)==code and bool(error.job_id),'stable failed block job');bad_jobs.append(error.job_id)
                    status=await agent.call('lo_job',{'op':'status','job_id':error.job_id})
                    require(status['attempt']==1 and status['state']=='failed','block errors do not retry')
                else: raise RuntimeError('invalid block fill succeeded')
            with sqlite3.connect(workspace/'state/jobs.db') as db:
                for job in bad_jobs: require(db.execute('SELECT count(*) FROM artifacts WHERE job_id=?',(job,)).fetchone()[0]==0,'failed expansion publishes no artifacts')
            for name,data in templates.items():
                require((workspace/'tenants/local/inbox'/name).read_bytes()==data,'common templates remain byte-identical')
        evidence.update(status='passed',parallel_documents=3,row_output_rows=4,idempotent_replay=True,save_as=True,missing_and_empty=True,failures_without_artifacts=2,source_templates_preserved=True,s3=bool(reference))
    report_path.write_text(json.dumps(evidence,ensure_ascii=False,indent=2)+'\n')
    print('template blocks real MCP, independent oracle and immutable sources: passed')

if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--server',type=Path,default=ROOT/'target/debug/lomcp')
    args=parser.parse_args();args.server=args.server.resolve(strict=True);anyio.run(run,args)
