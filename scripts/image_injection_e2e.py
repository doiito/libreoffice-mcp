#!/usr/bin/env python3
"""Actual MCP/Agent picture injection; ZIP/XML and stdlib PNG pixel oracle.

All fixtures are synthetic, licensed test pixels. No Office consumer claim.
"""
import argparse
import base64
import binascii
import hashlib
import io
import json
from pathlib import Path
import sqlite3
import struct
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
import zlib
import anyio
from agent_e2e import prepare,require
from template_blocks_e2e import fixture,p
from word_samples_e2e import download

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'examples'))
from agent_mcp import DocumentAgent,AgentFailure  # noqa:E402
from mcp import Client  # noqa:E402
from mcp.client.stdio import StdioServerParameters  # noqa:E402
W='http://schemas.openxmlformats.org/wordprocessingml/2006/main'
WP='http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing'
A='http://schemas.openxmlformats.org/drawingml/2006/main'
PIC='http://schemas.openxmlformats.org/drawingml/2006/picture'
R='http://schemas.openxmlformats.org/officeDocument/2006/relationships'
REL='http://schemas.openxmlformats.org/package/2006/relationships'
CT='http://schemas.openxmlformats.org/package/2006/content-types'
IMAGE_REL=R+'/image'
def digest(data):return hashlib.sha256(data).hexdigest()
def chunk(name,data):return struct.pack('>I',len(data))+name+data+struct.pack('>I',binascii.crc32(name+data)&0xffffffff)
def png(color):return b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',2,1,8,6,0,0,0))+chunk(b'IDAT',zlib.compress(bytes([0])+bytes(color)+bytes([0,0,255,128])))+chunk(b'IEND',b'')
def invalid_pixels():return b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',2,1,8,6,0,0,0))+chunk(b'IDAT',b'')+chunk(b'IEND',b'')
def image(data,license_note,extent=False):
 value={'data_base64':base64.b64encode(data).decode(),'license_note':license_note}
 if extent:value.update(width_emu=914400,height_emu=914400)
 return {'type':'image','value':value}
def unzip(data):
 with zipfile.ZipFile(io.BytesIO(data)) as archive:return {n:archive.read(n) for n in archive.namelist()}
def portrait():
 return f"""<w:sdt><w:sdtPr><w:alias w:val='portrait'/><w:id w:val='30'/><w:picture/><w:showingPlcHdr/></w:sdtPr><w:sdtContent><w:p><w:r><w:drawing xmlns:wp='{WP}' xmlns:a='{A}' xmlns:pic='{PIC}' xmlns:r='{R}'><wp:anchor behindDoc='1' relativeHeight='12' simplePos='0' locked='0' layoutInCell='1' allowOverlap='1'><wp:simplePos x='0' y='0'/><wp:positionH relativeFrom='column'><wp:posOffset>100</wp:posOffset></wp:positionH><wp:positionV relativeFrom='paragraph'><wp:posOffset>200</wp:posOffset></wp:positionV><wp:extent cx='1828800' cy='914400'/><wp:wrapSquare wrapText='bothSides'/><wp:docPr id='7' name='original'/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri='{PIC}'><pic:pic><pic:nvPicPr><pic:cNvPr id='8' name='original.png'/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed='rId1'/><a:srcRect l='12500'/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x='0' y='0'/><a:ext cx='914400' cy='914400'/></a:xfrm><a:prstGeom prst='rect'><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p></w:sdtContent></w:sdt>"""
