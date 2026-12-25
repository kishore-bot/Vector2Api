"""Reviewed changes from an external coding agent: propose through MCP, apply after operator approval.

A proposal is full file contents, plus an optional unit to generate and an optional decision to remember. It is staged in a
private copy of the project, checked by Guard, and stored with a digest and a history.
Only the local operator can apply it, from an interactive terminal, after the project
snapshot still matches the one the proposal was made against.
"""

import difflib
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path
from uuid import uuid4

from vector2.cli import guard_live, guard_store, guard_task, mcp_project, mcp_runner, mcp_write
from vector2.cli.agent_perm import Policy
from vector2.cli.context import decisions, scope
from vector2.cli.context.index import Reader
from vector2.cli.context.review import outside_task

_ROOTS = ("features", "tests")
_FILE_LIMIT = 64 * 1024
_TOTAL_LIMIT = 256 * 1024
_MAX_FILES = 16
_MAX_REASON = 500
_MAX_PROPOSALS = 64
_RECORD_LIMIT = 4 * 1024 * 1024
_INPUT_LIMIT = 512 * 1024
_SEGMENT = re.compile(r"[A-Za-z][A-Za-z0-9_]{0,63}")
_MODULE = re.compile(r"[A-Za-z][A-Za-z0-9_]{0,63}\.py")
_UNSAFE = re.compile("[\x00-\x08\x0b-\x1f\x7f-\x9f\u200b-\u200f\u202a-\u202e\u2066-\u2069]")
_ID = re.compile(r"[0-9a-f]{16}")
_OPEN_STATUSES = {"pending", "failed_checks"}


class Refused(ValueError):
    """A reason that the agent may read. It holds only names that the agent sent."""


def _safe(text: str) -> str:
    """Show control and bidi characters as escapes so the terminal cannot be spoofed."""
    return _UNSAFE.sub(lambda match: f"\\x{ord(match.group()):02x}", text)


def _canonical(value) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("utf-8")


def _digest(record: dict) -> str:
    return hashlib.sha256(_canonical({k: v for k, v in record.items() if k != "digest"})).hexdigest()


def _path(value) -> str:
    if not isinstance(value, str) or not 1 <= len(value) <= 200 or "\\" in value:
        raise ValueError("Use a relative path under features/ or tests/.")
    parts = value.split("/")
    if parts[0] not in _ROOTS or len(parts) < 2:
        raise ValueError("Use a relative path under features/ or tests/.")
    if not all(_SEGMENT.fullmatch(part) for part in parts[1:-1]) or not _MODULE.fullmatch(parts[-1]):
        raise ValueError("Use lowercase or mixed-case Python module names without dots or dashes.")
    for part in parts:
        if mcp_write._SENSITIVE_NAME.search(part.lower()) or mcp_project._private_name(part):
            raise ValueError("Choose a non-sensitive path.")
        if part.lower() in mcp_project._SKIP:
            # Guard's static checks skip these folders, so they would never see the file.
            raise ValueError("Choose a folder that Guard checks.")
    return value


def _text(value, limit: int) -> str:
    if not isinstance(value, str) or len(value.encode("utf-8")) > limit or "\x00" in value:
        raise ValueError("Send UTF-8 text within the size limit.")
    if mcp_project._credential_marker(value):
        raise ValueError("Remove secret-looking values from the proposal. Secrets stay in the vault.")
    return value


def normalize(arguments) -> dict:
    """Validate one proposal and return its canonical form. Raise ValueError with no client text."""
    allowed = {"reason", "files", "generate", "decision"}
    if not isinstance(arguments, dict) or not set(arguments) <= allowed:
        raise ValueError("Use the fields reason, files, generate and decision.")
    reason = _text(arguments.get("reason"), _MAX_REASON)
    if not reason.strip():
        raise ValueError("Give a reason for the change.")
    files = arguments.get("files", [])
    if not isinstance(files, list) or len(files) > _MAX_FILES:
        raise ValueError("Send at most 16 files.")
    changes, total, seen = [], 0, set()
    for item in files:
        if not isinstance(item, dict) or set(item) != {"path", "content"}:
            raise ValueError("Each file needs exactly a path and content.")
        path = _path(item["path"])
        content = _text(item["content"], _FILE_LIMIT)
        total += len(content.encode("utf-8"))
        if path in seen or total > _TOTAL_LIMIT:
            raise ValueError("Send each path once and keep the proposal within its size limit.")
        seen.add(path)
        changes.append({"path": path, "content": content})
    generate = arguments.get("generate")
    if generate is not None:
        if not isinstance(generate, dict) or set(generate) != {"kind", "name"} or generate["kind"] != "unit":
            raise ValueError("Generate only a unit: {kind: unit, name: <name>}.")
        mcp_write.validate_name(generate["name"])
        prefix = f"features/{generate['name']}/"
        if any(change["path"].startswith(prefix) for change in changes):
            raise ValueError("Do not write files in a unit that the proposal generates.")
    decision = arguments.get("decision")
    if decision is not None:
        decision = _decision(decision)
    if not changes and generate is None and decision is None:
        raise ValueError("Send at least one file, one unit to generate or one decision.")
    return {"reason": reason, "changes": sorted(changes, key=lambda c: c["path"]), "generate": generate,
            "decision": decision}


