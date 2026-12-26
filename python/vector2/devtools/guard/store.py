"""Read approved Guard rules and persist bounded, redacted local activity."""

import hashlib
import json
import keyword
import os
import re
import stat
import sys
import time
import tomllib
import unicodedata
from contextlib import contextmanager
from datetime import UTC, datetime
from pathlib import Path
from uuid import uuid4

from vector2.devtools.mcp.write import _open_directory, _project_directory

_REVIEW_TOOLS = {"create_unit", "run_tests", "check_database"}
# The app's write operations can be reviewed too. They are not tools that the agent lists by name.
_REVIEWABLE = _REVIEW_TOOLS | {"call_operation"}
_TOOLS = _REVIEW_TOOLS | {
    "project_map", "explain", "inspect_unit", "explain_contract",
    "check_architecture", "security_scan", "inspect_config", "propose_change",
    "find_code", "who_uses", "decisions", "check_code",
}
_DENY_TOOLS = _TOOLS | {"call_operation"}
_ACTIONS = _DENY_TOOLS | {"resource", "prompt", "unknown", "check", "approve", "grant", "grant_used", "apply", "reject",
                          "task_start", "task_end", "decision"}
_STAGES = {"pre", "live", "task", "rules", "grant", "result", "proposal"}
_DECISIONS = {"ALLOW", "ASK", "DENY"}
_RULE_FIELDS = {"forbidden_imports", "deny_tools", "review_tools"}
_EVENT_FIELDS = {"timestamp", "stage", "action", "decision", "codes"}
_PENDING_FIELDS = {"digest", "tool", "arguments", "at"}
_STATE_FIELDS = {"digest", "events", "ledger", "pending", "grants"}
# Approvals and applied changes keep their own quota, so refused calls cannot push them out.
_DIGEST_ACTIONS = {"approve", "grant", "grant_used"}
_LEDGER_ACTIONS = _DIGEST_ACTIONS | {"apply", "reject", "task_start", "task_end", "decision"}
_DIGEST = re.compile(r"[0-9a-f]{64}")
_CODE = re.compile(r"G[0-9]{3}")
_TIMESTAMP = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\+00:00")
_RULES_FILE = "vector.guard.toml"
_STATE_FILE = "state.json"
_RULES_LIMIT = 16 * 1024
_EVENT_LIMIT = 128
_LEDGER_LIMIT = 256
_PENDING_LIMIT = 16
_GRANTS_LIMIT = 16
_ARGUMENT_TEXT = 2000
_GRANT_SECONDS = 10 * 60
_STATE_LIMIT = 256 * 1024


def _read(parent: int, name: str, limit: int, *, private: bool = False) -> bytes | None:
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    try:
        fd = os.open(name, flags, dir_fd=parent)
    except FileNotFoundError:
        return None
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise OSError("Use a regular Guard file without links.")
        if private and (info.st_uid != os.geteuid() or info.st_mode & 0o077):
            raise OSError("Restore private, operator-owned Guard state permissions.")
        if info.st_size > limit:
            raise ValueError("Reduce the size of the Guard file.")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            data = stream.read(limit + 1)
        if len(data) > limit:
            raise ValueError("Reduce the size of the Guard file.")
        return data
    finally:
        os.close(fd)


def _module(name: str) -> bool:
    return len(name) <= 256 and unicodedata.is_normalized("NFKC", name) and all(
        part.isidentifier() and not keyword.iskeyword(part) for part in name.split(".")
    )


def _candidate(project: int) -> dict:
    contents = _read(project, _RULES_FILE, _RULES_LIMIT)
    if contents is None:
        return {"forbidden_imports": [], "deny_tools": [], "review_tools": [], "digest": ""}
    try:
        document = tomllib.loads(contents.decode("utf-8"))
    except (ValueError, RecursionError):
        raise ValueError("Fix the TOML syntax in vector.guard.toml.") from None
    if document.keys() - _RULE_FIELDS:
        raise ValueError("Use only forbidden_imports, deny_tools and review_tools in vector.guard.toml.")
    checks = {
        "forbidden_imports": _module,
        "deny_tools": _DENY_TOOLS.__contains__,
        "review_tools": _REVIEWABLE.__contains__,
    }
    result = {}
    for field, valid in checks.items():
        values = document.get(field, [])
        if (not isinstance(values, list) or len(values) > 64
                or any(not isinstance(value, str) or not valid(value) for value in values)
                or len(values) != len(set(values))):
            raise ValueError(f"Fix the {field} list in vector.guard.toml.")
        result[field] = values
    result["digest"] = hashlib.sha256(contents).hexdigest()
    return result


@contextmanager
def _project(root: Path):
    if sys.platform != "linux":
        raise ValueError("Run Guard on Linux.")
    with _project_directory(root.absolute()) as project:
        info = os.fstat(project)
        if info.st_uid != os.geteuid() or info.st_mode & 0o022:
            raise OSError("Use an operator-owned project directory without group or public write access.")
        yield project


