"""MCP's newline-delimited JSON-RPC transport for local clients."""

import json
import math
from collections.abc import Callable
from importlib.metadata import PackageNotFoundError, version
from typing import BinaryIO

from vector2.devtools.guard.policy import Policy


_VERSIONS = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
_MAX_REQUEST = 256 * 1024
_MAX_RESPONSE = 1024 * 1024
_RESOURCES = {
    "vector://architecture": "architecture",
    "vector://contracts": "contracts",
    "vector://schemas": "schemas",
    "vector://docs": "docs",
}
_PROMPTS = {
    "explain_project": "Explain this project's units, operation routes and contracts. "
    "Read vector://architecture and vector://contracts before summarizing.",
    "review_change": "Review the proposed change against the project's architecture, "
    "contracts and schemas. Identify affected operations, compatibility risks and test gaps.",
}


class _ProtocolError(Exception):
    def __init__(self, code: int, message: str) -> None:
        self.code = code
        self.message = message


def _error(code: int, message: str, request_id: str | int | None = None) -> dict:
    response = {"jsonrpc": "2.0", "error": {"code": code, "message": message}}
    if request_id is not None:
        response["id"] = request_id
    return response


def _invalid_params(message: str) -> None:
    raise _ProtocolError(-32602, message)


def _finite_float(value: str) -> float:
    number = float(value)
    if not math.isfinite(number):
        raise ValueError("JSON numbers must be finite")
    return number


def _json_bytes(value: object) -> bytes:
    encoder = json.JSONEncoder(allow_nan=False, separators=(",", ":"))
    output = bytearray()
    for chunk in encoder.iterencode(value):
        # The default ASCII escaping makes each character exactly one byte.
        if len(output) + len(chunk) >= _MAX_RESPONSE:
            raise _ProtocolError(-32000, "Response is too large. Request a smaller result.")
        output.extend(chunk.encode("ascii"))
    return bytes(output)


