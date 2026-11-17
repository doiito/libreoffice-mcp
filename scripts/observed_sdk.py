"""Acceptance-only observations around the official SDK's unchanged stdio.

No messages/IDs/arguments/results or raw stderr are retained. The transport
forwards the same objects without new awaits for recording, retries or changes
to the SDK's negotiation, timeout, process ownership or cleanup policy.
"""
from collections import deque
from contextlib import asynccontextmanager
from itertools import islice
import asyncio
import json
import os
from pathlib import Path
import select
import threading
import time
from types import SimpleNamespace

from service_diagnostics import DiagnosticCapture
from s3_timeout_diagnostics import snapshot

METHODS=frozenset({'server/discover','initialize','notifications/initialized','ping',
    'tools/list','tools/call','resources/list','resources/templates/list','resources/read',
    'prompts/list','prompts/get','notifications/cancelled','notifications/progress'})


def error_kinds(error):
    result=set();pending=[error];seen=0
    while pending and seen<64:
        current=pending.pop();seen+=1
        if isinstance(current,BaseExceptionGroup):pending.extend(current.exceptions[:64]);continue
        if isinstance(current,TimeoutError):result.add('timeout')
        elif isinstance(current,asyncio.CancelledError):result.add('cancelled')
        elif type(current).__name__=='MCPError':result.add('mcp_error')
        elif isinstance(current,OSError):result.add('transport_error')
        else:result.add('other')
    if pending:result.add('truncated')
    return sorted(result)


def error_codes(error):
    result=set();pending=[error];seen=0
    while pending and seen<64:
        current=pending.pop();seen+=1
        if isinstance(current,BaseExceptionGroup):pending.extend(current.exceptions[:64]);continue
        if type(current).__name__=='MCPError':
            code=getattr(current,'code',None)
            if type(code) is int and -(2**31)<=code<2**31:result.add(code)
    return sorted(result)[:8]


class WireTrace:
    def __init__(self):
        self.started=time.monotonic();self.first=[];self.recent=deque(maxlen=40)
        self.pending={};self.events=0
    def note(self,direction,item):
        envelope=getattr(item,'message',None)
        message=getattr(envelope,'root',envelope)
        method=getattr(message,'method',None)
        identifier=getattr(message,'id',None)
        key=identifier if ((type(identifier) is int and identifier.bit_length()<=64)
                           or (type(identifier) is str and len(identifier)<=256)) else None
        if method is not None:
            method=method if type(method) is str and method in METHODS else 'unknown'
            event='request' if key is not None else 'notification'
            if direction=='out' and key is not None and len(self.pending)<256:self.pending[key]=method
        elif message is not None and key is not None:
            method=self.pending.pop(key,'unknown') if direction=='in' else 'unknown'
            event='error' if getattr(message,'error',None) is not None else 'response'
        else:method='unknown';event='transport_exception' if isinstance(item,Exception) else 'unknown'
        row={'direction':direction,'event':event,'method':method,
             'elapsed_ms':min(int((time.monotonic()-self.started)*1000),86400000)}
        if event=='error':
            code=getattr(getattr(message,'error',None),'code',None)
            if type(code) is int and -(2**31)<=code<2**31:row['error_code']=code
        self.events=min(self.events+1,2**64-1)
        if len(self.first)<24:self.first.append(row)
        else:self.recent.append(row)
    def summary(self):
        return {'event_count':self.events,'events':[*self.first,*self.recent],
                'pending_requests':len(self.pending),'elapsed_ms':min(int((time.monotonic()-self.started)*1000),86400000)}


class StreamProxy:
    def __init__(self,stream,trace,direction):self.stream=stream;self.trace=trace;self.direction=direction
    def __getattr__(self,name):return getattr(self.stream,name)
    async def send(self,item):
        self.trace.note(self.direction,item)
        await self.stream.send(item)
    async def receive(self):
        item=await self.stream.receive()
        self.trace.note(self.direction,item)
        return item
    async def aclose(self):await self.stream.aclose()
    def __aiter__(self):return self
    async def __anext__(self):
        try:return await self.receive()
        except StopAsyncIteration:raise
        except Exception as error:
            import anyio
            if isinstance(error,anyio.EndOfStream):raise StopAsyncIteration from None
            raise
    async def __aenter__(self):
        await self.stream.__aenter__();return self
    async def __aexit__(self,*arguments):return await self.stream.__aexit__(*arguments)