@contextmanager
def _storage(project: int, *, write: bool = False):
    import fcntl

    # Keep the directory descriptor locked while replacing files inside it.
    with _state_directory(".vector", project, write, 0o022) as local:
        if local is None:
            yield None
            return
        with _state_directory("guard", local, write, 0o077) as store:
            if store is not None:
                mode = fcntl.LOCK_EX if write else fcntl.LOCK_SH
                deadline = time.monotonic() + 2
                while True:
                    try:
                        fcntl.flock(store, mode | fcntl.LOCK_NB)
                        break
                    except BlockingIOError:
                        if time.monotonic() >= deadline:
                            raise OSError("Guard state is busy. Try again.") from None
                        time.sleep(0.01)
            yield store


@contextmanager
def _state_directory(name: str, parent: int, create: bool, forbidden_mode: int):
    if create:
        try:
            os.mkdir(name, mode=0o700, dir_fd=parent)
        except FileExistsError:
            pass
    try:
        fd = _open_directory(name, parent)
    except FileNotFoundError:
        if create:
            raise
        yield None
        return
    try:
        info = os.fstat(fd)
        if info.st_uid != os.geteuid() or info.st_mode & forbidden_mode:
            raise OSError("Restore private, operator-owned Guard directory permissions.")
        yield fd
    finally:
        os.close(fd)


def _matches(pattern: re.Pattern, value) -> bool:
    return isinstance(value, str) and pattern.fullmatch(value) is not None


def _valid_event(event) -> bool:
    if not isinstance(event, dict):
        return False
    approval = isinstance(event.get("action"), str) and event["action"] in _DIGEST_ACTIONS
    fields = _EVENT_FIELDS | {"digest"} if approval else _EVENT_FIELDS
    return (event.keys() == fields
            and _matches(_TIMESTAMP, event["timestamp"])
            and isinstance(event["stage"], str) and event["stage"] in _STAGES
            and isinstance(event["action"], str) and event["action"] in _ACTIONS
            and isinstance(event["decision"], str) and event["decision"] in _DECISIONS
            and isinstance(event["codes"], list) and len(event["codes"]) <= 16
            and all(_matches(_CODE, code) for code in event["codes"])
            and (not approval or (event["decision"] == "ALLOW" and _matches(_DIGEST, event["digest"]))))


def _valid_pending(item) -> bool:
    return (isinstance(item, dict) and item.keys() == _PENDING_FIELDS
            and _matches(_DIGEST, item["digest"])
            and isinstance(item["tool"], str) and item["tool"] in _ACTIONS
            and isinstance(item["arguments"], str) and len(item["arguments"]) <= _ARGUMENT_TEXT + 80
            and type(item["at"]) is int)


def _valid_grant(item) -> bool:
    return (isinstance(item, dict) and item.keys() == {"digest", "expires"}
            and _matches(_DIGEST, item["digest"]) and type(item["expires"]) is int)


def _list(value, limit: int, valid) -> bool:
    return isinstance(value, list) and len(value) <= limit and all(valid(item) for item in value)


def _empty() -> dict:
    return {"digest": "", "events": [], "ledger": [], "pending": [], "grants": []}


def _approved(state: dict) -> str | None:
    """The digest of the last approval of the rules. Older files keep it in their events."""
    for event in reversed(state["ledger"] or state["events"]):
        if event["action"] == "approve":
            return event["digest"]
    return None


def _state(store: int | None) -> dict:
    data = None if store is None else _read(store, _STATE_FILE, _STATE_LIMIT, private=True)
    if data is None:
        return _empty()
    try:
        state = json.loads(data)
    except (ValueError, RecursionError):
        raise ValueError("Restore valid operator-approved Guard state.") from None
    # A file from an older Guard has only digest and events.
    if not isinstance(state, dict) or not {"digest", "events"} <= state.keys() <= _STATE_FIELDS:
        raise ValueError("Restore valid operator-approved Guard state.")
    state = {**_empty(), **state}
    if (not (state["digest"] == "" or _matches(_DIGEST, state["digest"]))
            or not _list(state["events"], _EVENT_LIMIT, _valid_event)
            or not _list(state["ledger"], _LEDGER_LIMIT, _valid_event)
            or not _list(state["pending"], _PENDING_LIMIT, _valid_pending)
            or not _list(state["grants"], _GRANTS_LIMIT, _valid_grant)):
        raise ValueError("Restore valid operator-approved Guard state.")
    approved = _approved(state)
    if approved is not None and approved != state["digest"]:
        raise ValueError("Restore valid operator-approved Guard state.")
    return state


def _save(store: int, state: dict) -> None:
    _replace(store, _STATE_FILE, json.dumps(state, separators=(",", ":")).encode("ascii"))


def _append(store: int, state: dict, event: dict) -> None:
    if event["action"] in _LEDGER_ACTIONS:
        state["ledger"] = [*state["ledger"], event][-_LEDGER_LIMIT:]
    else:
        state["events"] = [*state["events"], event][-_EVENT_LIMIT:]
    _save(store, state)


