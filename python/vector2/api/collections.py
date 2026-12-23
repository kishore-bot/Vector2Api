"""Offline API client collections generated from compiled operations."""

import json
import re
from urllib.parse import quote

from vector2.api.app import App
from vector2.core.plan import Operation, Parameter
from vector2.core.types import Shape

_NAME = "Vector2API"
_POSTMAN_SCHEMA = "https://schema.postman.com/collection/v2.1.0/collection.json"


def postman(app: App) -> dict:
    """Build a Postman v2.1 collection with client-side variables."""
    return {
        "info": {"name": _NAME, "schema": _POSTMAN_SCHEMA},
        "variable": [{"key": "base_url", "value": "", "type": "string"}],
        "item": [_postman_request(operation) for operation in _operations(app)],
    }


def bruno(app: App) -> dict[str, str]:
    """Build a Bruno collection as a mapping from relative paths to file contents.

    A QUERY operation is left out: a Bruno file has no block for that method, and
    its `query` block means query parameters."""
    files = {"bruno.json": json.dumps({"version": "1", "name": _NAME, "type": "collection"}, indent=2) + "\n"}
    served = [operation for operation in _operations(app) if operation.method != "QUERY"]
    for sequence, operation in enumerate(served, 1):
        slug = re.sub(r"[^a-z0-9]+", "-", operation.name.lower()).strip("-")
        files[f"{sequence:04d}-{slug[:80] or 'operation'}.bru"] = _bruno_request(operation, sequence)
    return files


def _operations(app: App) -> list[Operation]:
    return sorted(app._operations, key=lambda op: (op.path, op.method, op.name))


def _variable(name: str) -> str:
    return "{{" + name + "}}"


def _url(operation: Operation) -> str:
    # The router compares literal URI segments byte for byte. Keep characters
    # that the URI path grammar already allows.
    path = quote(operation.path, safe="/!$&'()*+,;=:@{}")
    for parameter in operation.path_params:
        path = path.replace(quote("{" + parameter.name + "}", safe="{}"), ":" + parameter.name)
    return path


def _description(parameter: Parameter) -> str:
    requirement = "Optional" if parameter.optional else "Required"
    return f"{requirement} {parameter.shape.kind}."


def _headers(operation: Operation) -> list[tuple[str, str, bool]]:
    headers = []
    if operation.body is not None:
        headers.append(("Content-Type", "application/json", False))
    if operation.streams:
        headers.append(("Accept", "text/event-stream", False))
    if operation.keyed:
        headers.append(("Idempotency-Key", _variable("idempotency_key"), True))
    return headers


def _body(shape: Shape) -> str:
    # Body variables are filled in with complete JSON values. Never copy model
    # defaults, which can hold private or deployment-specific values.
    if shape.kind == "list":
        return _variable("body")
    entries = [
        "  " + json.dumps(field.name, ensure_ascii=True) + ": " + _variable(f"body_{field.name}")
        for field in shape.fields
    ]
    if not entries:
        return "{}"
    return "{\n" + ",\n".join(entries) + "\n}"


def _postman_request(operation: Operation) -> dict:
    path = _url(operation)
    url = {
        "raw": _variable("base_url") + path,
        "host": [_variable("base_url")],
        "path": path[1:].split("/"),
        "query": [
            {"key": p.name, "value": _variable(f"query_{p.name}"), "description": _description(p),
             "disabled": p.optional}
            for p in operation.query_params
        ],
        "variable": [
            {"key": p.name, "value": _variable(f"path_{p.name}"), "description": _description(p)}
            for p in operation.path_params
        ],
    }
    auth = {"type": "noauth"} if operation.public else {
        "type": "bearer",
        "bearer": [{"key": "token", "value": _variable("token"), "type": "string"}],
    }
    request = {
        "method": operation.method,
        "url": url,
        "auth": auth,
        "header": [
            {"key": key, "value": value, "disabled": optional}
            for key, value, optional in _headers(operation)
        ],
    }
    if operation.body is not None:
        request["body"] = {
            "mode": "raw",
            "raw": _body(operation.body),
            "options": {"raw": {"language": "json"}},
        }
    return {"name": operation.name, "request": request}


def _bruno_request(operation: Operation, sequence: int) -> str:
    # Bruno uses key/value blocks. Prefixing a key with '~' disables it.
    method = operation.method.lower()
    auth = "none" if operation.public else "bearer"
    body = "none" if operation.body is None else "json"
    url = _variable("base_url") + _url(operation)
    required_query = [
        f"{quote(p.name)}={_variable(f'query_{p.name}')}" for p in operation.query_params if not p.optional
    ]
    if required_query:
        url += "?" + "&".join(required_query)
    blocks = [
        _block("meta", [f"name: {operation.name}", "type: http", f"seq: {sequence}"]),
        _block(method, [f"url: {url}", f"body: {body}", f"auth: {auth}"]),
    ]
    if operation.query_params:
        blocks.append(_block("params:query", [
            f"{'~' if p.optional else ''}{p.name}: {_variable(f'query_{p.name}')}"
            for p in operation.query_params
        ]))
    if operation.path_params:
        blocks.append(_block("params:path", [
            f"{p.name}: {_variable(f'path_{p.name}')}" for p in operation.path_params
        ]))
    if headers := _headers(operation):
        blocks.append(_block("headers", [
            f"{'~' if optional else ''}{key}: {value}" for key, value, optional in headers
        ]))
    if not operation.public:
        blocks.append(_block("auth:bearer", [f"token: {_variable('token')}"]))
    if operation.body is not None:
        blocks.append(_block("body:json", _body(operation.body).splitlines()))
    return "\n\n".join(blocks) + "\n"


def _block(name: str, lines: list[str]) -> str:
    return "\n".join([name + " {", *("  " + line for line in lines), "}"])
