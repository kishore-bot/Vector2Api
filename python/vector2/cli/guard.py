"""Operator-owned decisions for the CLI and the local MCP server."""

import hashlib
import json
import os
import sys
from pathlib import Path

from vector2.cli import guard_live, guard_store, guard_task, mcp_project, mcp_runner, mcp_write
from vector2.cli.agent_perm import Policy
from vector2.cli.context import scope

_TOOLS = {
    "project_map", "explain", "inspect_unit", "explain_contract", "check_architecture",
    "security_scan", "inspect_config", "create_unit", "run_tests", "check_database", "propose_change",
    "find_code", "who_uses", "decisions", "check_code",
}
_EFFECTS = {"run_tests", "check_database", "create_unit"}
_FIELDS = {"create_unit": "name", "explain_contract": "contract", "inspect_unit": "unit", "explain": "unit",
           "find_code": "task", "who_uses": "name"}
_MESSAGES = {
    "G001": "Choose an available tool with the required operator permissions.",
    "G002": "Use only the fields and declaration names shown in tools/list.",
    "G003": "Review vector.guard.toml and the local Guard state before retrying.",
    "G004": "Review the action locally with vector guard pre before restarting MCP.",
    "G005": "Resolve incomplete coverage or security findings with vector check.",
    "G006": "Run the project tests locally and resolve failures or incomplete coverage.",
    "G007": "Check the tool result and retry locally.",
    "G008": "The project changed. Repeat the review on a stable checkout.",
    scope.CODE: "Undo changes outside the allowed files of this task, or ask the operator to widen the task",
    **guard_live.MESSAGES, **guard_task.MESSAGES,
}


def _report(decision, codes, **extra):
    return {"decision": decision, "codes": codes, "fixes": [_MESSAGES[code] for code in codes], **extra}


def _valid(tool, arguments):
    if not isinstance(arguments, dict):
        return False
    if tool == "propose_change":
        from vector2.cli.agent_change import valid_arguments
        return valid_arguments(arguments)
    field = _FIELDS.get(tool)
    if not arguments:
        return field is None or tool == "explain"
    if not field or set(arguments) != {field}:
        return False
    value = arguments[field]
    if not isinstance(value, str) or len(value) > (400 if tool in ("find_code", "who_uses") else 161):
        return False
    if tool == "find_code":
        return 0 < len(value.strip()) <= 300 and value.isprintable()
    if tool == "who_uses":
        return all(part.isidentifier() for part in value.split("."))
    if tool == "create_unit":
        try:
            mcp_write.validate_name(value)
        except ValueError:
            return False
    parts = value.split(".", 1) if field == "contract" else [value]
    return all(part.isidentifier() and len(part) <= 80 for part in parts)


def _snapshot(root, *, migrations=False):
    files = mcp_project._ProjectFiles(root, config=True)
    digest = hashlib.sha256()
    for path, data in files:
        digest.update(os.fsencode(path) + b"\0" + hashlib.sha256(data).digest())
    if files.skipped or files.filtered:
        raise ValueError
    if migrations:
        for name, data in guard_task._migration_files(root):
            digest.update(b"migrations/" + os.fsencode(name) + b"\0" + hashlib.sha256(data).digest())
    return digest.hexdigest()


