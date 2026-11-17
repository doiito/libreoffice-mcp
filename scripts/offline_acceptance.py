#!/usr/bin/env python3
"""Native x64 package install/upgrade/rollback in a minimal disconnected Linux.

The target has only BusyBox and its loader: no Python, compiler, package manager
or download client. SDK and inspection run outside, talking through real stdio.
"""
import argparse
import base64
import copy
import hashlib
import io
import json
from pathlib import Path
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
import uuid
import xml.etree.ElementTree as ET
import zipfile
import anyio

from offline_release import ROOT, need, sha, verify_build
from package_offline import write_bundle
from agent_e2e import template
sys.path.insert(0, str(ROOT/"examples"))
from agent_mcp import DocumentAgent  # noqa: E402
from mcp import Client  # noqa: E402
from mcp.client.stdio import StdioServerParameters  # noqa: E402


def command(argv, expected=0):
    result = subprocess.run([str(v) for v in argv], capture_output=True, text=True, timeout=120)
    need(result.returncode == expected if expected is not None else result.returncode != 0, "acceptance command failed: "+str(argv[:2])+" "+result.stderr[-2000:])
    return result.stdout


def unpack(package, directory):
    with package.open("rb") as source:
        source.seek(-64, 2)
        footer = source.read(64)
        offset, length = struct.unpack("<QQ", footer[16:32])
        source.seek(0)
        installer = directory/"installer"
        installer.write_bytes(source.read(offset))
        raw = source.read(length)
        need(hashlib.sha256(raw).digest() == footer[32:], "package manifest changed")
        manifest = json.loads(raw)
        payload = {}
        for entry in manifest["files"]:
            data = source.read(entry["size"])
            need(len(data) == entry["size"] and hashlib.sha256(data).hexdigest() == entry["sha256"], "package data changed")
            payload[entry["path"]] = (data, entry["mode"])
    return installer, manifest, payload


def variants(package, directory, expected_binary):
    installer, original, payload = unpack(package, directory)
    need(hashlib.sha256(payload["bin/lomcp"][0]).hexdigest() == expected_binary, "packaged application differs from the current build")
    result = {"base":original["release"]}
    result["metadata_schema_version"] = original["metadata_schema_version"]
    for name in ["upgrade", "unrunnable", "preflight-hung", "preflight-flood", "traversal", "wrong-arch", "duplicate", "schema-mismatch", "schema-unknown", "schema-claim-mismatch"]:
        manifest = copy.deepcopy(original)
        content = dict(payload)
        manifest["release"] = "acceptance-"+name
        if name == "upgrade":
            data = b"package metadata revision; unchanged application build\n"
            content["provenance/acceptance-revision.txt"] = (data, 0o600)
            manifest["files"].append({"path":"provenance/acceptance-revision.txt", "size":len(data), "sha256":hashlib.sha256(data).hexdigest(), "mode":0o600})
        elif name == "unrunnable":
            data = b"#!/bin/sh\nexit 42\n"
            content["bin/lomcp"] = (data, 0o700)
            next(row for row in manifest["files"] if row["path"] == "bin/lomcp").update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
        elif name == "preflight-hung":
            data = b"#!/bin/sh\nsleep 120\n"
            content["bin/lomcp"] = (data, 0o700)
            next(row for row in manifest["files"] if row["path"] == "bin/lomcp").update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
        elif name == "preflight-flood":
            data = b'#!/bin/sh\nn=0; while [ "$n" -lt 5000 ]; do printf 0123456789abcdef; n=$((n+1)); done\n'
            content["bin/lomcp"] = (data, 0o700)
            next(row for row in manifest["files"] if row["path"] == "bin/lomcp").update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
        elif name == "traversal":
            entry = manifest["files"][0]
            content["../escaped"] = content[entry["path"]]
            entry["path"] = "../escaped"
        elif name == "wrong-arch":
            manifest["architecture"] = "aarch64"
        elif name == "duplicate":
            manifest["files"].append(copy.deepcopy(manifest["files"][0]))
        elif name == "schema-mismatch":
            manifest["metadata_schema_version"] = original["metadata_schema_version"] - 1
        elif name == "schema-unknown":
            manifest.pop("metadata_schema_version")
        elif name == "schema-claim-mismatch":
            data = b'#!/bin/sh\nprintf \'{"name":"lomcp","metadata_schema_version":9}\\n\'\n'
            content["bin/lomcp"] = (data, 0o700)
            next(row for row in manifest["files"] if row["path"] == "bin/lomcp").update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
        write_bundle(installer, manifest, content, directory/(name+".run"))
        result[name] = manifest["release"]
    for name in ["corrupt", "truncated"]:
        target = directory/(name+".run")
        shutil.copyfile(package, target)
        with target.open("r+b") as output:
            if name == "corrupt":
                output.seek(-65, 2)
                value = output.read(1)
                output.seek(-1, 1)
                output.write(bytes([value[0]^1]))
            else:
                output.truncate(target.stat().st_size-10)
    return result


