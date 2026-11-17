#!/usr/bin/env python3
"""Add the project document broker extension to a captured sandbox OpenAPI."""

import argparse
from copy import deepcopy
import json
from pathlib import Path

DOCUMENT_MEDIA = "application/vnd.osv.document-stream"
SHA = {"type": "string", "pattern": "^[a-f0-9]{64}$"}
TEXT = {"type": "string", "minLength": 1}
COUNT = {"type": "integer", "minimum": 0}


def object_schema(properties, required):
    return {"type": "object", "additionalProperties": False,
            "properties": properties, "required": required}


def response(schema, description="Document broker response."):
    return {"description": description, "content": {"application/json": {"schema": schema}}}


def extend(document):
    paths = document["paths"]
    existing = sum(method in {"get", "post", "delete", "put", "patch", "head", "options", "trace"}
                   for methods in paths.values() for method in methods)
    if existing != document["x-source-route-count"]:
        raise ValueError("upstream route denominator does not match paths")
    if any(path.startswith("/v1/document-") for path in paths):
        raise ValueError("document paths already exist; review the upstream contract")
    schemas = document["components"]["schemas"]
    if any(name.startswith("Document") for name in schemas):
        raise ValueError("document schemas already exist; review the upstream contract")
    ref = lambda name: {"$ref": "#/components/schemas/" + name}
    schemas["DocumentErrorOutput"] = object_schema({"code": TEXT}, ["code"])
    schemas["DocumentKeyInput"] = object_schema({"idempotency_key": TEXT}, ["idempotency_key"])
    schemas["DocumentFileOutput"] = object_schema(
        {"path": TEXT, "size_bytes": COUNT, "sha256": SHA},
        ["path", "size_bytes", "sha256"])
    schemas["DocumentOutputSpecInput"] = object_schema(
        {"path": TEXT, "max_bytes": {"type": "integer", "minimum": 1}},
        ["path", "max_bytes"])
    schemas["DocumentRequestInput"] = object_schema(
        {"protocol": TEXT, "broker_id": SHA, "tenant_scope": SHA,
         "idempotency_key": TEXT, "runtime_revision": SHA,
         "run": ref("RunRequestInput"),
         "inputs": {"type": "array", "items": ref("DocumentFileOutput"), "maxItems": 16},
         "outputs": {"type": "array", "items": ref("DocumentOutputSpecInput"), "minItems": 1, "maxItems": 16}},
        ["protocol", "broker_id", "tenant_scope", "idempotency_key",
         "run", "inputs", "outputs"])
    schemas["DocumentStatusOutput"] = object_schema(
        {"idempotency_sha256": SHA, "broker_id": SHA, "tenant_scope": SHA,
         "id": TEXT, "state": TEXT, "request_sha256": SHA, "runtime_revision": SHA,
         "created_at": {"type": "string", "format": "date-time"},
         "completed_at": {"type": "string", "format": "date-time"},
         "cleanup_confirmed": {"type": "boolean"}, "cancel_requested": {"type": "boolean"},
         "submission_fenced": {"type": "boolean"}, "code": {"type": "string"},
         "duration_ms": COUNT, "files": {"type": "array", "items": ref("DocumentFileOutput"), "maxItems": 16}},
        ["idempotency_sha256", "broker_id", "tenant_scope", "id", "state",
         "request_sha256", "runtime_revision", "created_at", "cleanup_confirmed",
         "cancel_requested", "duration_ms"])
    schemas["DocumentSubmitOutput"] = object_schema(
        {"status": ref("DocumentStatusOutput"), "reused": {"type": "boolean"}},
        ["status", "reused"])
    schemas["DocumentPolicyOutput"] = object_schema(
        {"broker_id": SHA, "tenant_scope": SHA, "protocol": TEXT,
         "backend": {"const": "firecracker-linux"}, "runtime_revision": SHA,
         "max_input_file_bytes": COUNT, "max_input_total_bytes": COUNT,
         "max_output_total_bytes": COUNT, "max_chunk_bytes": COUNT,
         "max_concurrent": {"type": "integer", "minimum": 1}},
        ["broker_id", "tenant_scope", "protocol", "backend", "runtime_revision",
         "max_input_file_bytes", "max_input_total_bytes", "max_output_total_bytes",
         "max_chunk_bytes", "max_concurrent"])
    legacy = document["paths"]["/v1/jobs"]["post"]["responses"]
    method_error = deepcopy(legacy["405"])
    application_error = deepcopy(legacy["default"])
    application_error["content"]["application/json"]["schema"] = {
        "anyOf": [ref("DocumentErrorOutput"), ref("APIErrorResponseOutput"),
                  ref("LegacyAPIErrorResponseOutput")]}
    binding_headers = [
        {"in": "header", "name": name, "required": True, "schema": SHA}
        for name in ("X-Document-Broker-ID", "X-Document-Tenant-Scope")]
    id_parameter = {"in": "path", "name": "id", "required": True, "schema": TEXT}
    index_parameter = {"in": "path", "name": "index", "required": True,
                       "schema": {"type": "integer", "minimum": 0, "maximum": 15}}

    def operation(name, handler, success, parameters=None, request_body=None):
        result = {"operationId": name, "summary": name, "x-go-handler": handler,
                  "x-capabilities-required": "Authenticated tenant, matching broker identity and signed Firecracker runtime.",
                  "responses": {**success, "405": deepcopy(method_error),
                                "default": deepcopy(application_error)}}
        if parameters:
            result["parameters"] = parameters
        if request_body:
            result["requestBody"] = request_body
        return result

    def json_body(name):
        return {"required": True, "content": {"application/json": {"schema": ref(name)}}}

    def ok(name):
        return {"200": response(ref(name))}

    paths["/v1/document-policy"] = {"get": operation(
        "documentPolicy", "documentPolicy", ok("DocumentPolicyOutput"))}
    paths["/v1/document-jobs"] = {"post": operation(
        "submitDocument", "submitDocument",
        {"200": response(ref("DocumentSubmitOutput")), "202": response(ref("DocumentSubmitOutput"))},
        binding_headers,
        {"required": True, "content": {DOCUMENT_MEDIA: {
            "schema": {"type": "string", "format": "binary"}}}})}
    paths["/v1/document-jobs/lookup"] = {"post": operation(
        "lookupDocument", "lookupDocument", ok("DocumentStatusOutput"),
        binding_headers, json_body("DocumentKeyInput"))}
    paths["/v1/document-jobs/cancel"] = {"post": operation(
        "cancelDocumentKey", "cancelDocumentKey", ok("DocumentStatusOutput"),
        binding_headers, json_body("DocumentKeyInput"))}
    paths["/v1/document-jobs/{id}"] = {"get": operation(
        "documentStatus", "documentStatus", ok("DocumentStatusOutput"),
        [id_parameter, *binding_headers])}
    paths["/v1/document-jobs/{id}/cancel"] = {"post": operation(
        "cancelDocument", "cancelDocument", ok("DocumentStatusOutput"),
        [id_parameter, *binding_headers])}
    paths["/v1/document-jobs/{id}/artifacts/{index}"] = {"get": operation(
        "documentChunk", "documentChunk",
        {"200": {"description": "Authenticated artifact chunk with SHA-256 and identity headers.",
                 "content": {"application/octet-stream": {"schema": {"type": "string", "format": "binary"}}}}},
        [id_parameter, index_parameter, *binding_headers] +
        [{"in": "query", "name": name, "required": True, "schema": COUNT}
         for name in ("offset", "length")])}
    paths["/v1/document-jobs"]["post"]["x-document-header-schema"] = ref("DocumentRequestInput")
    document["x-source-route-count"] = existing + 7
    return document


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    args = parser.parse_args()
    document = json.loads(args.path.read_text())
    extend(document)
    args.path.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n")
    print(f"extended sandbox OpenAPI to {document['x-source-route-count']} routes")


if __name__ == "__main__":
    main()
