#!/usr/bin/env python3
"""Bounded independent S3 SigV4 client for acceptance, not service code."""
import datetime
import hashlib
import hmac
import json
from pathlib import Path
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


class S3Reference:
    def __init__(self, config):
        self.config = config
        self.endpoint = config["endpoint"].rstrip("/")
        self.bucket = config["bucket"]
        self.prefix = config["prefix"]
        self.credentials = json.loads(Path(config["credentials_file"]).read_text())
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def request(self, method, key="", *, data=b"", query=None, headers=None, limit=2*1024*1024):
        now = datetime.datetime.now(datetime.timezone.utc)
        date, timestamp = now.strftime("%Y%m%d"), now.strftime("%Y%m%dT%H%M%SZ")
        path = "/" + urllib.parse.quote(self.bucket + ("/"+key if key else ""), safe="/-_.~")
        query_string = "&".join(urllib.parse.quote(str(k), safe="-_.~")+"="+urllib.parse.quote(str(v), safe="-_.~") for k,v in sorted((query or {}).items()))
        payload_hash = hashlib.sha256(data).hexdigest()
        signed = {"host":urllib.parse.urlsplit(self.endpoint).netloc,
                  "x-amz-content-sha256":payload_hash,"x-amz-date":timestamp}
        signed.update({k.lower():v for k,v in (headers or {}).items()})
        if self.credentials.get("session_token"):
            signed["x-amz-security-token"] = self.credentials["session_token"]
        names = ";".join(sorted(signed))
        canonical_headers = "".join(k+":"+" ".join(signed[k].split())+"\n" for k in sorted(signed))
        canonical = "\n".join([method,path,query_string,canonical_headers,names,payload_hash])
        scope = date+"/"+self.config["region"]+"/s3/aws4_request"
        to_sign = "AWS4-HMAC-SHA256\n"+timestamp+"\n"+scope+"\n"+hashlib.sha256(canonical.encode()).hexdigest()
        def mac(key, text): return hmac.new(key,text.encode(),hashlib.sha256).digest()
        key_date = mac(("AWS4"+self.credentials["secret_access_key"]).encode(),date)
        signature = mac(mac(mac(mac(key_date,self.config["region"]),"s3"),"aws4_request"),to_sign).hex()
        signed["authorization"] = "AWS4-HMAC-SHA256 Credential="+self.credentials["access_key_id"]+"/"+scope+", SignedHeaders="+names+", Signature="+signature
        url = self.endpoint+path+("?"+query_string if query_string else "")
        request = urllib.request.Request(url,data=data if method in {"PUT","POST"} else None,headers=signed,method=method)
        try:
            response = self.opener.open(request,timeout=15)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            body = response.read(limit+1)
            if len(body)>limit: raise RuntimeError("independent S3 response exceeds budget")
            return response.status,dict(response.headers),body

    def get(self, relative, limit=50*1024*1024):
        status,_,body = self.request("GET",self.prefix+"/"+relative,limit=limit)
        if status != 200: raise RuntimeError("independent S3 GET failed with status "+str(status))
        return body

    def objects(self):
        # Fresh acceptance buckets are deliberately capped at 1000 objects.
        status,_,body = self.request("GET",query={"list-type":"2","prefix":self.prefix+"/","max-keys":"1000"})
        if status != 200: raise RuntimeError("independent S3 list failed with status "+str(status))
        root = ET.fromstring(body)
        ns = {"s":"http://s3.amazonaws.com/doc/2006-03-01/"}
        if root.findtext("s:IsTruncated",namespaces=ns) != "false":
            raise RuntimeError("acceptance object list exceeded its fixed bound")
        keys = [row.findtext("s:Key",namespaces=ns) for row in root.findall("s:Contents",ns)]
        if any(not key or not key.startswith(self.prefix+"/") for key in keys):
            raise RuntimeError("S3 returned a key outside the acceptance prefix")
        return keys