async def exercise(container):
    parameters = StdioServerParameters(command="docker", args=["exec", "-i", container, "/work/app/bin/lomcp-serve"])
    async with Client(parameters, mode="legacy", read_timeout_seconds=75) as client:
        agent = DocumentAgent(client, timeout=30)
        await agent.discover()
        records = [{"id":f"offline-{i}", "values":{"name":f"离线{i}<&>", "amount":{"type":"number", "value":"9007199254740993.005"}}} for i in range(3)]
        results = await agent.batch("contract.docx", records)
        need(all(row["state"] == "succeeded" for row in results), "offline document jobs failed")
        for index, row in enumerate(results):
            artifact = row["artifact"]
            data = bytearray()
            while len(data) < artifact["size_bytes"]:
                response = await client.read_resource(f'lomcp://outputs/{artifact["id"]}?offset={len(data)}&length=65536')
                chunk = json.loads(response.contents[0].text)
                decoded = base64.b64decode(chunk["data_base64"], validate=True)
                need(decoded and hashlib.sha256(decoded).hexdigest() == chunk["chunk_sha256"], "offline artifact chunk digest")
                data.extend(decoded)
            need(hashlib.sha256(data).hexdigest() == artifact["sha256"], "offline artifact digest")
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                xml = ET.fromstring(archive.read("word/document.xml"))
                text = "".join(node.text or "" for node in xml.iter("{http://schemas.openxmlformats.org/wordprocessingml/2006/main}t"))
                need(text == f"合同离线{index}<&>金额9,007,199,254,740,993.01", "offline document content")
                need(archive.read("customXml/readonly.xml") == b'<preserve exact="yes">{{name}}</preserve>', "offline document fidelity")
        return [{"job_id":row["job_id"], "artifact":row["artifact"]} for row in results]


async def check_live_activation_block(container, expected_release, previous_release, execute, install_args):
    parameters = StdioServerParameters(command="docker", args=["exec", "-i", container, "/work/app/bin/lomcp-serve"])
    async with Client(parameters, mode="legacy", read_timeout_seconds=75) as client:
        await client.list_tools()
        for argv in [
            ("/input/base.run", *install_args),
            ("/input/upgrade.run", "rollback", "--prefix", "/work/app"),
            ("/input/upgrade.run", "uninstall", "--prefix", "/work/app"),
        ]:
            stdout = await anyio.to_thread.run_sync(lambda argv=argv: execute(*argv, expected=None))
            need(stdout == "", "installer changed activation while MCP service was running")
        status = json.loads(await anyio.to_thread.run_sync(
            lambda: execute("/input/upgrade.run", "status", "--prefix", "/work/app")))
        need(status["current"] == expected_release and status["history"][:2] == [expected_release, previous_release],
             "live-service rejection changed release history")