def _decision(value) -> dict:
    if not isinstance(value, dict) or not {"title", "why"} <= set(value) <= {"title", "why", "kind", "about", "replaces"}:
        raise ValueError("A decision has a title, why, and maybe kind, about and replaces.")
    if not isinstance(about := value.get("about", []), list):
        raise ValueError("`about` is a list of names.")
    return {**asdict(decisions.Draft(**{**value, "about": tuple(about)})), "about": about}


def _remembered(root: Path, change: dict) -> dict:
    """The file of the decision. It is about the code as it will be with this change."""
    draft = decisions.Draft(**{**change["decision"], "about": tuple(change["decision"]["about"])})
    index = Reader(root).read({item["path"]: item["content"] for item in change["changes"]})
    try:
        path, content = decisions.write_text(root, index, draft, datetime.now(UTC).date())
    except ValueError as error:
        raise Refused(str(error)) from None
    return {"path": path, "content": content}


def valid_arguments(arguments) -> bool:
    """Guard's discovery check: no detail is returned, only whether the shape is acceptable."""
    try:
        normalize(arguments)
    except (ValueError, TypeError):
        return False
    return True


def _snapshot(root: Path) -> str:
    from vector2.cli.guard import _snapshot as project_snapshot
    return project_snapshot(root, migrations=True)


def _candidate(root: Path, change: dict) -> Path:
    """Copy the project's Python and config sources, then overlay the proposal in a private folder."""
    stage = Path(tempfile.mkdtemp(prefix="vector-change-"))
    try:
        files = mcp_project._ProjectFiles(root, config=True)
        for relative, data in files:
            target = stage / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as stream:
                stream.write(data)
        if files.skipped or files.filtered:
            raise ValueError("The project has links or filtered sources that cannot be staged.")
        if change["generate"] is not None:
            from vector2.cli.new import new_unit
            from vector2.core.errors import CliError
            try:
                new_unit(change["generate"]["name"], stage)
            except CliError:
                raise ValueError("Choose a unit name that does not exist yet.") from None
        for item in change["changes"]:
            target = stage / item["path"]
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("wb") as stream:
                stream.write(item["content"].encode("utf-8"))
    except Exception:
        shutil.rmtree(stage, ignore_errors=True)
        raise
    return stage


def _gate(stage: Path, rules: dict, *, tests: bool) -> dict:
    """Guard's live and task checks, the offline security scan, then tests when allowed."""
    codes = set(guard_live.check_live(stage, rules)) | set(guard_task.check_task(stage))
    if not mcp_project.invoke(stage, "security_scan", {})["ok"]:
        codes.add("G005")
    status = "deferred"
    if tests and not codes:
        status = mcp_runner.run_isolated_tests(stage)["status"]
        if status != "passed":
            codes.add("G006")
    return {"decision": "DENY" if codes else "ALLOW", "codes": sorted(codes), "tests": status}


def _stage_gate(root: Path, change: dict, rules: dict, task: scope.Task | None, *, tests: bool) -> dict:
    if change.get("decision"):
        _remembered(root, change)  # refuses a name that does not exist
    # Files outside the task are refused before any proposed code can run.
    if _outside(task, change):
        return {"decision": "DENY", "codes": [scope.CODE], "tests": "deferred"}
    stage = _candidate(root, change)
    try:
        return _gate(stage, rules, tests=tests)
    finally:
        shutil.rmtree(stage, ignore_errors=True)