def template():
 body=p('{{客户}}')+portrait()+p('{{#each rows}}')+p('{{photo}} {{行名}}')+p('{{/each}}')
 parts=unzip(fixture(body));parts['word/document.xml']=parts['word/document.xml'].replace(b'<w:sectPr/>',f"<w:sectPr><w:headerReference xmlns:r='{R}' w:type='default' r:id='rIdHeader'/></w:sectPr>".encode());parts['word/header1.xml']=f'<w:hdr xmlns:w="{W}">{p("{{photo}}")}</w:hdr>'.encode()
 parts['word/media/original.png']=png([0,255,0,255])
 parts['word/_rels/document.xml.rels']=f"<Relationships xmlns='{REL}'><!--preserve--><Relationship Id='rId1' Type='{IMAGE_REL}' Target='media/original.png'/><Relationship Id='rIdHeader' Type='{R}/header' Target='header1.xml'/></Relationships>".encode()
 parts['[Content_Types].xml']=parts['[Content_Types].xml'].replace(b'</Types>',b"<Override PartName='/word/media/original.png' ContentType='image/png'/><Override PartName='/word/header1.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml'/></Types>")
 out=io.BytesIO()
 with zipfile.ZipFile(out,'w',compression=zipfile.ZIP_STORED) as archive:
  for name,data in parts.items():archive.writestr(zipfile.ZipInfo(name,date_time=(2000,1,1,0,0,0)),data)
 return out.getvalue()
def png_oracle(data):
 require(data.startswith(b'\x89PNG\r\n\x1a\n'),'PNG signature');cursor=8;compressed=bytearray();width=height=None
 while cursor<len(data):
  size=struct.unpack('>I',data[cursor:cursor+4])[0];name=data[cursor+4:cursor+8];payload=data[cursor+8:cursor+8+size];crc=data[cursor+8+size:cursor+12+size]
  require(len(crc)==4 and (binascii.crc32(name+payload)&0xffffffff)==struct.unpack('>I',crc)[0],'PNG full chunk CRC')
  if name==b'IHDR':
   width,height,depth,color,_,_,interlace=struct.unpack('>IIBBBBB',payload);require(width<=1024 and height<=1024 and depth==8 and color==6 and interlace==0,'expected bounded RGBA8 normalization')
  if name==b'IDAT':compressed.extend(payload)
  cursor+=size+12
  if name==b'IEND':break
 require(cursor==len(data) and width and height,'PNG complete end');limit=height*(width*4+1);decoder=zlib.decompressobj();raw=decoder.decompress(compressed,limit+1);require(len(raw)==limit and decoder.eof and not decoder.unused_data,'PNG exact decoded bytes')
 previous=bytearray(width*4);rows=[];cursor=0
 for _ in range(height):
  mode=raw[cursor];cursor+=1;encoded=raw[cursor:cursor+width*4];cursor+=width*4;row=bytearray(width*4)
  for i,x in enumerate(encoded):
   left=row[i-4] if i>=4 else 0;above=previous[i];corner=previous[i-4] if i>=4 else 0
   if mode==0:predictor=0
   elif mode==1:predictor=left
   elif mode==2:predictor=above
   elif mode==3:predictor=(left+above)//2
   elif mode==4:
    pred=left+above-corner;dist=[abs(pred-left),abs(pred-above),abs(pred-corner)];predictor=[left,above,corner][dist.index(min(dist))]
   else:raise RuntimeError('unknown PNG filter')
   row[i]=(x+predictor)&255
  rows.append([list(row[i:i+4]) for i in range(0,len(row),4)]);previous=row
 return width,height,rows