async def run(args):
    need(args.arch == platform.machine() == "x86_64", "native x86_64 acceptance required")
    artifact = verify_build(args.build_report, args.arch)
    packages = json.loads(args.packages.read_text())
    record = next(row for row in packages["packages"] if row["architecture"] == args.arch)
    package = Path(record["file"])
    need(sha(package) == record["sha256"], "offline package checksum mismatch")
    need(artifact["sha256"], "application build missing")
    identity = "lomcp-offline-"+uuid.uuid4().hex[:12]
    image = identity+":test"
    base = command(["docker", "image", "inspect", args.base_image, "--format", "{{index .RepoDigests 0}} {{.Architecture}}"]).strip().split()
    need(len(base) == 2 and base[1] == "amd64" and "@sha256:" in base[0], "native pinned base image unavailable")
    with tempfile.TemporaryDirectory(prefix="lomcp-offline-input-", dir=ROOT/"test-results") as temporary:
        directory = Path(temporary)
        directory.chmod(0o755)
        shutil.copyfile(package, directory/"base.run")
        identities = variants(package, directory, artifact["sha256"])
        (directory/"schema-previous.bin").write_bytes(
            (identities["metadata_schema_version"] - 1).to_bytes(4, "big")
        )
        (directory/"contract.docx").write_bytes(template())
        for path in directory.iterdir():
            path.chmod(0o755 if path.suffix == ".run" else 0o644)
        started = False
        try:
            command(["docker", "build", "--network", "none", "--pull=false", "--build-arg", "BASE_IMAGE="+base[0], "-f", ROOT/"deploy/offline/acceptance.Dockerfile", "-t", image, ROOT/"deploy/offline"])
            command(["docker", "run", "-d", "--rm", "--name", identity, "--network", "none", "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--pids-limit", "128", "--memory", "512m", "--cpus", "2", "--tmpfs", "/work:rw,exec,nosuid,nodev,size=384m,mode=1777", "--tmpfs", "/tmp:rw,nosuid,nodev,size=64m,mode=1777", "--mount", "type=bind,src="+str(directory)+",dst=/input,readonly", image])
            started = True
            execute = lambda *argv, expected=0: command(["docker", "exec", identity, *argv], expected)
            for bad in ["corrupt", "truncated", "traversal", "wrong-arch", "duplicate"]:
                execute("/input/"+bad+".run", "install", "--prefix", "/work/rejected", "--state", "/work/rejected-state", expected=None)
                execute("/bin/busybox", "test", "!", "-e", "/work/rejected")
            install_args = ["install", "--prefix", "/work/app", "--state", "/work/state"]
            execute("/input/base.run", *install_args)
            execute("/input/base.run", "status", "--prefix", "/work/app")
            for path in ["/work/state/data/tenants", "/work/state/data/tenants/local", "/work/state/data/tenants/local/inbox"]:
                execute("/bin/busybox", "mkdir", "-m", "700", path)
            execute("/bin/busybox", "cp", "/input/contract.docx", "/work/state/data/tenants/local/inbox/contract.docx")
            execute("/bin/busybox", "chmod", "600", "/work/state/data/tenants/local/inbox/contract.docx")
            config = execute("/bin/busybox", "sha256sum", "/work/state/config.toml")
            first = await exercise(identity)
            version = identities["metadata_schema_version"]
            database_file = "/work/state/data/state/jobs.db"
            execute("/bin/busybox", "dd", "if="+database_file,
                    "of=/work/schema-original.bin", "bs=1", "skip=60", "count=4")
            execute("/bin/busybox", "dd", "if=/input/schema-previous.bin",
                    "of="+database_file, "bs=1", "seek=60", "conv=notrunc")
            need(execute("/input/base.run", "status", "--prefix", "/work/app", expected=None) == "",
                 "status accepted a different actual database schema")
            need(execute("/input/upgrade.run", *install_args, expected=None) == "",
                 "upgrade activated against a different actual database schema")
            execute("/bin/busybox", "dd", "if=/work/schema-original.bin",
                    "of="+database_file, "bs=1", "seek=60", "conv=notrunc")
            status = json.loads(execute("/input/base.run", "status", "--prefix", "/work/app"))
            need(status["current"] == identities["base"], "database drift changed current release")
            need(status["database_inspection"]["database_schema_version"] == version,
                 "status omitted the actual database schema")
            state_lock = "/work/state/schema-lock.json"
            installation_record = "/work/app/installation.json"
            for protected in [state_lock, installation_record]:
                execute("/bin/busybox", "sed", "-i",
                        f's/"metadata_schema_version":{version}/"metadata_schema_version":{version-1}/',
                        protected)
                need(execute("/input/base.run", "status", "--prefix", "/work/app", expected=None) == "",
                     "status accepted a mismatched installed schema lock")
                execute("/bin/busybox", "sed", "-i",
                        f's/"metadata_schema_version":{version-1}/"metadata_schema_version":{version}/',
                        protected)
                execute("/input/base.run", "status", "--prefix", "/work/app")
            execute("/bin/busybox", "mv", "/work/state/config.toml", "/work/state/config.saved")
            need(execute("/input/base.run", "status", "--prefix", "/work/app", expected=None) == "",
                 "status accepted missing retained configuration")
            execute("/bin/busybox", "mv", "/work/state/config.saved", "/work/state/config.toml")
            execute("/input/base.run", "status", "--prefix", "/work/app")
            execute("/bin/busybox", "mv", "/work/state/data/service.lock", "/work/state/data/service.lock.saved")
            need(execute("/input/base.run", "status", "--prefix", "/work/app", expected=None) == "",
                 "status accepted a missing retained service lock")
            need(execute("/input/upgrade.run", *install_args, expected=None) == "",
                 "upgrade recreated a missing lock over an initialized database")
            execute("/bin/busybox", "mv", "/work/state/data/service.lock.saved", "/work/state/data/service.lock")
            execute("/input/base.run", "status", "--prefix", "/work/app")
            need(execute("/input/schema-mismatch.run", "install", "--prefix", "/work/other-app",
                         "--state", "/work/state", expected=None) == "",
                 "new installation prefix bypassed the retained state schema lock")
            execute("/bin/busybox", "test", "!", "-e", "/work/other-app/current")
            for name in ["schema-mismatch", "schema-unknown"]:
                need(execute("/input/"+name+".run", *install_args, expected=None) == "",
                     "incompatible schema candidate was activated")
                status = json.loads(execute("/input/base.run", "status", "--prefix", "/work/app"))
                need(status["current"] == identities["base"] and status["history"] == [identities["base"]],
                     "schema rejection changed activation history")
            need(first == await exercise(identity), "schema rejection changed persisted jobs or artifacts")
            need(execute("/input/schema-claim-mismatch.run", *install_args, expected=None) == "",
                 "binary schema claim was not checked against package metadata")
            status = json.loads(execute("/input/base.run", "status", "--prefix", "/work/app"))
            need(status["current"] == identities["base"], "schema claim rejection changed active version")
            failed = execute("/input/unrunnable.run", *install_args, expected=None)
            need(failed == "", "failed candidate emitted success")
            status = json.loads(execute("/input/base.run", "status", "--prefix", "/work/app"))
            need(status["current"] == identities["base"], "failed upgrade changed active version")
            for name in ["preflight-hung", "preflight-flood"]:
                need(execute("/input/"+name+".run", *install_args, expected=None) == "",
                     "bounded preflight candidate emitted success")
                if name == "preflight-hung":
                    execute("/bin/busybox", "pidof", "sleep", expected=None)
                status = json.loads(execute("/input/base.run", "status", "--prefix", "/work/app"))
                need(status["current"] == identities["base"] and status["history"] == [identities["base"]],
                     "bounded preflight rejection changed activation")
            execute("/input/upgrade.run", *install_args)
            second = await exercise(identity)
            need(first == second, "upgrade changed persisted idempotent jobs or artifacts")
            await check_live_activation_block(identity, identities["upgrade"], identities["base"], execute, install_args)
            execute("/bin/busybox", "dd", "if=/input/schema-previous.bin",
                    "of="+database_file, "bs=1", "seek=60", "conv=notrunc")
            need(execute("/input/upgrade.run", "rollback", "--prefix", "/work/app", expected=None) == "",
                 "rollback activated against a different actual database schema")
            execute("/bin/busybox", "dd", "if=/work/schema-original.bin",
                    "of="+database_file, "bs=1", "seek=60", "conv=notrunc")
            historical_manifest = "/work/app/releases/"+identities["base"]+"/bundle.json"
            execute("/bin/busybox", "sed", "-i",
                    f's/"metadata_schema_version": {version}/"metadata_schema_version": {version-1}/',
                    historical_manifest)
            need(execute("/input/upgrade.run", "rollback", "--prefix", "/work/app", expected=None) == "",
                 "rollback to incompatible historical schema was not rejected")
            status = json.loads(execute("/input/upgrade.run", "status", "--prefix", "/work/app"))
            need(status["current"] == identities["upgrade"], "rejected rollback changed active version")
            execute("/bin/busybox", "sed", "-i",
                    f's/"metadata_schema_version": {version-1}/"metadata_schema_version": {version}/',
                    historical_manifest)
            execute("/input/upgrade.run", "rollback", "--prefix", "/work/app")
            third = await exercise(identity)
            need(first == third, "rollback changed persisted jobs or artifacts")
            need(config == execute("/bin/busybox", "sha256sum", "/work/state/config.toml"), "configuration changed during upgrade")
            execute("/input/base.run", "uninstall", "--prefix", "/work/app")
            execute("/bin/busybox", "test", "-f", "/work/state/data/state/jobs.db")
            execute("/bin/busybox", "test", "!", "-e", "/work/app/bin/lomcp-serve")
            uninstalled = json.loads(execute("/input/base.run", "status", "--prefix", "/work/app"))
            need(uninstalled["current"] is None, "uninstalled status reported an active release")
            execute("/bin/busybox", "sed", "-i",
                    f's/"metadata_schema_version":{version}/"metadata_schema_version":{version-1}/', state_lock)
            need(execute("/input/base.run", "status", "--prefix", "/work/app", expected=None) == "",
                 "uninstalled status accepted an incompatible retained state")
            execute("/bin/busybox", "sed", "-i",
                    f's/"metadata_schema_version":{version-1}/"metadata_schema_version":{version}/', state_lock)
            need(execute("/input/schema-mismatch.run", *install_args, expected=None) == "",
                 "uninstall allowed a different schema to reconnect to retained data")
            execute("/bin/busybox", "test", "!", "-e", "/work/app/current")
            execute("/bin/busybox", "test", "-f", "/work/state/data/state/jobs.db")
            execute("/input/base.run", *install_args)
            need(first == await exercise(identity), "reinstall changed retained application data")
            result = {"schema_version":1, "status":"passed", "architecture":"x86_64", "executor":"native-minimal-linux-container", "network":"none", "target_user":"10000:10000", "base_image":base[0], "package_sha256":record["sha256"], "binary_sha256":artifact["sha256"], "documents":3, "mcp_sessions":6, "upgrade":"package metadata revision using the same application binary", "rollback":True, "incompatible_rollback_rejected_before_activation":True, "uninstall_reinstall_preserves_data":True, "incompatible_reinstall_rejected_with_retained_data":True, "new_prefix_cannot_bypass_state_schema_lock":True, "failed_candidate_preserves_active":True, "status_rejects_tampered_schema_locks_and_missing_config":True, "status_rejects_missing_service_lock":True, "actual_database_schema_drift_rejected":True, "live_service_blocks_install_rollback_uninstall":True, "preflight_timeout_rejected_before_activation":True, "preflight_output_limit_rejected_before_activation":True, "negative_packages_rejected_before_write":5, "schema_candidates_rejected_before_activation":3, "firecracker_lo_verified":False, "production_release":False}
            args.result.parent.mkdir(parents=True, exist_ok=True)
            args.result.write_text(json.dumps(result, ensure_ascii=False, indent=2)+"\n")
            print(json.dumps(result, ensure_ascii=False))
        finally:
            if started:
                command(["docker", "stop", "--time", "3", identity])
            subprocess.run(["docker", "image", "rm", image], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=["x86_64"], default="x86_64")
    parser.add_argument("--require-native", action="store_true")
    parser.add_argument("--base-image", default="alpine:3.22")
    parser.add_argument("--build-report", type=Path, default=ROOT/"test-results/offline-build/application-build.json")
    parser.add_argument("--packages", type=Path, default=ROOT/"test-results/offline-release/packages.json")
    parser.add_argument("--result", type=Path, default=ROOT/"test-results/offline-acceptance/result.json")
    anyio.run(run, parser.parse_args())