def _outside(task: scope.Task | None, change: dict) -> list[str]:
    """What the running task does not allow. The operator decides about decisions."""
    paths = [item["path"] for item in change["changes"]]
    if change["generate"]:
        paths.append(f"features/{change['generate']['name']}")
    return scope.outside(task, paths)


def _load(proposals: int, name: str) -> dict:
    data = guard_store._read(proposals, name, _RECORD_LIMIT, private=True)
    if data is None:
        raise ValueError("Choose a proposal from agent list.")
    record = json.loads(data)
    if not isinstance(record, dict) or record.get("digest") != _digest(record) or f"{record.get('id')}.json" != name:
        raise ValueError("The proposal record does not match its digest. Reject it and propose again.")
    return record


def _store(proposals: int, record: dict) -> None:
    record["digest"] = _digest(record)
    data = json.dumps(record, sort_keys=True, indent=2).encode("utf-8")
    temporary = f".{record['id']}.{uuid4().hex}.tmp"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    fd = os.open(temporary, flags, 0o600, dir_fd=proposals)
    try:
        with os.fdopen(fd, "wb", closefd=False) as stream:
            stream.write(data)
            stream.flush()
            os.fsync(fd)
    finally:
        os.close(fd)
    os.replace(temporary, f"{record['id']}.json", src_dir_fd=proposals, dst_dir_fd=proposals)


def _records(proposals: int) -> list[str]:
    with os.scandir(proposals) as entries:
        return sorted(entry.name for entry in entries if entry.name.endswith(".json"))


def _proposals(root: Path, *, write: bool):
    """Context manager yielding the locked proposals directory, creating it for writes."""
    from contextlib import ExitStack
    stack = ExitStack()
    project = stack.enter_context(guard_store._project(root.absolute()))
    store = stack.enter_context(guard_store._storage(project, write=write))
    if store is None:
        stack.close()
        raise ValueError("No proposals exist yet.")
    proposals = stack.enter_context(guard_store._state_directory("proposals", store, write, 0o077))
    if proposals is None:
        stack.close()
        raise ValueError("No proposals exist yet.")
    return stack, proposals


def _history(record: dict, action: str, decision: str, codes: list[str], **extra) -> None:
    entry = {"at": datetime.now(UTC).isoformat(timespec="seconds"), "action": action,
             "decision": decision, "codes": codes, **extra}
    record["history"] = [*record.get("history", []), entry][-32:]


def _audit(root: Path, action: str, decision: str, codes: list[str]) -> None:
    guard_store.audit(root, "proposal", action, decision, codes[:16])


def propose(root: Path, arguments, policy: Policy) -> dict:
    """Stage and check one proposal, store it, and return a value-free summary."""
    change = normalize(arguments)
    rules = guard_store.rules(root)
    base = _snapshot(root)
    # Proposed tests are the agent's own code. Run them only when the operator lets the
    # agent run tests and the approved rules neither deny nor review that tool.
    tests = (policy.allows("run_tests") and "run_tests" not in rules["deny_tools"]
             and "run_tests" not in rules["review_tools"])
    task = scope.current(root)
    gate = _stage_gate(root, change, rules, task, tests=tests)
    created = datetime.now(UTC).isoformat(timespec="seconds")
    record = {"id": "", "created": created, "reason": change["reason"], "changes": change["changes"],
              "generate": change["generate"], "decision": change["decision"], "base": base,
              "status": "pending" if gate["decision"] == "ALLOW" else "failed_checks",
              "checks": gate, "history": []}
    record["id"] = hashlib.sha256(_canonical({k: v for k, v in record.items() if k not in {"history", "status"}})
                                  ).hexdigest()[:16]
    _history(record, "propose_change", gate["decision"], gate["codes"], tests=gate["tests"])
    stack, proposals = _proposals(root, write=True)
    with stack:
        if len(_records(proposals)) >= _MAX_PROPOSALS:
            raise ValueError("Apply or reject earlier proposals before proposing again.")
        if f"{record['id']}.json" in _records(proposals):
            raise ValueError("This proposal already exists. Change it and propose again.")
        _store(proposals, record)
    _audit(root, "propose_change", gate["decision"], gate["codes"])
    return {"status": record["status"], "id": record["id"], "decision": gate["decision"],
            "codes": gate["codes"], "tests": gate["tests"],
            "violations": [asdict(one) for one in outside_task(_outside(task, change))],
            "message": "Review with vector agent list. Only the operator can apply it."}


