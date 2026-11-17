#!/usr/bin/env python3
"""Boot a real ARM64 Linux under QEMU TCG and exercise the target application.

No host binfmt registration, shared host filesystem or KVM is used.
The default has no network. Optional S3 cases expose only an explicit local
backend through restricted guestfwd. This is never a LibreOffice sandbox.
"""
import argparse
import asyncio
import base64
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import shlex
import subprocess
import struct
import sys
import tarfile
import tempfile
import time
import xml.etree.ElementTree as ET
import zipfile
import anyio

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "examples"))
from agent_mcp import DocumentAgent, canonical  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402
from agent_e2e import template  # noqa: E402
from word_samples_e2e import download  # noqa: E402

ROOTFS = ("alpine-minirootfs-3.24.3-aarch64.tar.gz", "4d3f80afaebd447c5591a63a73bde380a149fe8b2d85488cafabb2ff97551f50")
ISO = ("alpine-virt-3.24.3-aarch64.iso", "e34603080e942e9ebc670689eee77dd7a6551c823a6ff5a299e308ded268098f")


def need(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as source:
        for data in iter(lambda: source.read(1024 * 1024), b""):
            result.update(data)
    return result.hexdigest()


def checked(path, expected):
    need(path.is_file() and digest(path) == expected, "QEMU asset missing or digest mismatch")


def prepare(args, directory):
    from offline_release import verify_build, verify_elf
    artifact = verify_build(args.build_report, "aarch64")
    need(args.binary.resolve() == Path(artifact["binary"]).resolve(), "QEMU binary differs from build report")
    verify_elf(args.binary, "aarch64", Path("/base-devp/rust-builder-linux-musl-14.2.0/aarch64-linux-musl/bin/aarch64-linux-musl-readelf"))
    checked(args.assets / ROOTFS[0], ROOTFS[1])
    checked(args.assets / ISO[0], ISO[1])
    kernel = directory / "vmlinuz"
    subprocess.run(["xorriso", "-osirrox", "on", "-indev", str(args.assets / ISO[0]), "-extract", "/boot/vmlinuz-virt", str(kernel)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    base_initrd = directory / "alpine-initrd.gz"
    subprocess.run(["xorriso", "-osirrox", "on", "-indev", str(args.assets / ISO[0]), "-extract", "/boot/initramfs-virt", str(base_initrd)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    image = kernel.read_bytes()
    # Linux's EFI zboot wrapper is a PE application, not a directly bootable
    # AArch64 Image. Decode its documented payload fields before QEMU -kernel.
    # See drivers/firmware/efi/libstub/zboot-header.S in Linux v6.18.
    if image[:8] == b"MZ\0\0zimg":
        offset, size = struct.unpack_from("<II", image, 8)
        need(image[24:29] == b"gzip\0" and 64 <= offset < len(image) and 0 < size <= len(image)-offset, "invalid EFI zboot payload")
        with gzip.GzipFile(fileobj=io.BytesIO(image[offset:offset+size])) as compressed:
            image = compressed.read(128 * 1024 * 1024 + 1)
        need(len(image) <= 128 * 1024 * 1024, "kernel expansion limit")
    need(image[0x38:0x3c] == b"ARM\x64", "expected a raw AArch64 Linux Image")
    # xorriso preserves the ISO file mode, which can be read-only. This is an
    # isolated extracted copy; explicitly make it writable before decoding.
    need(kernel.is_file() and not kernel.is_symlink(), "unsafe extracted kernel")
    kernel.chmod(0o600)
    kernel.write_bytes(image)
    root = directory / "root"
    root.mkdir()
    with tarfile.open(args.assets / ROOTFS[0]) as archive:
        for member in archive:
            if member.issym() and member.linkname.startswith("/"):
                member.linkname = os.path.relpath(member.linkname.lstrip("/"), str(Path(member.name).parent))
            archive.extract(member, root, filter="data")
    for name in ["proc", "sys", "dev", "tmp", "state", "opt/lomcp", "state/data/tenants/local/inbox"]:
        (root / name).mkdir(parents=True, exist_ok=True)
    shutil.copy2(args.binary, root / "opt/lomcp/lomcp")
    (root / "opt/lomcp/lomcp").chmod(0o755)
    config = '[workspace]\nroot="/state/data"\n[server]\nmax_concurrency=2\n'
    storage = getattr(args, 'storage', None)
    if storage:
        port = args.s3_port
        guest_storage = {**storage, 'endpoint': f'http://10.0.2.100:{port}', 'credentials_file': '/state/s3-credentials.json'}
        config += '\n[storage]\n' + ''.join(key+' = '+json.dumps(value)+'\n' for key,value in guest_storage.items())
        credentials = root / 'state/s3-credentials.json'
        credentials.write_bytes(Path(storage['credentials_file']).read_bytes())
        credentials.chmod(0o600)
    database = getattr(args, 'database_config', None)
    if database:
        guest_database = {**database, 'host': '10.0.2.100',
                          'credentials_file': '/state/database-credentials.json', 'ca_file': '/state/database-ca.crt'}
        config += '\n[database]\n' + ''.join(key+' = '+json.dumps(value)+'\n' for key,value in guest_database.items())
        for name, source in [('database-credentials.json', database['credentials_file']), ('database-ca.crt', database['ca_file'])]:
            target = root / 'state' / name
            target.write_bytes(Path(source).read_bytes())
            target.chmod(0o600)
    (root / "state/config.toml").write_text(config)
    (root / "state/data/tenants/local/inbox/contract.docx").write_bytes(template())
    from inline_edit_e2e import gradient_fixture
    (root / "state/data/tenants/local/inbox/arm-painted.docx").write_bytes(gradient_fixture())
    (root / "etc/passwd").write_text((root / "etc/passwd").read_text()+"lomcp:x:10000:10000:lomcp:/state:/sbin/nologin\n")
    (root / "etc/group").write_text((root / "etc/group").read_text()+"lomcp:x:10000:\n")
    init = '''#!/bin/sh
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mkdir -p /dev/pts
mount -t devpts devpts /dev/pts
modprobe virtio_rng
chown -R 10000:10000 /state
find /state -type d -exec chmod 700 '{}' ';'
find /state -type f -exec chmod 600 '{}' ';'
while [ ! -c /dev/hvc0 ]; do sleep 1; done
exec 3<>/dev/hvc0
stty raw -echo <&3
printf 'LOMCP_QEMU_READY\\n' >&3
su -s /bin/sh -c '/opt/lomcp/lomcp serve --config /state/config.toml' lomcp <&3 >&3 3>&- 2>/state/service.log
echo LOMCP_SERVICE_EXITED
cat /state/service.log
while true; do sleep 60; done
'''
    if storage or database:
        # Only a connected private subnet, no default route or DHCP. QEMU's
        # restrict=on additionally blocks all but the explicit guestfwd rule.
        init = init.replace('modprobe virtio_rng\n', 'modprobe virtio_rng\nmodprobe virtio_net || exit 1\nip link set eth0 up || exit 1\nip addr add 10.0.2.15/24 dev eth0 || exit 1\n')
    (root / "init").write_text(init)
    (root / "init").chmod(0o755)
    # Vendor initramfs uses a flattened /usr alias; copying its module files
    # into the minirootfs avoids conflicting /usr-merge directory semantics.
    payload = gzip.decompress(base_initrd.read_bytes())
    offset = 0
    while offset + 110 <= len(payload):
        header = payload[offset:offset+110]
        need(header[:6] in {b"070701", b"070702"}, "unsupported vendor cpio")
        mode = int(header[14:22], 16)
        size = int(header[54:62], 16)
        namesize = int(header[94:102], 16)
        start = offset + 110
        name = payload[start:start+namesize-1].decode()
        data_start = (start+namesize+3) & ~3
        need(data_start+size <= len(payload), "truncated vendor cpio")
        if name == "TRAILER!!!":
            break
        parts = Path(name).parts
        if "modules" in parts and mode & 0o170000 == 0o100000:
            index = parts.index("modules")
            suffix = parts[index+1:]
            need(suffix and all(p not in {".", ".."} for p in suffix), "unsafe module path")
            target = root / "lib/modules"
            target = target.joinpath(*suffix)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(payload[data_start:data_start+size])
            target.chmod(0o644)
        offset = (data_start+size+3) & ~3
    # cpio receives a NUL-delimited list, independent of shell interpretation.
    names = ["."]+[p.relative_to(root).as_posix() for p in sorted(root.rglob("*"))]
    result = subprocess.run(["cpio", "--null", "-o", "-H", "newc", "--quiet"], input=b"\0".join(name.encode() for name in names)+b"\0", cwd=root, check=True, stdout=subprocess.PIPE)
    initrd = directory / "initrd.gz"
    initrd.write_bytes(gzip.compress(result.stdout, mtime=0))
    return kernel, initrd


async def lifecycle(agent):
    from document_lifecycle_e2e import edit
    specification = {'body': [
        {'kind': 'paragraph', 'runs': [{'text': 'ARM标题'}]},
        {'kind': 'paragraph', 'runs': [{'text': 'ARM原文<&>🙂'}]},
    ]}
    _, created = await agent.submit('lo_document', {'op': 'create', 'name': 'ARM-source.docx', 'document': specification, 'mode': 'async', 'idempotency_key': 'arm-create'})
    source = created['document']['file']
    before = await download(agent.client, created)
    draft, edited = await edit(agent, source, 'ARM修改<&>🙂', 'arm-edit')
    _, saved = await agent.submit('lo_document', {'op': 'save', 'input': draft['artifact']['id'], 'expected_input_sha256': draft['artifact']['sha256'], 'document_id': source['id'], 'expected_revision': 1, 'mode': 'async', 'idempotency_key': 'arm-save'})
    current = saved['document']['file']
    need(current['revision'] == 2 and await download(agent.client, saved) == edited, 'ARM save revision and exact ZIP copy')
    _, copied = await agent.submit('lo_document', {'op': 'save_as', 'input': current['id'], 'expected_input_sha256': current['artifact']['sha256'], 'name': 'ARM-copy.docx', 'mode': 'async', 'idempotency_key': 'arm-copy'})
    copy = copied['document']['file']
    need(copy['id'] != current['id'] and copy['revision'] == 1 and await download(agent.client, copied) == edited, 'ARM save_as independent exact copy')
    need(await download(agent.client, {'artifact': source['artifact']}) == before, 'ARM immutable original version retained')
    _, text = await agent.submit('lo_document', {'op': 'extract_text', 'input': copy['id'], 'mode': 'async'})
    page = json.loads((await agent.client.read_resource(text['document']['content_uri'])).contents[0].text)
    need(any(row.get('text') == 'ARM修改<&>🙂' for row in page['records']), 'ARM persisted text resource has edited content')
    _, bookmarks = await agent.submit('lo_document', {'op': 'bookmarks', 'input': copy['id'], 'mode': 'async'})
    need(bookmarks['document']['inventory']['records'] == 0, 'ARM empty bookmark snapshot')
    files = await agent.call('lo_document', {'op': 'list'})
    need({row['id'] for row in files['files']} == {source['id'], copy['id']}, 'ARM saved file list')
    return {'create': True, 'edit': True, 'save': True, 'save_as': True, 'immutable_source_version': True, 'text_resource': True, 'bookmarks': True}


async def exercise(socket_path, args):
    params = StdioServerParameters(command=sys.executable, args=[str(ROOT / "scripts/qemu_stdio_proxy.py"), "--socket", socket_path.name], cwd=str(socket_path.parent))
    async with Client(params, mode="legacy", read_timeout_seconds=120) as client:
        agent = DocumentAgent(client, timeout=120)
        await agent.discover()
        remote = bool(getattr(args, 'storage', None))
        need(agent.config['capabilities']['s3_storage'] == remote, 'ARM active storage backend capability')
        database = getattr(args, 'database_config', None)
        if database:
            need(agent.config['database_backend'] == database['backend'], 'ARM active external database identity')
        records = [{"id":f"arm-{i}", "values":{"name":f"ARM客户{i}<&>", "amount":{"type":"number", "value":"9007199254740993.005"}}} for i in range(3)]
        results = await agent.batch("contract.docx", records)
        if not all(row.get('state') == 'succeeded' for row in results):
            failures = [{key:row[key] for key in ['record_id','state','code','job_id'] if key in row}
                        for row in results if row.get('state') != 'succeeded']
            diagnostic = {'schema_version':1,'phase':'initial-contract-batch','provider':getattr(args,'provider','local'),
                          'binary_sha256':digest(args.binary),'failures':failures}
            path = args.result.with_name(args.result.stem+'-failed-jobs.json')
            path.write_text(json.dumps(diagnostic,indent=2)+'\n')
        need(all(row["state"] == "succeeded" for row in results), "ARM native subprocess document jobs failed")
        replay = await agent.batch("contract.docx", records)
        need([r["job_id"] for r in replay] == [r["job_id"] for r in results], "ARM idempotency failed")
        for index, row in enumerate(results):
            artifact = row["artifact"]
            data = bytearray()
            while len(data) < artifact["size_bytes"]:
                page = await client.read_resource(f'lomcp://outputs/{artifact["id"]}?offset={len(data)}&length=65536')
                page = json.loads(page.contents[0].text)
                chunk = base64.b64decode(page["data_base64"], validate=True)
                need(chunk and hashlib.sha256(chunk).hexdigest() == page["chunk_sha256"], "ARM chunk digest")
                data.extend(chunk)
            need(hashlib.sha256(data).hexdigest() == artifact["sha256"], "ARM artifact digest")
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                document = ET.fromstring(archive.read("word/document.xml"))
                visible = "".join(n.text or "" for n in document.iter("{http://schemas.openxmlformats.org/wordprocessingml/2006/main}t"))
                need(visible == f"合同ARM客户{index}<&>金额9,007,199,254,740,993.01", "ARM document values/precision")
                need(archive.read("customXml/readonly.xml") == b'<preserve exact="yes">{{name}}</preserve>', "ARM fidelity")
        lifecycle_result = await lifecycle(agent)
        if database:
            return {'protocol_version': str(client.protocol_version), 'documents': len(results),
                    'idempotent_replay': True, 'artifact_export_sha256': True,
                    'document_lifecycle': lifecycle_result, 'database_backend': database['backend'],
                    'tls_verify_full': database['tls'] == 'verify-full', 'shared_template_preserved': True}
        block_result = await template_blocks(agent)
        image_result = await image_injection(agent)
        from template_lists_e2e import exercise_lists
        list_result, _, _ = await exercise_lists(agent)
        from inline_edit_e2e import exercise_inline
        inline_result, _, _, _ = await exercise_inline(agent)
        from inline_edit_e2e import exercise_gradient
        paint_result = await exercise_gradient(agent)
        from block_edit_e2e import exercise_blocks
        block_edit_result, _, _, _ = await exercise_blocks(agent, "arm")
        if remote:
            reference = args.storage_reference
            source = template()
            need(reference.get('tenants/local/cas/'+hashlib.sha256(source).hexdigest()) == source, 'ARM S3 shared template remains immutable')
            for row in results:
                artifact = row['artifact']
                raw = reference.get('tenants/local/outputs/'+artifact['id'])
                need(len(raw) == artifact['size_bytes'] and hashlib.sha256(raw).hexdigest() == artifact['sha256'], 'Independent client verifies actual ARM S3 bytes')
            artifact=image_result['artifact'];raw=reference.get('tenants/local/outputs/'+artifact['id'])
            need(hashlib.sha256(raw).hexdigest()==artifact['sha256'],'Independent ARM S3 image output bytes')
            artifact=list_result['artifact'];raw=reference.get('tenants/local/outputs/'+artifact['id'])
            need(hashlib.sha256(raw).hexdigest()==artifact['sha256'],'Independent ARM S3 list output bytes')
            artifact=inline_result['artifact'];raw=reference.get('tenants/local/outputs/'+artifact['id'])
            need(hashlib.sha256(raw).hexdigest()==artifact['sha256'],'Independent ARM S3 inline edit output bytes')
            artifact=block_edit_result['artifact'];raw=reference.get('tenants/local/outputs/'+artifact['id'])
            need(hashlib.sha256(raw).hexdigest()==artifact['sha256'],'Independent ARM S3 block edit output bytes')
            artifact=paint_result['artifact'];raw=reference.get('tenants/local/outputs/'+artifact['id'])
            need(hashlib.sha256(raw).hexdigest()==artifact['sha256'],'Independent ARM S3 modern paint output bytes')
        return {"protocol_version":str(client.protocol_version), "documents":len(results), "idempotent_replay":True, "artifact_export_sha256":True, 'document_lifecycle': lifecycle_result, 'template_blocks': block_result, 'image_injection': image_result, 'template_lists': list_result, 'inline_edit': inline_result, 'modern_text_paint':paint_result, 'block_edit':block_edit_result, 's3_backend': remote, 'shared_template_preserved': True}


async def template_blocks(agent):
    need(agent.config['capabilities'].get('native_template_blocks') is True, 'ARM explicit block capability')
    body = [{'kind':'paragraph','runs':[{'text':text}]} for text in ['{{#each rows}}','{{name}}','{{#if enabled}}','YES','{{/if}}','{{/each}}']]
    _, created = await agent.submit('lo_document', {'op':'create','name':'ARM-block-template.docx','document':{'body':body},'mode':'async','idempotency_key':'arm-block-template'})
    file = created['document']['file']
    _, analyzed = await agent.submit('lo_template', {'op':'analyze','template':file['id'],'mode':'async'})
    need(analyzed['analysis']['schema_version']==3 and not analyzed['analysis']['defects'], 'ARM block analysis')
    _, result = await agent.submit('lo_fill', {'op':'fill','template':file['id'],'values':{'rows':{'type':'rows','value':[{'name':'甲<&>','enabled':{'type':'bool','value':True}},{'name':'乙','enabled':{'type':'bool','value':False}}]}},'mode':'async','idempotency_key':'arm-block-fill'})
    raw = await download(agent.client, result)
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        root = ET.fromstring(archive.read('word/document.xml'))
        visible = ''.join(n.text or '' for n in root.iter('{http://schemas.openxmlformats.org/wordprocessingml/2006/main}t'))
        need(visible=='甲<&>YES乙', 'ARM independent each/if oracle')
    need(result['summary']['block_count']==3 and result['summary']['block_iterations']==3, 'ARM block summary')
    original = await agent.call('lo_document', {'op':'open','document_id':file['id']})
    need(original['file']==file, 'ARM shared saved template revision preserved')
    return {'analyze':True,'each':True,'if':True,'immutable_source':True}


async def image_injection(agent):
    from image_injection_e2e import png, image, png_oracle, unzip, W, WP, PIC
    need(agent.config['capabilities'].get('native_images') is True,'ARM image capability')
    paragraph={'kind':'paragraph','runs':[{'text':'{{photo}}'}]}
    _,created=await agent.submit('lo_document',{'op':'create','name':'ARM-image-template.docx','document':{'body':[paragraph],'header':[paragraph]},'mode':'async','idempotency_key':'arm-image-template'})
    file=created['document']['file'];before=unzip(await download(agent.client,created))
    _,result=await agent.submit('lo_fill',{'op':'fill','template':file['id'],'values':{'photo':image(png([255,0,0,255]),'project owned ARM test pixels',True)},'mode':'async','idempotency_key':'arm-image-fill'})
    parts=unzip(await download(agent.client,result));media=[name for name in parts if name.startswith('word/media/lomcp-image-')]
    need(result['summary']['image_count']==2 and result['summary']['image_media_parts']==1 and len(media)==1,'ARM media dedup across stories')
    w,h,rows=png_oracle(parts[media[0]])
    need((w,h)==(2,2) and rows[0]==[[255,0,0,255],[0,0,255,128]] and rows[1]==[[0,0,0,0],[0,0,0,0]],'ARM independent normalized image pixels')
    need('word/_rels/header1.xml.rels' in parts,'ARM source-local header image relationship')
    ids=[]
    for name in ['word/document.xml','word/header1.xml']:
        doc=ET.fromstring(parts[name])
        ids.extend(n.attrib['id'] for n in doc.iter() if n.tag in {'{'+WP+'}docPr','{'+PIC+'}cNvPr'})
        need(len(list(doc.iter('{'+W+'}drawing')))==1,'ARM actual inline drawing')
    need(len(ids)==4 and len(set(ids))==4,'ARM unique image IDs')
    for name,data in before.items():
        if name not in {'word/document.xml','word/header1.xml','word/_rels/document.xml.rels','[Content_Types].xml'}:need(parts[name]==data,'ARM unrelated package bytes unchanged')
    opened=await agent.call('lo_document',{'op':'open','document_id':file['id']})
    need(opened['file']==file,'ARM image template source version preserved')
    return {'inline':True,'header':True,'independent_pixels':True,'immutable_source':True,'artifact':result['artifact']}


async def boot(args):
    runs = ROOT / 'test-runtime/arm-qemu-runs'
    runs.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.TemporaryDirectory(dir=runs, prefix="lomcp-arm-qemu-") as temporary:
        directory = Path(temporary)
        binary_sha256 = digest(args.binary)
        kernel, initrd = prepare(args, directory)
        need(digest(directory/"root/opt/lomcp/lomcp") == binary_sha256, "application changed while preparing QEMU")
        socket_path = directory / "mcp.sock"
        log = (directory / "boot.log").open("wb")
        network = ['-net', 'none']
        if getattr(args, 'storage', None):
            connector = shlex.join([sys.executable, str(ROOT/'scripts/qemu_s3_connector.py'), '--provider', args.provider])
            need(',' not in connector, 'QEMU guestfwd command path contains a comma')
            network = ['-netdev', f'user,id=s3,restrict=on,ipv6=off,guestfwd=tcp:10.0.2.100:{args.s3_port}-cmd:{connector}', '-device', 'virtio-net-pci,netdev=s3']
        if getattr(args, 'database_config', None):
            need(not getattr(args, 'storage', None), 'database fixture requires its own network scope')
            connector = shlex.join([sys.executable, str(ROOT/'scripts/qemu_database_connector.py'), '--endpoint-config', str(args.database_endpoint)])
            need(',' not in connector, 'QEMU database command path contains a comma')
            port = args.database_config['port']
            network = ['-netdev', f'user,id=metadata,restrict=on,ipv6=off,guestfwd=tcp:10.0.2.100:{port}-cmd:{connector}', '-device', 'virtio-net-pci,netdev=metadata']
        # UNIX socket names have a 108-byte kernel limit. Use relative names
        # from the private project-local VM directory on both sides.
        command = [str(args.qemu), "-machine", "virt,gic-version=3", "-accel", "tcg,thread=multi", "-cpu", "cortex-a72", "-smp", "2", "-m", "1024", "-display", "none", "-monitor", "none", "-qmp", "unix:qmp.sock,server=on,wait=off", *network, "-no-reboot", "-kernel", str(kernel), "-initrd", str(initrd), "-append", "rdinit=/init earlycon=pl011,0x9000000 console=ttyAMA0,115200 loglevel=7 nokaslr panic=-1", "-serial", "file:"+str(directory/"serial.log"), "-chardev", "socket,id=mcp,path=mcp.sock,server=on,wait=off", "-device", "virtio-serial-pci", "-device", "virtconsole,chardev=mcp", "-device", "virtio-rng-pci"]
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=directory)
        try:
            deadline = time.monotonic()+10
            while not socket_path.exists():
                need(process.poll() is None and time.monotonic()<deadline, "QEMU did not start")
                await anyio.sleep(0.05)
            with anyio.fail_after(240):
                result = await exercise(socket_path, args)
            record = {"schema_version":1, "status":"passed", "executor":"qemu-system-aarch64-tcg", "native_hardware":False, "network":"restricted-local-s3-guestfwd" if getattr(args, 'storage', None) else 'none', "binary_sha256":binary_sha256, "kernel_sha256":digest(kernel), "qemu_version":subprocess.check_output([str(args.qemu),"--version"],text=True).splitlines()[0], "result":result, "firecracker_lo_verified":False, "offline_install_verified":False}
            if getattr(args, 'storage', None):
                record.update(provider=args.provider, no_guest_default_route=True, bridge_sha256=digest(ROOT/'scripts/qemu_s3_connector.py'), isolated_bucket_removed=False)
            if getattr(args, 'database_config', None):
                record.update(network='restricted-database-tls-guestfwd', database_backend=args.database_config['backend'],
                              no_guest_default_route=True, bridge_sha256=digest(ROOT/'scripts/qemu_database_connector.py'),
                              bridge_buffers_sha256=digest(ROOT/'scripts/qemu_s3_connector.py'))
            args.result.parent.mkdir(parents=True, exist_ok=True)
            args.result.write_text(json.dumps(record, ensure_ascii=False, indent=2)+"\n")
            if not getattr(args, 'storage', None):
                print(canonical(record))
            return record
        except BaseException:
            args.result.parent.mkdir(parents=True, exist_ok=True)
            for source in [directory/"boot.log",directory/"serial.log"]:
                if source.is_file():
                    shutil.copyfile(source, args.result.parent/("failed-"+source.name))
            raise
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill();process.wait()
            log.close()


async def run(args):
    args.result.parent.mkdir(parents=True, exist_ok=True)
    initial = {'schema_version': 1, 'status': 'running', 'executor': 'qemu-system-aarch64-tcg',
               'binary_sha256': digest(args.binary), 'provider': getattr(args, 'provider', 'local')}
    args.result.write_text(json.dumps(initial, indent=2)+'\n')
    try:
        return await boot(args)
    except BaseException as error:
        # Do not leave a previous binary's passed result after a failed run,
        # and do not persist SDK/private IO exception text in this record.
        args.result.write_text(json.dumps({**initial, 'status': 'failed', 'failure_type': type(error).__name__}, indent=2)+'\n')
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--assets", type=Path, default=ROOT/"test-runtime/assets/arm-qemu")
    parser.add_argument("--build-report", type=Path, default=ROOT/"test-results/offline-build/application-build.json")
    parser.add_argument("--qemu", type=Path, default=Path("/usr/bin/qemu-system-aarch64"))
    parser.add_argument("--result", type=Path, default=ROOT/"test-results/arm-qemu-functional/result.json")
    parser.add_argument('--s3-provider', choices=['rustfs', 'minio', 'all'])
    args = parser.parse_args()
    if args.binary is None:
        from offline_release import verify_build
        args.binary = Path(verify_build(args.build_report, 'aarch64')['binary'])
    if args.s3_provider:
        from rustfs_storage_e2e import acceptance, PROVIDERS
        for provider in PROVIDERS if args.s3_provider == 'all' else [args.s3_provider]:
            item = argparse.Namespace(**vars(args))
            item.provider = provider
            item.s3_port = PROVIDERS[provider][1]
            item.result = args.result.with_name(args.result.stem+'-'+provider+args.result.suffix)
            with acceptance(provider) as (storage, reference):
                item.storage = storage
                item.storage_reference = reference
                record = anyio.run(run, item)
            record['isolated_bucket_removed'] = True
            item.result.write_text(json.dumps(record, ensure_ascii=False, indent=2)+'\n')
            print(canonical(record))
    else:
        anyio.run(run, args)