class Guard:
    """Bind decisions and a single optional review grant to one project session."""

    def __init__(self, root: Path, policy: Policy, approval: str | None = None):
        self.root = root
        self.policy = policy
        self.original = root.lstat()
        self.approval = approval

    def _rules(self):
        if not os.path.samestat(self.original, self.root.lstat()):
            raise ValueError
        return guard_store.rules(self.root)

    def visible(self, tool):
        """Project rules can further reduce discovery, never widen it."""
        try:
            return tool in _TOOLS and self.policy.allows(tool) and tool not in self._rules()["deny_tools"]
        except (OSError, ValueError):
            return False

    def access(self, kind, permitted):
        """Check protected state on resource and prompt access without logging client input."""
        self._rules()
        self._record("pre", kind, [] if permitted else ["G001"])

    def operation_visible(self):
        """Apply the approved rules to an operator-enabled app capability."""
        try:
            return self.policy.level != "read" and "call_operation" not in self._rules()["deny_tools"]
        except (OSError, ValueError):
            return False

    def operation_access(self, selected):
        """Audit an app tool decision without storing any of its inputs."""
        return self._record("pre", "call_operation", [] if selected and self.operation_visible() else ["G001"])

    def _record(self, stage, tool, codes, approval=None):
        decision = "ASK" if codes == ["G004"] else "DENY" if codes else "ALLOW"
        guard_store.audit(self.root, stage, tool, decision, codes[:16])
        return _report(decision, codes, **({"approval": approval} if approval else {}))

    def pre(self, tool, arguments):
        """Record a decision before dispatch, with no user strings in the activity log."""
        if not os.path.samestat(self.original, self.root.lstat()):
            return _report("DENY", ["G008"])
        if not isinstance(tool, str) or tool not in _TOOLS:
            return self._record("pre", "unknown", ["G001"])
        try:
            rules = self._rules()
        except (OSError, ValueError):
            return self._record("pre", tool, ["G003"])
        if not self.policy.allows(tool) or tool in rules["deny_tools"]:
            return self._record("pre", tool, ["G001"])
        if not _valid(tool, arguments):
            return self._record("pre", tool, ["G002"])
        if tool in _EFFECTS:
            codes = guard_live.check_live(self.root, rules)
            if tool == "create_unit" and self._outside(f"features/{arguments['name']}"):
                codes.append(scope.CODE)
            if tool == "create_unit" and {"vector2", "vector2.unit"}.intersection(rules["forbidden_imports"]):
                codes = sorted(set(codes) | {"G107"})
            if not mcp_project.invoke(self.root, "security_scan", {})["ok"]:
                codes.append("G005")
            if codes:
                return self._record("pre", tool, codes)
            if tool in rules["review_tools"]:
                request = [str(self.root), rules["digest"], self.policy.role, self.policy.level,
                           tool, arguments, _snapshot(self.root)]
                digest = hashlib.sha256(json.dumps(request, sort_keys=True).encode()).hexdigest()
                if self.approval != digest:
                    return self._record("pre", tool, ["G004"], digest)
                self.approval = None
        return self._record("pre", tool, [])

    def _outside(self, path):
        """Whether the running task forbids a change of `path`. One that cannot be read forbids all."""
        try:
            return bool(scope.outside(scope.current(self.root), [path]))
        except (OSError, ValueError):
            return True

    def _scope(self):
        """The code of the task scope, when files outside of it were changed."""
        try:
            return [scope.CODE] if scope.changed_outside(self.root) else []
        except (OSError, ValueError):
            return [scope.CODE]

    def finish(self, tool, result):
        """Record outcomes and run live checks immediately after a generated change."""
        failed = result.get("isError") or result.get("ok") is False
        self._record("result", tool, ["G007"] if failed else [])
        if tool == "create_unit" and not failed:
            report = self.check("live")
            if report["decision"] != "ALLOW":
                return {"isError": True, "message": "Unit created. Resolve live Guard findings.", **report}
        return result

    def check(self, stage):
        """Run local live checks or the full task gate including the test snapshot."""
        if stage not in {"live", "task"}:
            raise ValueError
        rules = self._rules()
        if stage == "task":
            try:
                before = _snapshot(self.root, migrations=True)
            except (OSError, ValueError):
                before = None
        codes = guard_live.check_live(self.root, rules) + self._scope()
        if stage == "task":
            codes.extend(guard_task.check_task(self.root))
            if before is None and not codes:
                codes.append("G008")
            if not codes:
                if before != _snapshot(self.root, migrations=True) or rules != self._rules():
                    return self._record(stage, "check", ["G008"])
                review = self.pre("run_tests", {})
                if review["decision"] != "ALLOW":
                    return self._record(stage, "check", review["codes"], review.get("approval"))
                if mcp_runner.run_isolated_tests(self.root)["status"] != "passed":
                    codes.append("G006")
                if before != _snapshot(self.root, migrations=True) or rules != self._rules():
                    codes.append("G008")
        report = self._record(stage, "check", codes)
        project = mcp_project.inspect_project(self.root)
        if events := project.get("events"):
            report["event_declarations"] = events
        if caches := project.get("cached_methods"):
            report["cache_declarations"] = caches
        if transports := project.get("transports"):
            report["transports"] = transports
        if exports := project.get("exports"):
            report["exports"] = exports
        if extensions := project.get("native_extensions"):
            report["native_extensions"] = extensions
        if project.get("agent_streams"):
            report["agent_streams"] = True
        if gateway := project.get("model_gateway"):
            report["model_gateway"] = gateway
        if retrieval := project.get("retrieval"):
            report["retrieval"] = retrieval
        return report


def command(root: Path, args) -> int:
    """Run one local operator request and print machine-readable, value-free results."""
    if sys.platform != "linux":
        print("vector guard needs Linux, because Guard checks file owners and permissions. Use WSL on Windows.",
              file=sys.stderr)
        return 1
    try:
        if args.stage == "activity":
            result = {"events": guard_store.activity(root)}
        elif args.stage == "preview":
            result = {"digest": guard_store.preview(root)["digest"]}
        elif args.stage == "approve":
            if not sys.stdin.isatty() or not sys.stderr.isatty():
                print("Guard approval requires an interactive terminal.", file=sys.stderr)
                result = _report("DENY", ["G003"])
            else:
                print("Type APPROVE and press Enter to accept the reviewed Guard rules: ",
                      end="", file=sys.stderr, flush=True)
                if sys.stdin.readline(64) == "APPROVE\n":
                    guard_store.approve(root, args.digest)
                    result = _report("ALLOW", [])
                else:
                    result = _report("DENY", ["G003"])
        elif args.stage == "pre":
            policy = Policy(args.role, args.level, args.allow_tests, args.allow_db_doctor)
            values = {k: getattr(args, k) for k in ("unit", "contract", "name") if getattr(args, k) is not None}
            result = Guard(root, policy).pre(args.tool, values)
        else:
            result = Guard(root, Policy(allow_tests=args.stage == "task"),
                           getattr(args, "approve_action", None)).check(args.stage)
    except (OSError, ValueError, RecursionError):
        result = _report("DENY", ["G003"])
    print(json.dumps(result, separators=(",", ":")))
    return {"ALLOW": 0, "DENY": 1, "ASK": 2}[result.get("decision", "ALLOW")]