def summaries(root: Path) -> list[dict]:
    try:
        stack, proposals = _proposals(root, write=False)
    except ValueError:
        return []
    with stack:
        return [{"id": record["id"], "status": record["status"], "created": record["created"],
                 "reason": record["reason"], "paths": [c["path"] for c in record["changes"]],
                 "generate": record["generate"] and record["generate"]["name"],
                 "decision": record.get("decision") and record["decision"]["title"],
                 "checks": record["checks"]["codes"], "tests": record["checks"]["tests"]}
                for record in (_load(proposals, name) for name in _records(proposals))]


def _expand(record: dict, root: Path) -> list[dict]:
    """Every file the proposal writes: explicit files, the unit templates and the decision, as exact bytes."""
    items = list(record["changes"])
    if record.get("decision"):
        items.append(_remembered(root, record))
    if record["generate"]:
        from vector2.core.errors import CliError
        from vector2.cli.new import new_unit
        name = record["generate"]["name"]
        with tempfile.TemporaryDirectory(prefix="vector-unit-") as folder:
            base = Path(folder)
            (base / "features").mkdir()
            try:
                written = new_unit(name, base)
            except CliError:
                raise ValueError("Choose a unit name that does not exist yet.") from None
            for path in written:
                items.append({"path": path.relative_to(base).as_posix(),
                              "content": path.read_text(encoding="utf-8")})
    return sorted(items, key=lambda item: item["path"])


def _diff(record: dict, root: Path) -> list[str]:
    lines = []
    for change in _expand(record, root):
        target = root / change["path"]
        old = target.read_text(encoding="utf-8").splitlines() if target.is_file() and not target.is_symlink() else []
        new = change["content"].splitlines()
        lines.extend(_safe(line) for line in difflib.unified_diff(old, new, change["path"], change["path"],
                                                                  lineterm=""))
    return lines


def _parent(root: Path, relative: str, created: list[Path]) -> Path:
    current = root
    for part in relative.split("/")[:-1]:
        current = current / part
        if not current.exists() and not current.is_symlink():
            current.mkdir()
            created.append(current)
        if current.is_symlink() or not current.is_dir():
            raise ValueError("A path component is a link or not a folder.")
    return current


def _write(target: Path, data: bytes) -> None:
    temporary = target.parent / f".{target.name}.{uuid4().hex}.tmp"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    fd = os.open(temporary, flags, 0o644)
    try:
        with os.fdopen(fd, "wb", closefd=False) as stream:
            stream.write(data)
            stream.flush()
            os.fsync(fd)
    finally:
        os.close(fd)
    os.replace(temporary, target)


def _commit(root: Path, record: dict):
    """Write the reviewed bytes. On any failure, restore the earlier files and remove new ones."""
    done, created = [], []
    try:
        for change in _expand(record, root):
            folder = _parent(root, change["path"], created)
            target = folder / Path(change["path"]).name
            original = None
            if target.exists() or target.is_symlink():
                if target.is_symlink() or not target.is_file():
                    raise ValueError("Target is a link or not a regular file.")
                original = target.read_bytes()
            done.append((target, original))
            _write(target, change["content"].encode("utf-8"))
    except (OSError, ValueError):
        _restore(done, created)
        raise
    return done, created


def _restore(done, created) -> None:
    for target, original in reversed(done):
        try:
            if original is None:
                target.unlink(missing_ok=True)
            else:
                _write(target, original)
        except OSError:
            pass
    for folder in reversed(created):
        try:
            folder.rmdir()
        except OSError:
            pass


