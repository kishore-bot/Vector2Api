"""JSON-RPC 2.0 over one request body, with bounded batches.

Spec: JSON-RPC 2.0 Specification, 2010-03-26 (jsonrpc.org/specification). Target: 2.0.
Batches are arrays of requests and are answered as one array. Notifications (no `id`)
get no reply. Limits: 64 KiB per body, 16 entries per batch, duplicate object keys and
NaN/Infinity are rejected. Internal errors never reveal their text.

The methods are supplied by the caller. `operations_methods` exposes the shared
`Policy` as `operations.list` and `operations.call`; every call goes through `Policy.invoke`.
"""

import json
from collections.abc import Awaitable, Callable, Mapping

from vector2.core.unit import Caller
from vector2.protocols.policy import MAX_RESULT, Policy, PolicyDenied

VERSION = "2.0"
MAX_BODY = 64 * 1024
MAX_BATCH = 16
MAX_METHOD = 128

PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603
_CODES = {
    "E_NOT_FOUND": -32001, "E_FORBIDDEN": -32003, "E_APPROVAL": -32004,
    "E_OVERLOAD": -32005, "E_TOO_LARGE": -32006, "E_VALIDATION": INVALID_PARAMS,
    "E_INTERNAL": INTERNAL_ERROR,
}

Method = Callable[[object, Caller], Awaitable[object]]


def _pairs(items):
    out = {}
    for key, value in items:
        if key in out:
            raise ValueError("duplicate key")
        out[key] = value
    return out


def _reject_constant(name):
    raise ValueError("non-finite number")


def _error(request_id, code, message, reason=None):
    body = {"code": code, "message": message}
    if reason is not None:
        body["data"] = {"code": reason}
    return {"jsonrpc": VERSION, "id": request_id, "error": body}


def _valid_id(value) -> bool:
    return value is None or type(value) is str or (type(value) is int)


class Rpc:
    """Answer JSON-RPC requests with the given methods. `handle` returns None when there is nothing to send."""

    def __init__(self, methods: Mapping[str, Method], *, max_body: int = MAX_BODY, max_batch: int = MAX_BATCH):
        if not 0 < max_body <= MAX_BODY or not 0 < max_batch <= MAX_BATCH:
            raise ValueError("Use at most 64 KiB bodies and 16 batch entries")
        self._methods = dict(methods)
        self._max_body = max_body
        self._max_batch = max_batch

    async def handle(self, body: bytes, caller: Caller) -> bytes | None:
        if len(body) > self._max_body:
            return _dump(_error(None, INVALID_REQUEST, "Keep the request within 64 KiB."))
        try:
            parsed = json.loads(body, object_pairs_hook=_pairs, parse_constant=_reject_constant)
        except (ValueError, RecursionError):
            return _dump(_error(None, PARSE_ERROR, "The body is not valid JSON."))
        if type(parsed) is list:
            if not parsed or len(parsed) > self._max_batch:
                return _dump(_error(None, INVALID_REQUEST, "Send between 1 and 16 requests in a batch."))
            replies = [reply for item in parsed if (reply := await self._one(item, caller)) is not None]
            return _dump(replies) if replies else None
        reply = await self._one(parsed, caller)
        return _dump(reply) if reply is not None else None

    async def _one(self, item, caller):
        if type(item) is not dict:
            return _error(None, INVALID_REQUEST, "Each request is a JSON object.")
        notification = "id" not in item
        request_id = item.get("id")
        if not _valid_id(request_id):
            return _error(None, INVALID_REQUEST, "The id is a string, a whole number or null.")
        if item.get("jsonrpc") != VERSION:
            return None if notification else _error(request_id, INVALID_REQUEST, "Send \"jsonrpc\": \"2.0\".")
        method = item.get("method")
        if type(method) is not str or not method or len(method) > MAX_METHOD:
            return None if notification else _error(request_id, INVALID_REQUEST, "Send a method name.")
        params = item.get("params", {})
        if type(params) is not dict:
            return None if notification else _error(request_id, INVALID_PARAMS, "Send params as an object.")
        function = self._methods.get(method) if not method.startswith("rpc.") else None
        if function is None:
            return None if notification else _error(request_id, METHOD_NOT_FOUND, "Unknown method.")
        try:
            result = await function(params, caller)
            if notification:
                return None
            return {"jsonrpc": VERSION, "id": request_id, "result": result}
        except PolicyDenied as denied:
            code = _CODES.get(denied.code, INTERNAL_ERROR)
            return None if notification else _error(request_id, code, denied.message, denied.code)
        except Exception:
            return None if notification else _error(request_id, INTERNAL_ERROR, "Internal error.", "E_INTERNAL")


def operations_methods(policy: Policy, protocol: str = "jsonrpc") -> dict[str, Method]:
    """Expose the shared policy as two methods: list what the caller may use, and call one of them."""

    async def listing(params, caller):
        return {"operations": policy.visible(caller, protocol)}

    async def call(params, caller):
        if set(params) - {"name", "arguments"} or "name" not in params:
            raise PolicyDenied("E_VALIDATION", "Send a name and an arguments object.")
        return await policy.invoke(protocol, params["name"], params.get("arguments", {}), caller)

    return {"operations.list": listing, "operations.call": call}


def _dump(value) -> bytes:
    data = json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if len(data) > MAX_RESULT:
        data = json.dumps(_error(None, INTERNAL_ERROR, "Reply too large.", "E_TOO_LARGE"),
                          separators=(",", ":")).encode("utf-8")
    return data
