"""Evaluate client hook events without running tools or retaining their inputs."""

import json
import posixpath
import re
import sys

_MAX_EVENT_BYTES = 1024 * 1024
_PATH = re.compile(
    r"(?<![\w.-])(?:vector\.guard\.toml|\.vector/+guard|\.mcp\.json|"
    r"\.codex|\.claude/+settings(?:\.local)?\.json|"
    r"\.github/+(?:hooks|copilot/+settings(?:\.local)?\.json))(?![\w.-])",
    re.IGNORECASE,
)
_APPROVAL = re.compile(
    r"(?<![\w.-])(?:(?:vector(?:\.exe)?|"
    r"python(?:\d+(?:\.\d+)?)?(?:\.exe)?\s+-m\s+vector2\.cli\.main)"
    r"\s+guard\s+approve|--approve-action)(?![\w.-])",
    re.IGNORECASE,
)
_LINE_CONTINUATION = re.compile(r"[\\`]\r?\n")
_PATCH_FILE = re.compile(r"(?m)^\*\*\* (?:Add File|Update File|Delete File|Move to): (.+)$")
_FILE_KEYS = {"file", "filename", "path", "paths", "uri", "filepath", "notebookpath", "targetpath"}
_EDIT_TOOLS = {"edit", "write", "multiedit", "notebookedit", "create", "createfile",
               "strreplaceeditor", "replaceinfile", "replacestringinfile", "multireplacestringinfile",
               "inserteditintofile"}
_TERMINAL_TOOLS = {"bash", "powershell", "monitor", "runinterminal", "sendtoterminal",
                   "writebash", "writepowershell", "shell", "execcommand"}


def _protected(value):
    return _PATH.search(value.replace("\\", "/")) is not None


def _protected_input(value, *, command=False, path=False):
    if isinstance(value, dict):
        return any(_protected_input(item, command=command,
                                    path=path or key.lower().replace("_", "") in _FILE_KEYS)
                   for key, item in value.items())
    if isinstance(value, list):
        return any(_protected_input(item, command=command, path=path) for item in value)
    if not isinstance(value, str):
        return False
    if path and _protected(posixpath.normpath(value.replace("\\", "/"))):
        return True
    if command:
        # Hooks inspect visible shell text without executing or expanding it.
        unquoted = _LINE_CONTINUATION.sub("", value).translate(str.maketrans("", "", "'\""))
        return _protected(unquoted) or _APPROVAL.search(unquoted) is not None
    return False


def _denied(client, event):
    if not isinstance(event, dict):
        return True
    if client == "copilot" and "toolName" in event:
        tool, arguments = event.get("toolName"), event.get("toolArgs")
        if isinstance(arguments, str):
            arguments = json.loads(arguments)
    else:
        tool, arguments = event.get("tool_name"), event.get("tool_input")
    if not isinstance(tool, str) or not tool:
        return True
    tool = tool.lower().replace("_", "").replace("-", "")
    if tool == "applypatch":
        patch = arguments
        if isinstance(arguments, dict):
            patch = arguments.get("command", arguments.get("patch", arguments.get("input")))
        return not isinstance(patch, str) or any(
            _protected_input(path.rstrip("\r"), path=True) for path in _PATCH_FILE.findall(patch)
        )
    if tool in _TERMINAL_TOOLS:
        return not arguments or _protected_input(arguments, command=True)
    if tool in _EDIT_TOOLS:
        return not isinstance(arguments, dict) or not arguments or _protected_input(arguments)
    return False


def pre_tool(client):
    """Return the client's pre-tool decision on a bounded stdin JSON object."""
    try:
        payload = sys.stdin.buffer.read(_MAX_EVENT_BYTES + 1)
        denied = len(payload) > _MAX_EVENT_BYTES or _denied(client, json.loads(payload))
    except (OSError, ValueError, RecursionError):
        denied = True
    result = {}
    if denied:
        result = {
            "permissionDecision": "deny",
            "permissionDecisionReason": "Vector Guard protects operator settings and approval commands.",
        }
        if client != "copilot":
            result = {"hookSpecificOutput": {"hookEventName": "PreToolUse", **result}}
    print(json.dumps(result))
    return 0