def apply(root: Path, proposal_id: str, confirm, *, show=print) -> dict:
    """Apply one proposal after the operator confirms it at a terminal."""
    if not isinstance(proposal_id, str) or not _ID.fullmatch(proposal_id):
        raise ValueError("Choose a proposal from agent list.")
    name = f"{proposal_id}.json"
    # Both are behind the lock that the proposals hold below.
    rules, task = guard_store.rules(root), scope.current(root)
    stack, proposals = _proposals(root, write=True)
    with stack:
        record = _load(proposals, name)
        if record["status"] not in _OPEN_STATUSES:
            raise ValueError("Only pending proposals can be applied.")
        # The digest only detects accidents. Anyone who can write the record can also
        # recompute it, so check the stored change by the same rules as a new proposal.
        stored = {"reason": record.get("reason"), "files": record.get("changes"), "generate": record.get("generate"), "decision": record.get("decision")}
        if normalize(stored) != {"reason": record["reason"], "changes": record["changes"],
                                 "generate": record["generate"], "decision": record.get("decision")}:
            raise ValueError("The proposal record breaks the proposal rules. Reject it and propose again.")
        if _snapshot(root) != record["base"]:
            return {"decision": "DENY", "codes": ["G008"], "message": "The project changed. Propose again."}
        for line in _diff(record, root):
            show(line)
        if not confirm():
            return {"decision": "DENY", "codes": ["G003"], "message": "Apply was not confirmed. Nothing changed."}
        gate = _stage_gate(root, record, rules, task, tests=True)
        if gate["decision"] != "ALLOW":
            record["status"] = "failed_checks"
            _history(record, "apply", "DENY", gate["codes"], tests=gate["tests"])
            _store(proposals, record)
            return {"decision": "DENY", "codes": gate["codes"], "tests": gate["tests"],
                    "message": "Checks failed. Nothing was applied."}
        if _snapshot(root) != record["base"]:
            return {"decision": "DENY", "codes": ["G008"], "message": "The project changed. Propose again."}
        try:
            done, created = _commit(root, record)
        except (OSError, ValueError):
            return {"decision": "DENY", "codes": ["G003"], "message": "Apply stopped. Files were restored."}
        if (codes := guard_live.check_live(root, rules)):
            _restore(done, created)
            record["status"] = "rolled_back"
            _history(record, "apply", "DENY", codes, approved_by="local terminal operator")
            _store(proposals, record)
            _audit(root, "apply", "DENY", codes)
            return {"decision": "DENY", "codes": codes, "message": "Live checks failed. Files were restored."}
        record["status"] = "applied"
        _history(record, "apply", "ALLOW", [], approved_by="local terminal operator")
        _store(proposals, record)
    # The operator approved these files, so a running task does not count them as a stray change.
    scope.accept(root, [target.relative_to(root).as_posix() for target, _ in done])
    _audit(root, "apply", "ALLOW", [])
    return {"decision": "ALLOW", "codes": [], "paths": [c["path"] for c in record["changes"]],
            "message": "Applied. Review the files and run vector check."}


def reject(root: Path, proposal_id: str) -> dict:
    if not isinstance(proposal_id, str) or not _ID.fullmatch(proposal_id):
        raise ValueError("Choose a proposal from agent list.")
    stack, proposals = _proposals(root, write=True)
    with stack:
        record = _load(proposals, f"{proposal_id}.json")
        if record["status"] not in _OPEN_STATUSES:
            raise ValueError("Only pending proposals can be rejected.")
        record["status"] = "rejected"
        _history(record, "reject", "ALLOW", [], approved_by="local terminal operator")
        _store(proposals, record)
    _audit(root, "reject", "ALLOW", [])
    return {"decision": "ALLOW", "codes": [], "message": "Rejected."}


def _terminal_confirm() -> bool:
    if not sys.stdin.isatty() or not sys.stderr.isatty():
        print("Apply needs an interactive terminal. Nothing changed.", file=sys.stderr)
        return False
    print("Type APPROVE and press Enter to apply this reviewed change: ", end="", file=sys.stderr, flush=True)
    return sys.stdin.readline(64) == "APPROVE\n"


def command(root: Path, args) -> int:
    """Run one operator request and print value-free JSON. Returns 0 only for an allowed result."""
    try:
        if args.action == "propose":
            if args.file.stat().st_size > _INPUT_LIMIT:
                raise ValueError("Reduce the size of the proposal file.")
            payload = json.loads(args.file.read_text(encoding="utf-8"))
            result = propose(root, payload, Policy())
        elif args.action == "list":
            result = {"proposals": summaries(root)}
        elif args.action == "apply":
            result = apply(root, args.id, _terminal_confirm, show=lambda line: print(line, file=sys.stderr))
        else:
            result = reject(root, args.id)
    except (OSError, ValueError, RecursionError, json.JSONDecodeError):
        result = {"decision": "DENY", "codes": ["G003"],
                  "message": "Check the proposal, the approved Guard rules and project permissions."}
    print(json.dumps(result, separators=(",", ":")))
    return 0 if result.get("decision", "ALLOW") == "ALLOW" else 1