def verify_output(data,original,index):
 parts=unzip(data);before=unzip(original);require(parts['word/media/original.png']==before['word/media/original.png'],'original template media immutable')
 for name,raw in before.items():
  if name not in {'word/document.xml','word/header1.xml','word/_rels/document.xml.rels','[Content_Types].xml'}:require(parts[name]==raw,'unrelated part bytes preserved')
 for name in ['word/_rels/document.xml.rels','[Content_Types].xml']:
  root=ET.fromstring(before[name]);raw=before[name]
  # Reviewed fixture entries have no nested children. Preserve their exact
  # spelling/quotes, independently of engine reports and serializer output.
  for snippet in [b"<Relationship Id='rId1' Type='"+IMAGE_REL.encode()+b"' Target='media/original.png'/>",b"<Override PartName='/word/media/original.png' ContentType='image/png'/>"]:
   if snippet in raw:require(snippet in parts[name],'original declaration bytes unchanged')
  require(len(list(ET.fromstring(parts[name])))>=len(list(root)),'declarations append')
 ids=[];bound=[]
 for story in ['word/document.xml','word/header1.xml']:
  doc=ET.fromstring(parts[story]);rels_name='word/_rels/'+Path(story).name+'.rels';rels={n.attrib['Id']:n.attrib for n in ET.fromstring(parts[rels_name])}
  for n in doc.iter():
   if n.tag in {'{'+WP+'}docPr','{'+PIC+'}cNvPr'}:ids.append(int(n.attrib['id']))
   if n.tag=='{'+A+'}blip':
    rel=rels[n.attrib['{'+R+'}embed']];require(rel['Type']==IMAGE_REL and 'TargetMode' not in rel,'internal source-local image relationship');target='word/'+rel['Target'];require(target in parts,'image target exists');bound.append(target)
 require(len(ids)==8 and len(set(ids))==8 and len(bound)==4,'new drawing IDs globally unique')
 generated={p for p in parts if p.startswith('word/media/lomcp-image-')};require(len(generated)==2 and set(bound)==generated,'normalized media reused across rows/stories')
 colors=[]
 for name in generated:
  w,h,rows=png_oracle(parts[name]);require((w,h)==(2,2) and rows[1]==[[0,0,0,0],[0,0,0,0]],'contain keeps frame and transparent padding');colors.append(rows[0][0]);require(rows[0][1]==[0,0,255,128],'source alpha/pixels preserved')
 require(sorted(colors)==sorted([[index*50,100,200,255],[200,50,100,255]]),'independent normalized image pixels')
 xml=parts['word/document.xml'];require(b"behindDoc='1' relativeHeight='12' simplePos='0' locked='0' layoutInCell='1' allowOverlap='1'" in xml,'anchor attributes preserved')
 for fragment in [b"<wp:extent cx='1828800' cy='914400'/>",b"<wp:wrapSquare wrapText='bothSides'/>",b"<wp:positionH relativeFrom='column'><wp:posOffset>100</wp:posOffset></wp:positionH>",b"<a:ext cx='914400' cy='914400'/>"]:require(fragment in xml,'frame and positioning unchanged')
 require(b'showingPlcHdr' not in xml,'picture placeholder state cleared');return parts