class _Session:
    def __init__(self, tools: list[dict], call: Callable[[str, dict], dict],
                 resource: Callable[[str], object], policy: Policy, guard, app_tools=None) -> None:
        self.guard = guard
        self.app_tools = app_tools
        self.tools = [tool for tool in tools if policy.allows(tool["name"])]
        self.tool_names = {tool["name"] for tool in self.tools}
        self.resources = {uri: name for uri, name in _RESOURCES.items() if policy.allows(name)}
        self.prompts = {name: text for name, text in _PROMPTS.items() if policy.allows(name)}
        self.call = call
        self.resource = resource
        self.protocol_version = None
        self.ready = False

    def request(self, message: object) -> bytes | None:
        if (not isinstance(message, dict) or message.get("jsonrpc") != "2.0"
                or not isinstance(message.get("method"), str) or not message["method"]
                or "result" in message or "error" in message):
            return _json_bytes(_error(-32600, "Send a JSON-RPC 2.0 request or notification."))

        method = message["method"]
        params = message.get("params", {})
        if "id" not in message:
            if (method == "notifications/initialized" and self.protocol_version is not None
                    and isinstance(params, dict)):
                self.ready = True
            return None

        request_id = message["id"]
        if type(request_id) not in (int, str) or (isinstance(request_id, str) and len(request_id) > 1024):
            return _json_bytes(_error(-32600, "Use a string or integer request ID."))
        try:
            if not isinstance(params, dict):
                _invalid_params("Send params as an object.")
            result = self.dispatch(method, params)
            return _json_bytes({"jsonrpc": "2.0", "id": request_id, "result": result})
        except _ProtocolError as error:
            response = _error(error.code, error.message, request_id)
        except Exception:
            response = _error(-32603, "MCP request failed. Check the project and try again.", request_id)
        return _json_bytes(response)

    def dispatch(self, method: str, params: dict) -> dict:
        if method == "initialize":
            return self.initialize(params)
        if method == "ping":
            return {}
        if method == "server/discover":
            # New clients use Method Not Found to fall back to initialize.
            raise _ProtocolError(-32601, "Use initialize to negotiate the MCP version.")
        if not self.ready:
            raise _ProtocolError(-32000, "Complete MCP initialization before requesting project data.")

        if method in {"tools/list", "resources/list", "resources/templates/list", "prompts/list"}:
            if "cursor" in params:
                _invalid_params("Omit cursor when listing project capabilities.")
            if method == "tools/list":
                tools = [tool for tool in self.tools if self.guard is None or self.guard.visible(tool["name"])]
                if self.app_tools is not None and self.guard is not None and self.guard.operation_visible():
                    tools.extend(self.app_tools.tools)
                return {"tools": tools}
            if method == "resources/list":
                return {"resources": [
                    {"uri": uri, "name": name, "mimeType": "application/json"}
                    for uri, name in self.resources.items()
                ]}
            if method == "resources/templates/list":
                return {"resourceTemplates": []}
            return {"prompts": [
                {"name": name, "description": description}
                for name, description in self.prompts.items()
            ]}
        if method == "tools/call":
            name = params.get("name")
            arguments = params.get("arguments", {})
            if self.app_tools is not None and isinstance(name, str) and name.startswith("app."):
                return self._call_app(name, arguments)
            report = self.guard.pre(name, arguments) if self.guard else None
            if not isinstance(name, str) or name not in self.tool_names:
                _invalid_params("Choose a tool from tools/list.")
            if not isinstance(arguments, dict):
                _invalid_params("Send tool arguments as an object.")
            if report and report["decision"] != "ALLOW":
                if "G002" in report["codes"]:
                    _invalid_params("Check the tool arguments against tools/list and the project map.")
                payload = {"isError": True, **report}
            else:
                try:
                    payload = self.call(name, arguments)
                except ValueError:
                    _invalid_params("Check the tool arguments against tools/list and the project map.")
                if self.guard:
                    payload = self.guard.finish(name, payload)
            result = {"content": [{"type": "text", "text": _json_bytes(payload).decode("ascii")}]}
            if payload.get("isError") is True:
                result["isError"] = True
            elif self.protocol_version in _VERSIONS[:2]:
                result["structuredContent"] = payload
            return result
        if method == "resources/read":
            uri = params.get("uri")
            if self.guard:
                self.guard.access("resource", isinstance(uri, str) and uri in self.resources)
            if not isinstance(uri, str):
                _invalid_params("Send a resource URI as a string.")
            if uri not in self.resources:
                raise _ProtocolError(-32002, "Choose a resource URI from resources/list.")
            return {"contents": [{"uri": uri, "mimeType": "application/json",
                                  "text": _json_bytes(self.resource(self.resources[uri])).decode("ascii")}]}
        if method == "prompts/get":
            name = params.get("name")
            if self.guard:
                self.guard.access("prompt", isinstance(name, str) and name in self.prompts and params.get("arguments", {}) == {})
            if not isinstance(name, str) or name not in self.prompts:
                _invalid_params("Choose a prompt from prompts/list.")
            if params.get("arguments", {}) != {}:
                _invalid_params("Omit arguments for this prompt.")
            return {"messages": [{"role": "user", "content": {"type": "text", "text": self.prompts[name]}}]}
        raise _ProtocolError(-32601, "Use a supported MCP method.")

    def _call_app(self, name, arguments):
        declared = self.app_tools.visible(name) and isinstance(arguments, dict)
        forbidden = {"isError": True, "code": "E_FORBIDDEN"}
        if self.guard is None:
            payload = forbidden
        elif self.app_tools.reads(name):
            # Reads only need the policy and the audit, as before.
            audit = self.guard.operation_access(declared)
            payload = self._run_app(name, arguments) if audit["decision"] == "ALLOW" else forbidden
        else:
            # A write goes through the same review, live checks and audit as the other effectful tools.
            report = self.guard.operation_pre(name, arguments, declared)
            if report["decision"] == "ASK":
                payload = {"isError": True, "code": "E_APPROVAL", **report}
            elif report["decision"] == "ALLOW":
                payload = self._run_app(name, arguments)
            else:
                payload = forbidden | report
        result = {"content": [{"type": "text", "text": _json_bytes(payload).decode("ascii")}]}
        if payload.get("isError"):
            result["isError"] = True
        elif self.protocol_version in _VERSIONS[:2]:
            result["structuredContent"] = payload
        return result

    def _run_app(self, name, arguments):
        payload = self.app_tools.call(name, arguments)
        self.guard.finish("call_operation", payload)
        return payload

    def initialize(self, params: dict) -> dict:
        if self.protocol_version is not None:
            raise _ProtocolError(-32600, "Start a new connection to initialize again.")
        requested = params.get("protocolVersion")
        client = params.get("clientInfo")
        if (not isinstance(requested, str) or not requested
                or not isinstance(params.get("capabilities"), dict)
                or not isinstance(client, dict)
                or any(not isinstance(client.get(key), str) or not client[key] for key in ("name", "version"))):
            _invalid_params("Send protocolVersion, capabilities, and clientInfo with a name and version.")
        try:
            server_version = version("vector2api")
        except PackageNotFoundError:
            server_version = "0.4.0"
        self.protocol_version = requested if requested in _VERSIONS else _VERSIONS[0]
        return {
            "protocolVersion": self.protocol_version,
            "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
            "serverInfo": {"name": "Vector2API", "version": server_version},
        }


def serve(source: BinaryIO, sink: BinaryIO, tools: list[dict],
          call: Callable[[str, dict], dict], resource: Callable[[str], object], *,
          policy: Policy = Policy(), guard=None, app_tools=None) -> int:
    """Serve one MCP session until the client closes the UTF-8 stdio connection."""
    session = _Session(tools, call, resource, policy, guard, app_tools)
    try:
        while line := source.readline(_MAX_REQUEST + 1):
            if len(line) > _MAX_REQUEST:
                while line and not line.endswith(b"\n"):
                    line = source.readline(_MAX_REQUEST + 1)
                response = _json_bytes(_error(-32700, "Request is too large. Send a smaller JSON line."))
            else:
                try:
                    if not line.endswith(b"\n"):
                        raise ValueError("Missing newline")
                    message = json.loads(line.decode("utf-8"), parse_float=_finite_float,
                                         parse_constant=_finite_float)
                except (ValueError, RecursionError):
                    response = _json_bytes(_error(-32700, "Send one UTF-8 JSON message per line."))
                else:
                    response = session.request(message)
            if response is not None:
                sink.write(response + b"\n")
                sink.flush()
    except BrokenPipeError:
        return 0
    except OSError:
        return 1
    return 0
