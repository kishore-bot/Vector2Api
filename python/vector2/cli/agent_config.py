"""Render project-scoped client configuration without touching the filesystem."""

from __future__ import annotations

import json
import math
import re
import tomllib
from decimal import Decimal, InvalidOperation

_PATHS = {
    "claude": (".mcp.json", ".claude/settings.json", "CLAUDE.md"),
    "codex": (".codex/config.toml", ".codex/hooks.json", "AGENTS.md"),
    "copilot": (".mcp.json", ".github/hooks/vector.json", ".github/copilot-instructions.md"),
}
_BEGIN = "<!-- vector2:agent setup begin -->"
_END = "<!-- vector2:agent setup end -->"
_BLOCK = "\n".join((
    _BEGIN,
    "## Vector2API",
    "",
    "Use the Vector MCP server for project inspection and authorized Vector operations.",
    "Follow the configured MCP permissions and Guard decisions. Ask the operator when an operation requires approval.",
    "Run `vector guard live` after edits and `vector guard task` before completing changes in a trusted project.",
    _END,
))
# The text of releases up to 0.3. Setup replaces it, as nobody changed it by hand.
_OLD_BLOCKS = (_BLOCK,)
_BLOCK = "\n".join((
    _BEGIN,
    "## Vector2API",
    "",
    "Use the Vector MCP server to learn about this project. Do not guess what exists.",
    "",
    "1. Before you write code, call `find_code` with the task. Reuse what it finds, and put new code where it says.",
    "2. Before you change or remove something, call `who_uses`. Change every caller, and run the tests it lists.",
    "3. Follow `decisions`. When one is stale or in your way, ask the operator.",
    "4. Change only what the task needs. The operator may limit the files with `vector agent task`.",
    "5. After your change, call `check_code` until the answer is `accepted`.",
    "6. When you learn why something is so, or make a mistake that must not come back, send it as a `decision` with",
    "   `propose_change`. The operator applies it.",
    "",
    "Follow the configured MCP permissions and Guard decisions. Ask the operator when an operation requires approval.",
    "Run `vector guard live` after edits and `vector guard task` before completing changes in a trusted project.",
    _END,
))
_HOOK_COMMAND = re.compile(r"\bvector\s+agent\s+hook\b")


def paths(client: str) -> tuple[str, ...]:
    """Return the project-relative MCP, hooks and instruction paths for a client."""
    try:
        return _PATHS[client]
    except KeyError:
        raise ValueError("Choose claude, codex or copilot for agent setup.") from None


def render(client: str, before: dict[str, str | None], args: list[str]) -> dict[str, str]:
    """Return the three client files with Vector settings merged into existing content."""
    mcp, hooks, instructions = paths(client)
    return {
        mcp: _toml_mcp(before.get(mcp), args) if client == "codex" else _json_mcp(before.get(mcp), args),
        hooks: _hooks(client, before.get(hooks)),
        instructions: _instructions(before.get(instructions)),
    }


def _unique_object(pairs: list[tuple[str, object]]) -> dict:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError
        result[key] = value
    return result


def _reject_constant(_: str) -> None:
    raise ValueError


def _exact_float(token: str) -> float:
    # Refuse unrelated settings that JSON reserialization would silently round.
    number = float(token)
    if not math.isfinite(number) or Decimal(token) != Decimal(repr(number)):
        raise ValueError
    return number


def _json_object(source: str | None) -> dict:
    if source is None:
        return {}
    try:
        data = json.loads(source, object_pairs_hook=_unique_object, parse_constant=_reject_constant,
                          parse_float=_exact_float)
    except (ValueError, RecursionError, InvalidOperation):
        raise ValueError("Repair the existing agent JSON file before setup.") from None
    if not isinstance(data, dict):
        raise ValueError("The existing agent JSON file must contain an object.")
    return data


def _json_text(data: dict) -> str:
    try:
        return json.dumps(data, indent=2, allow_nan=False) + "\n"
    except (ValueError, RecursionError):
        raise ValueError("Repair the existing agent JSON file before setup.") from None


def _json_mcp(source: str | None, args: list[str]) -> str:
    data = _json_object(source)
    servers = data.setdefault("mcpServers", {})
    if not isinstance(servers, dict):
        raise ValueError("Set mcpServers to an object before agent setup.")
    expected = {"type": "stdio", "command": "vector", "args": args}
    if "vector" in servers:
        if servers["vector"] != expected:
            raise ValueError("Resolve the existing Vector MCP settings before agent setup.")
        assert source is not None
        return source
    servers["vector"] = expected
    return _json_text(data)


def _toml_mcp(source: str | None, args: list[str]) -> str:
    try:
        data = tomllib.loads(source or "")
    except (ValueError, RecursionError):
        raise ValueError("Repair the existing Codex TOML file before setup.") from None
    features = data.get("features", {})
    if isinstance(features, dict):
        enabled = features.get("hooks", features.get("codex_hooks", True))
        if enabled is False:
            raise ValueError("Enable Codex hooks before agent setup.")
    inline_hooks = data.get("hooks", {})
    _vector_hooks("codex", inline_hooks, {})
    servers = data.get("mcp_servers", {})
    if not isinstance(servers, dict):
        raise ValueError("Set mcp_servers to a table before agent setup.")
    expected = {"command": "vector", "args": args}
    if "vector" in servers:
        if servers["vector"] != expected:
            raise ValueError("Resolve the existing Vector MCP settings before agent setup.")
        assert source is not None
        return source

    arguments = json.dumps(args, ensure_ascii=False).replace("\x7f", r"\u007f")
    result = _append(source, f'[mcp_servers.vector]\ncommand = "vector"\nargs = {arguments}')
    try:
        merged = tomllib.loads(result)
    except (ValueError, RecursionError):
        raise ValueError("Use an extendable mcp_servers table before agent setup.") from None
    if merged["mcp_servers"]["vector"] != expected:
        raise ValueError("The supplied Vector MCP arguments cannot be represented in TOML.")
    return result