async def run(args):
 runs=ROOT/'test-runtime/image-injection-runs';runs.mkdir(parents=True,exist_ok=True,mode=0o700);provider=getattr(args,'provider',None) or 'local'
 report=ROOT/'test-results/image-injection'/(provider+'.json');report.parent.mkdir(parents=True,exist_ok=True);evidence={'status':'running','provider':provider,'server_sha256':digest(args.server.read_bytes())};report.write_text(json.dumps(evidence)+'\n')
 with tempfile.TemporaryDirectory(dir=runs,prefix='mcp-') as temporary:
  workspace,config=prepare(Path(temporary).resolve());storage=getattr(args,'storage',None);reference=getattr(args,'storage_reference',None)
  if storage:
   with config.open('a') as out:
    out.write('\n[storage]\n')
    for k,v in storage.items():out.write(k+' = '+json.dumps(v)+'\n')
  original=template();skip=fixture(p('{{#if enabled}}')+p('{{photo}}')+p('{{/if}}'))
  for name,data in [('images.docx',original),('image-skip.docx',skip)]:
   path=workspace/'tenants/local/inbox'/name;path.write_bytes(data);path.chmod(0o600)
  params=StdioServerParameters(command=str(args.server),args=['serve','--config',str(config)])
  async with Client(params,mode="legacy", read_timeout_seconds=75) as client:
   agent=DocumentAgent(client,timeout=30);await agent.discover();require(agent.config['capabilities']['native_images'],'actual image capability')
   _,analyzed=await agent.submit('lo_template',{'op':'analyze','template':'images.docx','mode':'async'});analysis=analyzed['analysis'];require(analysis['schema_version']==4 and not analysis['defects'],'picture-aware analysis')
   portrait_tag=next(t for t in analysis['tags'] if t['name']=='portrait');require(portrait_tag['sdt']['kind']=='picture' and portrait_tag['sdt']['picture']['layout']=='anchor','analysis geometry')
   records=[]
   for i in range(3):
    data=png([i*50,100,200,255]);records.append({'id':str(i),'values':{'客户':f'客户{i}','portrait':image(data,'portrait owned'),'photo':image(data,'photo owned',True),'rows':{'type':'rows','value':[{'行名':'first'},{'行名':'last','photo':image(png([200,50,100,255]),'row owned',True)}]}}})
   results=await agent.batch('images.docx',records);require(all(r['state']=='succeeded' for r in results),'three concurrent image documents');replay=await agent.batch('images.docx',records);require([r['job_id'] for r in results]==[r['job_id'] for r in replay],'image idempotency')
   for i,result in enumerate(results):
    data=await download(client,result);verify_output(data,original,i);require(result['summary']['image_count']==4 and result['summary']['image_media_parts']==2,'bounded image summary')
    if reference:require(reference.get('tenants/local/outputs/'+result['artifact']['id'])==data,'independent actual S3 output bytes')
   _,saved=await agent.submit('lo_document',{'op':'save_as','input':results[0]['artifact']['id'],'expected_input_sha256':results[0]['artifact']['sha256'],'name':'Images.docx','mode':'async','idempotency_key':'images-save-as'});require(saved['document']['saved'] and await download(client,saved)==await download(client,results[0]),'image artifact save_as exact copy')
   _,missing=await agent.submit('lo_fill',{'op':'fill','template':'images.docx','values':{},'mode':'async'});require(unzip(await download(client,missing))==unzip(original) and missing['summary']['image_count']==0,'missing images preserve full template')
   _,skipped=await agent.submit('lo_fill',{'op':'fill','template':'image-skip.docx','values':{'enabled':{'type':'bool','value':False},'photo':records[0]['values']['photo']},'mode':'async'});out=unzip(await download(client,skipped));require(out.keys()==unzip(skip).keys() and skipped['summary']['image_media_parts']==0,'false branch creates no media')
   failed=[]
   for values in [{'portrait':'wrong image type'}, {'photo':image(invalid_pixels(),'invalid pixels',True),'enabled':{'type':'bool','value':False}}]:
    name='images.docx' if 'portrait' in values else 'image-skip.docx'
    try:await agent.submit('lo_fill',{'op':'fill','template':name,'values':values,'mode':'async'})
    except AgentFailure as error:
     require(str(error)=='INVALID_VALUE' and error.job_id,'stable invalid image error');failed.append(error.job_id);status=await agent.call('lo_job',{'op':'status','job_id':error.job_id});require(status['attempt']==1,'invalid images do not retry')
    else:raise RuntimeError('invalid image succeeded')
   with sqlite3.connect(workspace/'state/jobs.db') as db:
    for job in failed:require(db.execute('SELECT count(*) FROM artifacts WHERE job_id=?',(job,)).fetchone()[0]==0,'failed images have no artifacts')
    for row in results:
     raw=json.loads(db.execute('SELECT result FROM jobs WHERE id=?',(row['job_id'],)).fetchone()[0]);audits=[t['image'] for t in raw['report']['filled'] if 'image' in t];require(len(audits)==4 and all(a['license_note'] for a in audits),'private durable image license audit');require('data_base64' not in json.dumps(raw['report']),'no raw image bytes in report')
   require((workspace/'tenants/local/inbox/images.docx').read_bytes()==original,'shared image template unchanged')
   if reference:require(reference.get('tenants/local/cas/'+digest(original))==original,'shared S3 image template CAS unchanged')
  evidence.update(status='passed',parallel_documents=3,images_per_document=4,new_media_per_document=2,independent_png_pixels=True,anchor_geometry_preserved=True,header_relationships=True,license_audit=True,idempotent_replay=True,save_as=True,source_preserved=True,failed_jobs_without_artifacts=2,s3=bool(reference))
 report.write_text(json.dumps(evidence,ensure_ascii=False,indent=2)+'\n');print('image injection real MCP, independent PNG pixels and immutable template: passed')

if __name__=='__main__':
 parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--server',type=Path,default=ROOT/'target/debug/lomcp');args=parser.parse_args();args.server=args.server.resolve(strict=True);anyio.run(run,args)
