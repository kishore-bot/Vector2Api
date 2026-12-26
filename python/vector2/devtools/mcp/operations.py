"""Explicit local MCP capabilities for live app operations."""

import json
from urllib.parse import urlsplit

from vector2 import _native
from vector2.api.openapi import _input
from vector2.api.address import target
from vector2.core.errors import CliError
from vector2.core.unit import READ_METHODS

PREFIX = "app."
MAX_TOOLS = 32
MAX_VALUE_BYTES = 65536


class AppTools:
    """An operator's declaration of a small set of permitted local HTTP calls."""

    def __init__(self, app, selected, *, url, ca, token, level):
        try:
            parsed = urlsplit(url)
            port = parsed.port
            if (parsed.scheme != "https" or parsed.hostname not in {"127.0.0.1", "::1", "localhost"}
                    or not port or parsed.username is not None or parsed.password is not None
                    or parsed.path not in ("", "/") or parsed.query or parsed.fragment):
                raise ValueError
        except ValueError:
            raise CliError("Set a trusted local HTTPS origin and port for app tools.") from None
        if len(selected) > MAX_TOOLS or len(selected) != len(set(selected)):
            raise CliError("Choose up to 32 distinct app operations.")
        matches = {operation.name: operation for operation in app._operations}
        if len(matches) != len(app._operations):
            raise CliError("Give app tools distinct operation names.")
        self._operations = {}
        self._url = url.rstrip("/")
        self._ca = ca
        self._token = token
        self.tools = []
        for name in sorted(selected):
            operation = matches.get(name)
            if (operation is None or operation.streams or len(name) > 120 or not name.isascii()
                    or not all(part.isidentifier() for part in name.split("."))):
                raise CliError("Choose a declared, named unary app operation.")
            if not operation.mcp:
                raise CliError(f"{name} is marked mcp=False, so it cannot be an MCP tool.")
            if level == "read" or (operation.method not in READ_METHODS and not operation.mcp_read and level != "write"):
                continue
            if not operation.public and not token:
                raise CliError("Set VECTOR_MCP_TOKEN for selected authenticated operations.")
            tool = PREFIX + name
            self._operations[tool] = operation
            self.tools.append({"name": tool, "description": f"Invoke {name} on the configured app.",
                               "inputSchema": self._schema(operation)})

    @staticmethod
    def _schema(operation):
        fields, required = {}, []
        for location, parameters in (("path", operation.path_params), ("query", operation.query_params)):
            for parameter in parameters:
                key = f"{location}_{parameter.name}"
                fields[key] = _input(parameter.shape)
                if not parameter.optional:
                    required.append(key)
        if operation.body is not None:
            fields["body"] = _input(operation.body)
            required.append("body")
        schema = {"type": "object", "properties": fields, "required": required, "additionalProperties": False}
        return schema

    def visible(self, name):
        return isinstance(name, str) and name in self._operations

    def reads(self, name):
        """Whether the operation only reads. A name that is not declared counts as a read, so it is refused as before."""
        operation = self._operations.get(name)
        return operation is None or operation.method in READ_METHODS or bool(operation.mcp_read)

    def call(self, name, fields):
        operation = self._operations[name]
        arguments, provided = [], dict(fields)
        try:
            for category, parameters in (("path", operation.path_params), ("query", operation.query_params)):
                for parameter in parameters:
                    key = f"{category}_{parameter.name}"
                    if key not in provided:
                        continue
                    value = provided.pop(key)
                    if value is None and parameter.optional:
                        continue
                    if type(value) is bool:
                        value = str(value).lower()
                    if type(value) not in (str, int, float):
                        return _failure("E_VALIDATION")
                    arguments.append(f"{parameter.name}={value}")
            payload = b""
            headers = []
            if operation.body is not None:
                payload = json.dumps(provided.pop("body"), ensure_ascii=False, allow_nan=False).encode()
                headers.append(("content-type", "application/json"))
            if provided or len(payload) > MAX_VALUE_BYTES:
                return _failure("E_VALIDATION")
            path = target(operation, arguments)
            if len(path.encode()) > MAX_VALUE_BYTES:
                return _failure("E_TOO_LARGE")
            if not operation.public:
                headers.append(("authorization", f"Bearer {self._token}"))
            status, _, answer = _native.call(operation.method, self._url + path, headers, payload, self._ca, 5,
                                              max_body_bytes=MAX_VALUE_BYTES)
        except (OSError, ValueError, CliError, KeyError, RecursionError):
            return _failure("E_VALIDATION")
        if not 200 <= status < 300:
            return _failure({
                400: "E_VALIDATION", 401: "E_UNAUTHORIZED", 403: "E_FORBIDDEN",
                404: "E_NOT_FOUND", 409: "E_CONFLICT", 413: "E_TOO_LARGE",
                415: "E_MEDIA_TYPE", 422: "E_VALIDATION", 429: "E_RATE_LIMIT",
                503: "E_OVERLOAD", 504: "E_DEADLINE",
            }.get(status, "E_INTERNAL"))
        try:
            return {"value": json.loads(answer)} if answer else {"value": None}
        except (ValueError, RecursionError):
            return _failure("E_INTERNAL")


def _failure(code):
    return {"isError": True, "code": code}