def _hooks(client: str, source: str | None) -> str:
    data = _json_object(source)
    if client == "claude":
        if data.get("disableAllHooks") is True:
            raise ValueError("Enable Claude Code hooks before agent setup.")
        disabled = data.get("disabledMcpjsonServers")
        if isinstance(disabled, list) and "vector" in disabled:
            raise ValueError("Enable the Vector MCP server in Claude Code before agent setup.")
    hooks = data.setdefault("hooks", {})

    command = f"vector agent hook {client}"
    post = {"type": "command", "command": command}
    pre = {"type": "command", "command": command + " --pre"}
    has_version = "version" in data
    if client == "copilot":
        version = data.setdefault("version", 1)
        if type(version) is not int or version != 1:
            raise ValueError("Use version 1 for the Copilot hook file.")
        post["timeoutSec"] = 10
        pre["timeoutSec"] = 10
        expected = {("postToolUse", ""): post, ("preToolUse", ""): pre}
    else:
        if client == "claude":
            pre["onFailure"] = "block"
            post_matcher = "Edit|Write|MultiEdit"
            pre_matcher = "^(Bash|PowerShell|Monitor|Edit|Write|MultiEdit|NotebookEdit)$"
        else:
            post_matcher = "^apply_patch$"
            pre_matcher = "^(Bash|apply_patch)$"
        expected = {("PostToolUse", post_matcher): post, ("PreToolUse", pre_matcher): pre}

    seen = _vector_hooks(client, hooks, expected)
    for (event, matcher), hook in expected.items():
        if (event, matcher) not in seen:
            entry = hook if client == "copilot" else {"matcher": matcher, "hooks": [hook]}
            hooks.setdefault(event, []).append(entry)
    if len(seen) == len(expected) and (client != "copilot" or has_version):
        assert source is not None
        return source
    return _json_text(data)


def _vector_hooks(client: str, hooks: object, expected: dict) -> set:
    if not isinstance(hooks, dict):
        raise ValueError("Set hooks to an object before agent setup.")
    seen = set()
    for event_name, entries in hooks.items():
        if not isinstance(entries, list):
            raise ValueError("Use a list for each event in the existing agent hooks.")
        for item in entries:
            if not isinstance(item, dict):
                raise ValueError("Use an object for each entry in the existing agent hooks.")
            if client == "copilot":
                location = (event_name, "")
                group = [item]
            else:
                matcher = item.get("matcher")
                if matcher is not None and not isinstance(matcher, str):
                    raise ValueError("Use a string matcher in the existing agent hooks.")
                location = (event_name, matcher)
                group = item.get("hooks")
                if not isinstance(group, list):
                    raise ValueError("Use a list of hooks in each existing agent hook group.")
            for handler in group:
                if _match_hook(handler, expected.get(location)):
                    if location in seen:
                        raise ValueError("Remove duplicate Vector hooks before agent setup.")
                    seen.add(location)
    return seen


def _match_hook(handler: object, expected: dict | None) -> bool:
    if not isinstance(handler, dict):
        raise ValueError("Use an object for each hook in the existing agent hooks.")
    executable = handler.get("exec")
    args = handler.get("args")
    if isinstance(executable, str) and executable.rsplit("/", 1)[-1] == "vector":
        if isinstance(args, list) and args[:2] == ["agent", "hook"]:
            raise ValueError("Resolve the existing Vector live hook before agent setup.")
    for key in ("command", "bash", "powershell"):
        command = handler.get(key)
        if isinstance(command, str) and _HOOK_COMMAND.search(command):
            if handler == expected:
                return True
            raise ValueError("Resolve the existing Vector live hook before agent setup.")
    return False


def _append(source: str | None, content: str) -> str:
    if not source:
        return content + "\n"
    newline = "\r\n" if "\r\n" in source else "\n"
    separator = newline * (1 if source.endswith("\n") else 2)
    return source + separator + content.replace("\n", newline) + newline


def _instructions(source: str | None) -> str:
    if source is None or (_BEGIN not in source and _END not in source):
        return _append(source, _BLOCK)
    normalized = source.replace("\r\n", "\n")
    if (
        normalized.count(_BEGIN) == normalized.count(_END) == 1
        and "\n" + _BLOCK + "\n" in "\n" + normalized + "\n"
    ):
        return source
    for old in _OLD_BLOCKS:
        if normalized.count(_BEGIN) == normalized.count(_END) == 1 and old in normalized:
            changed = normalized.replace(old, _BLOCK)
            return changed.replace("\n", "\r\n") if "\r\n" in source else changed
    raise ValueError("Resolve the existing Vector instruction block before agent setup.")
