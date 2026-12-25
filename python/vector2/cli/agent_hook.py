"""Evaluate client hook events without running tools or retaining their inputs."""

import json
import posixpath
import re
import sys
from collections.abc import Iterator
from pathlib import Path

from vector2.devtools.context.scope import refusal

_MAX_EVENT_BYTES = 1024 * 1024
_PATH = re.compile(
    r"(?<![\w.-])(?:vector\.guard\.toml|\.vector/+guard|docs/+decisions|\.mcp\.json|"
    r"\.codex|\.claude/+settings(?:\.local)?\.json|"
    r"\.github/+(?:hooks|copilot/+settings(?:\.local)?\.json))(?![\w.-])",
    re.IGNORECASE,
)
# The Guard state holds the grants. Any tool that reads it could take an approval, so no tool may name it.
_STATE = re.compile(r"(?<![\w.-])\.vector/+guard(?![\w.-])", re.IGNORECASE)
# Operator commands, however Vector is started (vector, python -I -m vector2.cli.main, uv run ...).
_APPROVAL = re.compile(
    r"(?<![\w.-])(?:guard\s+(?:approve|grant)|agent\s+(?:apply|reject|task\s+(?:start|end))|decision\s+(?:add|confirm)|--approve-action)(?![\w.-])",
    re.IGNORECASE,
)
_LINE_CONTINUATION = re.compile(r"[\\`]\r?\n")
_DOT_SEGMENT = re.compile(r"/\.(?=/)|/(?!\.\.(?:/|$))[^/\s]+/\.\.(?=/|\s|$)")
_PATCH_FILE = re.compile(r"(?m)^[ \t]*\*\*\* (?:Add File|Update File|Delete File|Move to): (.+)$")
_PROTECTED = "Vector Guard protects operator settings and approval commands."
_FILE_KEYS = {"file", "filename", "path", "paths", "uri", "filepath", "notebookpath", "targetpath"}
_EDIT_TOOLS = {"edit", "write", "multiedit", "notebookedit", "create", "createfile",
               "strreplaceeditor", "replaceinfile", "replacestringinfile", "multireplacestringinfile",
               "inserteditintofile"}
_TERMINAL_TOOLS = {"bash", "powershell", "monitor", "runinterminal", "sendtoterminal",
                   "writebash", "writepowershell", "shell", "execcommand"}


def _protected(value):
    return _PATH.search(value.replace("\\", "/")) is not None


def _dots(value):
    """Fold `/./` and `/name/../` so `.vector/x/../guard` reads as `.vector/guard`.

    Returns None past 16 nested levels, which the caller denies."""
    for _ in range(16):
        folded = _DOT_SEGMENT.sub("", value)
        if folded == value:
            return value
        value = folded
    return None


def _command_variants(value):
    """Shell text as a POSIX shell or PowerShell may read it, without expanding anything."""
    text = _LINE_CONTINUATION.sub("", value).translate(str.maketrans("", "", "'\""))
    # A backslash escapes the next character in sh; a backtick does in PowerShell.
    for variant in (text, text.replace("\\", ""), text.replace("`", "")):
        for path in (variant, variant.replace("\\", "/")):
            # Folding can join words across shell separators, so check the raw text too.
            yield path
            yield _dots(path)


def _protected_input(value, *, command=False, path=False):
    if isinstance(value, dict):
        return any(_protected_input(item, command=command,
                                    path=path or key.lower().replace("_", "") in _FILE_KEYS)
                   for key, item in value.items())
    if isinstance(value, list):
        if command and value and all(isinstance(item, str) for item in value):
            # An argv list is one command: check the words together too.
            if _protected_input(" ".join(value), command=True):
                return True
        return any(_protected_input(item, command=command, path=path) for item in value)
    if not isinstance(value, str):
        return False
    if path and _protected(posixpath.normpath(value.replace("\\", "/"))):
        return True
    if command:
        # Hooks inspect visible shell text without executing or expanding it.
        return any(text is None or _protected(text) or _APPROVAL.search(text) is not None
                   for text in _command_variants(value))
    return False


def _request(client, event):
    """The name and arguments of the tool, however the client spells them."""
    if not isinstance(event, dict):
        raise ValueError
    if client == "copilot" and "toolName" in event:
        tool, arguments = event.get("toolName"), event.get("toolArgs")
        if isinstance(arguments, str):
            arguments = json.loads(arguments)
    else:
        tool, arguments = event.get("tool_name"), event.get("tool_input")
    if not isinstance(tool, str) or not tool:
        raise ValueError
    return tool.lower().replace("_", "").replace("-", ""), arguments


def _patch(arguments):
    if isinstance(arguments, dict):
        return arguments.get("command", arguments.get("patch", arguments.get("input")))
    return arguments


def _paths(value, key="") -> Iterator[str]:
    """Every value under a key that names a file."""
    if isinstance(value, dict):
        for name, item in value.items():
            yield from _paths(item, name.lower().replace("_", ""))
    elif isinstance(value, list):
        for item in value:
            yield from _paths(item, key)
    elif isinstance(value, str) and key in _FILE_KEYS:
        yield value


def _edited(tool, arguments) -> list[str] | None:
    """The files that this tool writes, or None when it is no editor."""
    if tool == "applypatch":
        return [path.rstrip("\r") for path in _PATCH_FILE.findall(_patch(arguments))]
    return list(_paths(arguments)) if tool in _EDIT_TOOLS else None


def _denied(client, event):
    try:
        tool, arguments = _request(client, event)
    except ValueError:
        return True
    if any(_STATE.search(posixpath.normpath(path.replace("\\", "/"))) for path in _paths(arguments)):
        return True
    if tool == "applypatch":
        patch = _patch(arguments)
        return not isinstance(patch, str) or any(
            _protected_input(path.rstrip("\r"), path=True) for path in _PATCH_FILE.findall(patch)
        )
    if tool in _TERMINAL_TOOLS:
        return not arguments or _protected_input(arguments, command=True)
    if tool in _EDIT_TOOLS:
        return not isinstance(arguments, dict) or not arguments or _protected_input(arguments)
    return False


def _reason(client, event):
    """Why this request is refused, or None."""
    if _denied(client, event):
        return _PROTECTED
    tool, arguments = _request(client, event)
    if (paths := _edited(tool, arguments)) is None:
        return None
    here = Path.cwd()
    # A relative path belongs to the folder that the client is in.
    base = event.get("cwd")
    return refusal(here, Path(base) if isinstance(base, str) and base else here, paths)


def pre_tool(client):
    """Return the client's pre-tool decision on a bounded stdin JSON object."""
    try:
        payload = sys.stdin.buffer.read(_MAX_EVENT_BYTES + 1)
        reason = _PROTECTED if len(payload) > _MAX_EVENT_BYTES else _reason(client, json.loads(payload))
    except (OSError, ValueError, RecursionError, AttributeError):
        reason = _PROTECTED
    result = {}
    if reason:
        result = {"permissionDecision": "deny", "permissionDecisionReason": reason}
        if client != "copilot":
            result = {"hookSpecificOutput": {"hookEventName": "PreToolUse", **result}}
    print(json.dumps(result))
    return 0
