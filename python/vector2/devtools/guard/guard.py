"""Operator-owned decisions for the CLI and the local MCP server."""

import hashlib
import json
import os
from pathlib import Path

from vector2.devtools.guard import live as guard_live, store as guard_store, task as guard_task
from vector2.devtools.mcp import project as mcp_project, runner as mcp_runner, write as mcp_write
from vector2.devtools.guard.policy import Policy
from vector2.devtools.context import scope

_TOOLS = {
    "project_map", "explain", "inspect_unit", "explain_contract", "check_architecture",
    "security_scan", "inspect_config", "create_unit", "run_tests", "check_database", "propose_change",
    "find_code", "who_uses", "decisions", "check_code",
}
# The app's write operations, reviewed like the tools above. Reads are checked by operation_access.
_OPERATION = "call_operation"
_EFFECTS = {"run_tests", "check_database", "create_unit", _OPERATION}
_OPERATION_BYTES = 128 * 1024
_FIELDS = {"create_unit": "name", "explain_contract": "contract", "inspect_unit": "unit", "explain": "unit",
           "find_code": "task", "who_uses": "name"}
_MESSAGES = {
    "G001": "Choose an available tool with the required operator permissions.",
    "G002": "Use only the fields and declaration names shown in tools/list.",
    "G003": "Review vector.guard.toml and the local Guard state before retrying.",
    "G004": "Ask the operator to approve this action at a terminal with vector guard grant, then retry.",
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
        from vector2.devtools.guard.change import valid_arguments
        return valid_arguments(arguments)
    if tool == _OPERATION:
        return set(arguments) == {"operation", "fields"} and isinstance(arguments["operation"], str) and (
            0 < len(arguments["operation"]) <= 120 and isinstance(arguments["fields"], dict)
            and len(json.dumps(arguments["fields"], separators=(",", ":"))) <= _OPERATION_BYTES)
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
    """Bind decisions to one project session. Only an operator's terminal grant lets a reviewed action run."""

    def __init__(self, root: Path, policy: Policy):
        self.root = root
        self.policy = policy
        self.original = root.lstat()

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
        """Audit a read-only app tool decision without storing any of its inputs."""
        return self._record("pre", _OPERATION, [] if selected and self.operation_visible() else ["G001"])

    def operation_pre(self, name, fields, declared):
        """Review a write of an app tool like any other effectful tool, with the same checks and audit."""
        if not os.path.samestat(self.original, self.root.lstat()):
            return _report("DENY", ["G008"])
        if not declared:
            return self._record("pre", _OPERATION, ["G001"])
        return self._decide(_OPERATION, {"operation": name, "fields": fields})

    def _record(self, stage, tool, codes, action=None):
        decision = "ASK" if codes == ["G004"] else "DENY" if codes else "ALLOW"
        guard_store.audit(self.root, stage, tool, decision, codes[:16])
        return _report(decision, codes, **({"action": action} if action else {}))

    def pre(self, tool, arguments):
        """Record a decision before dispatch, with no user strings in the activity log."""
        if not os.path.samestat(self.original, self.root.lstat()):
            return _report("DENY", ["G008"])
        # A client may send the app's name for its own write, so it is unknown here.
        if not isinstance(tool, str) or tool not in _TOOLS:
            return self._record("pre", "unknown", ["G001"])
        return self._decide(tool, arguments)

    def _decide(self, tool, arguments):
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
                # The digest names the action. Only a terminal grant of it lets it run, once.
                if not guard_store.review(self.root, digest, tool, arguments):
                    return self._record("pre", tool, ["G004"], digest)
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
                    return self._record(stage, "check", review["codes"], review.get("action"))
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
