"""Verify the installed Vector MCP command before applying agent setup."""

import json
import os
import selectors
import subprocess
import sys
import time
from pathlib import Path

from vector2.devtools.guard import store as guard_store
from vector2.devtools.guard.policy import Policy


_TIMEOUT = 15
_OUTPUT_LIMIT = 2 * 1024 * 1024
_VERSION = "2025-11-25"
_READ_TOOLS = ("inspect_config", "project_map", "explain", "check_architecture", "security_scan")
_RUNNERS = {"--allow-tests", "--allow-db-doctor"}
_UNKNOWN_TOOL = "vector_agent_setup_unknown"
_INVALID_ARGUMENTS = {"vector_agent_setup_probe": None}


def _policy(args: list[str]) -> Policy:
    flags = args[5:]
    if (len(args) not in (5, 6, 7) or args[:2] != ["mcp", "--role"] or args[3] != "--level"
            or len(set(flags)) != len(flags) or set(flags) - _RUNNERS):
        raise ValueError("Use only the Vector MCP role, level and runner flags for agent setup.")
    return Policy(args[2], args[4], "--allow-tests" in flags, "--allow-db-doctor" in flags)


def _requests(denied: list[str], read: str | None) -> bytes:
    requests = [
        {"id": 0, "method": "initialize", "params": {
            "protocolVersion": _VERSION, "capabilities": {},
            "clientInfo": {"name": "Vector agent setup", "version": "1"},
        }},
        {"method": "notifications/initialized"},
        {"id": 1, "method": "tools/list"},
    ]
    for index, name in enumerate([_UNKNOWN_TOOL, *denied], 2):
        requests.append({"id": index, "method": "tools/call", "params": {
            "name": name, "arguments": _INVALID_ARGUMENTS,
        }})
    if read is not None:
        request_id = len(requests) - 1
        if read == "resource":
            requests.append({"id": request_id, "method": "resources/read", "params": {
                "uri": "vector://architecture",
            }})
        else:
            requests.append({"id": request_id, "method": "tools/call", "params": {
                "name": read, "arguments": {},
            }})
    return b"".join(json.dumps({"jsonrpc": "2.0", **request}).encode("ascii") + b"\n"
                    for request in requests)


def _exchange(root: Path, args: list[str], requests: bytes) -> list[dict]:
    # The fixed request batch fits in a Linux pipe even before the server reads it.
    if len(requests) > 4096:
        raise ValueError
    initialize, newline, pending = requests.partition(b"\n")
    process = subprocess.Popen(
        [str(Path(sys.executable).with_name("vector")), *args], cwd=root,
        env={"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "PYTHONSAFEPATH": "1",
             "PYTHONNOUSERSITE": "1", "PYTHONDONTWRITEBYTECODE": "1"},
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        bufsize=0,
    )
    deadline = time.monotonic() + _TIMEOUT
    try:
        if process.stdin.write(initialize + newline) != len(initialize) + len(newline):
            raise ValueError
        output = bytearray()
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ)
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise TimeoutError
                chunk = os.read(process.stdout.fileno(), 65536)
                if not chunk:
                    break
                if len(output) + len(chunk) > _OUTPUT_LIMIT:
                    raise ValueError
                output.extend(chunk)
                if not process.stdin.closed and b"\n" in chunk:
                    if not output.endswith(b"\n") or output.count(b"\n") != 1:
                        raise ValueError
                    _check_initialize(_response(output, 0))
                    if process.stdin.write(pending) != len(pending):
                        raise ValueError
                    process.stdin.close()
        if process.wait(timeout=max(0, deadline - time.monotonic())) or not output.endswith(b"\n"):
            raise ValueError
        # One response per request with an ID, and no reply to the notification.
        lines = output.split(b"\n", requests.count(b"\n"))
        if len(lines) != requests.count(b"\n") or lines[-1] != b"":
            raise ValueError
        return [_response(line, index) for index, line in enumerate(lines[:-1])]
    finally:
        process.stdin.close()
        process.stdout.close()
        if process.poll() is None:
            process.kill()
            process.wait(timeout=1)


def _response(line: bytes | bytearray, index: int) -> dict:
    response = json.loads(line)
    if (not isinstance(response, dict) or type(response.get("id")) is not int
            or response["id"] != index or response.get("jsonrpc") != "2.0"
            or set(response) - {"id", "jsonrpc"} not in ({"error"}, {"result"})):
        raise ValueError
    return response


def _result(response: dict) -> dict:
    result = response.get("result")
    if not isinstance(result, dict):
        raise ValueError
    return result


def _text(result: dict, field: str) -> dict:
    content = result.get(field)
    if (not isinstance(content, list) or len(content) != 1
            or not isinstance(content[0], dict) or not isinstance(content[0].get("text"), str)):
        raise ValueError
    payload = json.loads(content[0]["text"])
    if not isinstance(payload, dict):
        raise ValueError
    return payload


def _check_initialize(response: dict) -> None:
    init = _result(response)
    server = init.get("serverInfo")
    capabilities = init.get("capabilities")
    if (init.get("protocolVersion") != _VERSION or not isinstance(server, dict)
            or server.get("name") != "Vector2API" or not isinstance(capabilities, dict)
            or not isinstance(capabilities.get("tools"), dict)):
        raise ValueError


def _check_responses(responses: list[dict], allowed: set[str], denied: list[str],
                     policy: Policy, read: str | None) -> None:
    tools = _result(responses[1]).get("tools")
    if not isinstance(tools, list) or len(tools) != len(allowed):
        raise ValueError
    names = set()
    for tool in tools:
        if (not isinstance(tool, dict) or not isinstance(tool.get("name"), str)
                or not isinstance(tool.get("inputSchema"), dict)):
            raise ValueError
        names.add(tool["name"])
    if names != allowed:
        raise ValueError

    for index, name in enumerate([_UNKNOWN_TOOL, *denied], 2):
        response = responses[index]
        if policy.allows(name):
            result = _result(response)
            payload = _text(result, "content")
            if (result.get("isError") is not True or payload.get("decision") != "DENY"
                    or payload.get("codes") != ["G001"]):
                raise ValueError
        elif response.get("error") != {"code": -32602, "message": "Choose a tool from tools/list."}:
            raise ValueError

    if read is not None:
        result = _result(responses[-1])
        if read == "resource":
            _text(result, "contents")
        elif result.get("isError") is True or not isinstance(result.get("structuredContent"), dict):
            raise ValueError


def verify(root: Path, args: list[str]) -> None:
    """Verify local MCP discovery, a safe read and enforced denials for setup."""
    policy = _policy(args)
    try:
        rules = guard_store.rules(root)
    except (OSError, ValueError):
        raise ValueError("Review the approved local Guard rules before verifying Vector MCP.") from None
    allowed = {name for name in guard_store._TOOLS if policy.allows(name) and name not in rules["deny_tools"]}
    denied = sorted(guard_store._TOOLS - allowed)
    read = next((name for name in _READ_TOOLS if name in allowed), None)
    if read is None and allowed.intersection({"inspect_unit", "explain_contract"}):
        read = "resource"
    try:
        responses = _exchange(root, args, _requests(denied, read))
        _check_responses(responses, allowed, denied, policy, read)
    except (OSError, ValueError, RecursionError, subprocess.SubprocessError):
        raise ValueError("Vector MCP verification failed. Check the installed CLI and local Guard activity.") from None
