"""Bounded, allowlisted stderr observations for service process acceptance.

Never preserve raw stderr: SDK errors and panic payloads can contain secrets.
The collector keeps fixed diagnostic records and a digest of a bounded prefix.
"""
import asyncio
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'examples'))
from lomcp_io_diagnostics import OPERATIONS as IO_OPERATIONS, io_snapshot, io_resource

CODES=frozenset({"SERVICE_FAILED","SHUTDOWN_TIMEOUT","SHUTDOWN_TASK_FAILED","SHUTDOWN_METADATA_FAILED","STORAGE_UNAVAILABLE",
    "STORAGE_UNCERTAIN","STORAGE_IDENTITY","STORAGE_INTEGRITY","WORKSPACE_IN_USE","WORKSPACE_UNAVAILABLE",
    "JOB_STORE_UNAVAILABLE","INVALID_CONFIGURATION","MCP_INITIALIZATION_FAILED","MCP_TASK_PANICKED",
    "MCP_TASK_CANCELLED","MCP_TERMINATION_UNKNOWN","MCP_DRAIN_TIMEOUT","MCP_INPUT_TASK_PANICKED","INVALID_MCP_FRAME","MCP_INPUT_IO_FAILED"})
STAGES=frozenset({"startup","tenant","initialize","serving","input","shutdown"})
PHASES=frozenset({"idle","claiming","reading","computing","publishing","recording_failure","maintenance_queued",
    "recovering_leases","cleaning_metadata","deleting_artifacts","recovering_publications","stopped","unknown"})


def bounded_int(value,maximum):
    return type(value) is int and 0<=value<=maximum


def tag(value):
    return isinstance(value,dict) and set(value)=={"phase","code"} and value["phase"] in STAGES and value["code"] in CODES


def shutdown(value):
    required={"reason","waiting_for","elapsed_ms","unjoined_worker_tasks","unjoined_maintenance_tasks","phases"}
    if not isinstance(value,dict) or not required<=set(value) or set(value)-required-{"io"}:return False
    if "io" in value and not io_snapshot(value["io"]):return False
    if value["reason"] not in {"deadline","task_failed","metadata_failed"} or value["waiting_for"] not in {"lock","worker","maintenance","metadata"}:return False
    if not bounded_int(value["elapsed_ms"],86400000):return False
    workers=value["unjoined_worker_tasks"];maintenance=value["unjoined_maintenance_tasks"];phases=value["phases"]
    if not isinstance(phases,dict) or not set(phases)<=PHASES or not all(bounded_int(n,257) for n in phases.values()):return False
    if workers is None or maintenance is None:return workers is None and maintenance is None and not phases and value["waiting_for"]=="lock"
    return bounded_int(workers,256) and bounded_int(maintenance,1) and sum(phases.values())==workers+maintenance


def diagnostic(value):
    if not isinstance(value,dict) or set(value)-{"phase","shutdown","earlier"} or value.get("phase") not in STAGES:return False
    if "shutdown" in value and not shutdown(value["shutdown"]):return False
    earlier=value.get("earlier",[])
    return isinstance(earlier,list) and len(earlier)<=3 and all(tag(item) for item in earlier)


def unique_object(items):
    result={}
    for key,value in items:
        if key in result:raise ValueError("duplicate diagnostic key")
        result[key]=value
    return result


class DiagnosticCapture:
    MAX_BYTES=256*1024
    MAX_LINE=8192
    MAX_RECORDS=16
    def __init__(self):
        self.buffer=bytearray();self.discard_line=False;self.records=[];self.rejected_lines=0
        self.seen_bytes=0;self.hashed_bytes=0;self.digest=hashlib.sha256();self.truncated=False;self.collector_failed=False
    def feed(self,data):
        self.seen_bytes=min(2**64-1,self.seen_bytes+len(data))
        keep=min(len(data),self.MAX_BYTES-self.hashed_bytes)
        self.digest.update(data[:keep]);self.hashed_bytes+=keep
        if keep<len(data):self.truncated=True
        # After the total capture ceiling, drain without parsing or retaining.
        data=data[:keep]
        position=0
        while position<len(data):
            end=data.find(b"\n",position)
            stop=len(data) if end<0 else end
            length=stop-position
            if not self.discard_line:
                if len(self.buffer)+length>self.MAX_LINE:
                    self.buffer.clear();self.discard_line=True;self.truncated=True
                else:self.buffer.extend(data[position:stop])
            if end<0:break
            if self.discard_line:self._reject()
            elif self.buffer:self._line(bytes(self.buffer))
            self.buffer.clear();self.discard_line=False;position=end+1
    def _reject(self):self.rejected_lines=min(65535,self.rejected_lines+1)
    def _line(self,line):
        if len(self.records)>=self.MAX_RECORDS:self.truncated=True;return
        try:
            value=json.loads(line,object_pairs_hook=unique_object)
            if not isinstance(value,dict) or set(value)-{"code","message","lifecycle"} or value.get("code")!="SERVICE_FAILURE" or value.get("message") not in CODES:
                self._reject();return
            if "lifecycle" in value and not diagnostic(value["lifecycle"]):self._reject();return
            self.records.append(value)
        except (ValueError,UnicodeError,TypeError,RecursionError):self._reject()
    def finish(self):
        if self.buffer or self.discard_line:self._reject()
        self.buffer.clear();self.discard_line=False
    def summary(self):
        return {"seen_bytes":self.seen_bytes,"prefix_bytes":self.hashed_bytes,"prefix_sha256":self.digest.hexdigest(),
                "truncated":self.truncated,"rejected_lines":self.rejected_lines,"collector_failed":self.collector_failed,"diagnostics":self.records}


async def collect(stream,capture):
    import anyio
    try:
        while True:capture.feed(await stream.receive(8192))
    except anyio.EndOfStream:pass
    except Exception:capture.collector_failed=True
    finally:capture.finish()


async def finish_collection(task,capture):
    try:await asyncio.wait_for(asyncio.shield(task),0.5)
    except TimeoutError:
        capture.collector_failed=True;task.cancel()
        try:await task
        except asyncio.CancelledError:pass
    return capture.summary()


class ServiceProcessFailure(RuntimeError):
    def __init__(self,observation):
        self.observation=observation
        super().__init__("service process failure: "+json.dumps(observation,sort_keys=True))


async def observe_live_io(peer,seconds=0.4):
    """One bounded observation after a failed assertion, never a work retry.

    Caller must own the protocol reader. No raw replies or exception text are
    retained. This extra diagnostic guard does not extend the original test's
    work deadline or turn its failure into a success.
    """
    import anyio
    try:
        with anyio.fail_after(seconds):
            reply=await peer.rpc('resources/read',{'uri':'lomcp://diagnostics/io'})
            contents=reply.get('contents') if isinstance(reply,dict) else None
            if not isinstance(contents,list) or len(contents)!=1 or not isinstance(contents[0],dict):
                return {'status':'invalid'}
            text=contents[0].get('text')
            if not isinstance(text,str) or len(text.encode())>16384:return {'status':'invalid'}
            value=json.loads(text,object_pairs_hook=unique_object)
            if not io_resource(value):return {'status':'invalid'}
            return {'status':'observed','value':value}
    except TimeoutError:return {'status':'timeout'}
    except Exception:return {'status':'unavailable'}