class StderrPipe:
    def __init__(self):
        self.capture=DiagnosticCapture();self.lock=threading.Lock();self.stop=threading.Event()
        self.read_fd,write_fd=os.pipe();os.set_blocking(self.read_fd,False)
        self.writer=os.fdopen(write_fd,'w',encoding='utf-8')
        self.thread=threading.Thread(target=self.read,name='lomcp-acceptance-stderr',daemon=True)
        self.thread.start()
    def read(self):
        try:
            while True:
                ready,_,_=select.select([self.read_fd],[],[],0.05)
                if ready:
                    try:data=os.read(self.read_fd,8192)
                    except BlockingIOError:continue
                    if not data:break
                    with self.lock:self.capture.feed(data)
                elif self.stop.is_set():break
        except OSError:
            with self.lock:self.capture.collector_failed=True
        finally:
            with self.lock:self.capture.finish()
    def summary(self):
        with self.lock:return json.loads(json.dumps(self.capture.summary()))
    def close(self):
        self.writer.close();self.stop.set();self.thread.join(0.5)
        with self.lock:
            if self.thread.is_alive():self.capture.collector_failed=True
        os.close(self.read_fd)


def owned_process(binary,workspace,proc_root=Path('/proc')):
    """Observe only a direct child whose executable is the supplied server."""
    binary=Path(binary).resolve()
    try:
        # getpid() can be from a different PID namespace than mounted /proc.
        # Both the children list and stat.ppid must use /proc's own namespace.
        with (proc_root/'self/stat').open() as source:identity=source.read(8192)
        parent_pid=int(identity.split('(',1)[0].strip())
    except (OSError,ValueError):return {'ownership':'not_observed'}
    # Read only this process's thread children lists, bounded independently of
    # the host's process count. No command lines or ambient environments.
    identifiers=set()
    for task in islice((proc_root/'self/task').iterdir(),64):
        try:
            with (task/'children').open() as source:children=source.read(8192)
            for value in children.split():
                if value.isdecimal() and len(value)<=10:identifiers.add(value)
                if len(identifiers)>=256:break
        except OSError:continue
    for identifier in sorted(identifiers)[:256]:
        entry=proc_root/identifier
        try:
            fields=(entry/'stat').read_text().rsplit(')',1)[1].split()
            if int(fields[1])!=parent_pid or Path(os.readlink(entry/'exe'))!=binary:continue
            return {'ownership':'matched_direct_child',**snapshot(SimpleNamespace(pid=int(entry.name),returncode=None),workspace)}
        except (OSError,ValueError,IndexError):continue
    return {'ownership':'not_observed'}


class ObservedSession:
    def __init__(self):self.trace=WireTrace();self.failure=None;self.stderr=None
    def summary(self):return {'wire':self.trace.summary(),'failure':self.failure,'stderr':self.stderr}


@asynccontextmanager
async def transport(params,observation,workspace):
    from mcp.client.stdio import stdio_client
    pipe=StderrPipe()
    try:
        async with stdio_client(params,errlog=pipe.writer) as (read,write):
            try:
                yield StreamProxy(read,observation.trace,'in'),StreamProxy(write,observation.trace,'out')
            except BaseException as error:
                elapsed=min(int((time.monotonic()-observation.trace.started)*1000),86400000)
                observation.failure={'error_kinds':error_kinds(error),'error_codes':error_codes(error),
                                     'elapsed_ms':elapsed,'before_stdio_cleanup':True,
                                     'observed':owned_process(params.command,workspace),'stderr':pipe.summary()}
                raise
    finally:
        pipe.close();observation.stderr=pipe.summary()


def observed_client_factory(observations,workspace):
    from mcp import Client
    def factory(params,**options):
        observation=ObservedSession();observations.append(observation)
        actual_workspace=workspace(params) if callable(workspace) else workspace
        return Client(transport(params,observation,actual_workspace),**options)
    return factory