def _replace(store: int, name: str, contents: bytes) -> None:
    """Write a private file of the Guard, whole or not at all."""
    temporary = f".state-{uuid4().hex}.tmp"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    fd = os.open(temporary, flags, 0o600, dir_fd=store)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(contents)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, name, src_dir_fd=store, dst_dir_fd=store)
        os.fsync(store)
    finally:
        try:
            os.unlink(temporary, dir_fd=store)
        except FileNotFoundError:
            pass


def _event(stage: str, action: str, decision: str, codes: list[str]) -> dict:
    return {"timestamp": datetime.now(UTC).isoformat(timespec="seconds"),
            "stage": stage, "action": action, "decision": decision, "codes": codes}


def _now() -> int:
    return int(time.time())


def preview(root: Path) -> dict:
    """Read the candidate rules and digest for operator review."""
    with _project(root) as project:
        return _candidate(project)


def rules(root: Path) -> dict:
    """Read the rules only if the candidate matches the saved approval."""
    with _project(root) as project, _storage(project) as store:
        candidate = _candidate(project)
        if candidate["digest"] != _state(store)["digest"]:
            raise ValueError("Restore the approved rules or review and approve vector.guard.toml.")
        return candidate


def approve(root: Path, digest: str) -> None:
    """Record the operator's approval of the exact reviewed candidate digest."""
    if not _matches(_DIGEST, digest):
        raise ValueError("Supply the 64-character digest from the Guard rules preview.")
    with _project(root) as project, _storage(project, write=True) as store:
        if _candidate(project)["digest"] != digest:
            raise ValueError("Review the current Guard rules and supply their digest.")
        state = _state(store)
        state["digest"] = digest
        event = _event("rules", "approve", "ALLOW", [])
        event["digest"] = digest
        _append(store, state, event)


def audit(root: Path, stage: str, action: str, decision: str, codes: list[str]) -> None:
    """Append a fixed-schema Guard decision to local activity."""
    event = _event(stage, action, decision, codes)
    if not _valid_event(event):
        raise ValueError("Record only Guard stages, actions, decisions and finding codes.")
    with _project(root) as project, _storage(project, write=True) as store:
        _append(store, _state(store), event)


def review(root: Path, digest: str, tool: str, arguments: dict) -> bool:
    """Spend the live grant for this exact action, or keep the action for the operator. True when granted."""
    with _project(root) as project, _storage(project, write=True) as store:
        state = _state(store)
        now = _now()
        state["grants"] = [item for item in state["grants"] if item["expires"] > now]
        if any(item["digest"] == digest for item in state["grants"]):
            state["grants"] = [item for item in state["grants"] if item["digest"] != digest]
            event = _event("pre", "grant_used", "ALLOW", [])
            event["digest"] = digest
            _append(store, state, event)
            return True
        # The text is for the operator's terminal only, never an answer to the agent. A cut says so: the
        # operator must know that a part of the action is not on the screen.
        text = json.dumps(arguments, sort_keys=True, separators=(",", ":"))
        if len(text) > _ARGUMENT_TEXT:
            text = f"{text[:_ARGUMENT_TEXT]} ... AND {len(text) - _ARGUMENT_TEXT} MORE CHARACTERS THAT ARE NOT SHOWN"
        item = {"digest": digest, "tool": tool, "arguments": text, "at": now}
        kept = [one for one in state["pending"] if one["digest"] != digest]
        state["pending"] = [*kept, item][-_PENDING_LIMIT:]
        _save(store, state)
        return False


def pending(root: Path) -> list[dict]:
    """The actions that wait for the operator. Only the terminal command shows them."""
    with _project(root) as project, _storage(project) as store:
        return _state(store)["pending"]


def grant(root: Path, digest: str) -> None:
    """Grant one pending action for a short time, for one use. Only the interactive terminal calls this."""
    if not _matches(_DIGEST, digest):
        raise ValueError("Choose a pending action from guard grant.")
    with _project(root) as project, _storage(project, write=True) as store:
        state = _state(store)
        if not any(item["digest"] == digest for item in state["pending"]):
            raise ValueError("Choose a pending action from guard grant.")
        now = _now()
        state["pending"] = [item for item in state["pending"] if item["digest"] != digest]
        live = [item for item in state["grants"] if item["expires"] > now and item["digest"] != digest]
        state["grants"] = [*live, {"digest": digest, "expires": now + _GRANT_SECONDS}][-_GRANTS_LIMIT:]
        event = _event("grant", "grant", "ALLOW", [])
        event["digest"] = digest
        _append(store, state, event)


def activity(root: Path) -> list[dict]:
    """Read recent redacted events, oldest first: approvals and applied changes, then the checks."""
    with _project(root) as project, _storage(project) as store:
        state = _state(store)
        return sorted([*state["ledger"], *state["events"]], key=lambda event: event["timestamp"])
