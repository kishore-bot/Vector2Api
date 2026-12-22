"""MCP feature helpers: elicitation, sampling, tasks, per-tool approval and a registry card.

Spec target: revision `SPEC_VERSION` (2026-07-28), the same revision `ai/mcp.py` negotiates
(a test checks they match). Checked on 2026-12-22 against the revision's schema: `elicitation/create`
and `sampling/createMessage` are there. The schema marks sampling as deprecated in this revision, so
new code should not depend on it. `tasks/get` and `tasks/cancel` are named in the tasks extension
docs, which also name `tasks/update`; that name is not used here. Check any field name against the
published schema before a release.

These are pure helpers. They build and check JSON-RPC params and keep task state. They do not
open sockets, and they call no model. The transport stays in `ai/mcp.py` and `ai/mcp_client.py`.
"""

import re
import uuid
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from enum import Enum
from typing import Any

from vector2.core.errors import Conflict, Forbidden, Invalid, Overloaded


SPEC_VERSION = "2026-07-28"
ELICIT = "elicitation/create"
SAMPLE = "sampling/createMessage"
TASK_GET = "tasks/get"
TASK_CANCEL = "tasks/cancel"

MAX_MESSAGE = 1024
MAX_PROPERTIES = 16
MAX_ENUM = 32
MAX_SAMPLE_TOKENS = 1024
MAX_SAMPLE_MESSAGES = 32
MAX_SAMPLE_TEXT = 8192
MAX_SAMPLE_CALLS = 8
MAX_TASKS = 256
_KINDS = {"string", "number", "integer", "boolean"}
_NAME = re.compile(r"[a-z][a-z0-9_.]{0,63}")
_VERSION = re.compile(r"\d+\.\d+\.\d+")


# Elicitation: the server asks the user a question in the middle of a call.

def elicitation(message: str, schema: Mapping[str, Any]) -> dict:
    """Build an elicitation request with a flat schema of primitive fields only."""
    if type(message) is not str or not message.strip() or len(message) > MAX_MESSAGE:
        raise Invalid("Ask a question of 1 to 1024 characters.")
    if type(schema) is not dict or schema.get("type") != "object" or type(schema.get("properties")) is not dict:
        raise Invalid("Declare an object schema with properties.")
    properties = schema["properties"]
    if not properties or len(properties) > MAX_PROPERTIES:
        raise Invalid("Ask for 1 to 16 fields.")
    for name, spec in properties.items():
        if type(name) is not str or not name.isidentifier() or type(spec) is not dict:
            raise Invalid("Use identifier field names with schema objects.")
        if spec.get("type") not in _KINDS:
            raise Invalid("Elicitation fields must be string, number, integer or boolean.")
        if "enum" in spec and (type(spec["enum"]) is not list or not 1 <= len(spec["enum"]) <= MAX_ENUM
                               or not all(type(v) is str for v in spec["enum"])):
            raise Invalid("Enum choices must be 1 to 32 strings.")
    return {"method": ELICIT, "params": {"message": message, "requestedSchema": dict(schema)}}


def check_elicitation_reply(reply: Mapping[str, Any], schema: Mapping[str, Any]) -> dict | None:
    """Return the accepted values, or None on decline or cancel. Reject extra or mistyped fields."""
    action = reply.get("action")
    if action in ("decline", "cancel"):
        return None
    if action != "accept" or type(reply.get("content")) is not dict:
        raise Invalid("The client must accept, decline or cancel with content.")
    content, properties = reply["content"], schema["properties"]
    if set(content) - set(properties):
        raise Invalid("The client returned fields that were not requested.")
    checks = {"string": str, "number": (int, float), "integer": int, "boolean": bool}
    for name, value in content.items():
        kind = properties[name]["type"]
        if type(value) is bool and kind != "boolean" or not isinstance(value, checks[kind]):
            raise Invalid("A field has the wrong type.")
        if "enum" in properties[name] and value not in properties[name]["enum"]:
            raise Invalid("A field is not one of the allowed choices.")
    return dict(content)


# Sampling: the server asks the client's model, within the client's limits.

@dataclass(slots=True)
class SamplingGate:
    """Counts sampling requests per session so one tool call cannot spend the client's model budget."""

    limit: int = MAX_SAMPLE_CALLS
    used: int = 0

    def __post_init__(self) -> None:
        if type(self.limit) is not int or not 1 <= self.limit <= MAX_SAMPLE_CALLS:
            raise ValueError("Allow from 1 to 8 sampling requests per session.")

    def request(self, messages: Sequence[Mapping[str, Any]], *, max_tokens: int,
                system: str = "") -> dict:
        """Build a sampling request. Tools are never offered through sampling."""
        if self.used >= self.limit:
            raise Overloaded("The session reached its sampling limit.")
        if type(messages) not in (list, tuple) or not 1 <= len(messages) <= MAX_SAMPLE_MESSAGES:
            raise Invalid("Supply from 1 to 32 sampling messages.")
        clean = []
        for message in messages:
            if message.get("role") not in ("user", "assistant") or type(message.get("text")) is not str:
                raise Invalid("Sampling messages need role user or assistant and text.")
            if not message["text"] or len(message["text"]) > MAX_SAMPLE_TEXT or "\x00" in message["text"]:
                raise Invalid("Keep each sampling message within 8 KiB of text.")
            clean.append({"role": message["role"], "content": {"type": "text", "text": message["text"]}})
        if type(max_tokens) is not int or not 1 <= max_tokens <= MAX_SAMPLE_TOKENS:
            raise Invalid("Cap sampling at 1 to 1024 output tokens.")
        self.used += 1
        params: dict[str, Any] = {"messages": clean, "maxTokens": max_tokens}
        if system:
            params["systemPrompt"] = system[:MAX_SAMPLE_TEXT]
        return {"method": SAMPLE, "params": params}


# Tasks: a long tool call runs as a job and the client polls its status.

class TaskState(str, Enum):
    WORKING = "working"
    INPUT_REQUIRED = "input_required"
    COMPLETED = "completed"
    FAILED = "failed"
    CANCELLED = "cancelled"


_MOVES = {
    TaskState.WORKING: {TaskState.INPUT_REQUIRED, TaskState.COMPLETED, TaskState.FAILED, TaskState.CANCELLED},
    TaskState.INPUT_REQUIRED: {TaskState.WORKING, TaskState.CANCELLED, TaskState.FAILED},
}


@dataclass(slots=True)
class Task:
    """One long call. Only the tenant and user that started it may read or cancel it."""

    id: str
    tool: str
    tenant: str
    user: str
    state: TaskState = TaskState.WORKING
    result: Any = None
    error: str = ""


class TaskBook:
    """Bounded in-process task registry with tenant and user checks on every access."""

    def __init__(self, limit: int = MAX_TASKS):
        if type(limit) is not int or not 1 <= limit <= 4096:
            raise ValueError("Keep from 1 to 4096 tasks.")
        self._limit = limit
        self._tasks: dict[str, Task] = {}

    def start(self, tool: str, *, tenant: str, user: str) -> Task:
        if type(tool) is not str or not _NAME.fullmatch(tool):
            raise Invalid("Use a declared operation name for a task.")
        if len(self._tasks) >= self._limit:
            raise Overloaded("Too many MCP tasks are open. Wait for some to finish.")
        task = Task(uuid.uuid4().hex, tool, tenant, user)
        self._tasks[task.id] = task
        return task

    def _own(self, task_id: str, tenant: str, user: str) -> Task:
        task = self._tasks.get(task_id)
        # Another user's task looks the same as a missing one.
        if task is None or (task.tenant, task.user) != (tenant, user):
            raise Invalid("No MCP task with that ID exists for this caller.")
        return task

    def move(self, task_id: str, state: TaskState, *, tenant: str, user: str, result: Any = None,
             error: str = "") -> Task:
        task = self._own(task_id, tenant, user)
        if state is task.state:
            return task
        if state not in _MOVES.get(task.state, set()):
            raise Conflict(f"A {task.state.value} task cannot become {state.value}.")
        task.state = state
        if state is TaskState.COMPLETED:
            task.result = result
        if state is TaskState.FAILED:
            task.error = error[:256]
        return task

    def get(self, task_id: str, *, tenant: str, user: str) -> Task:
        return self._own(task_id, tenant, user)

    def cancel(self, task_id: str, *, tenant: str, user: str) -> Task:
        return self.move(task_id, TaskState.CANCELLED, tenant=tenant, user=user)


# Per-tool approval and the registry card.

@dataclass(frozen=True, slots=True)
class ToolRule:
    """Declared policy for one MCP tool: who approves it, and its model token limit."""

    name: str
    description: str = ""
    approve: str | None = None
    token_limit: int | None = None


@dataclass(slots=True)
class Registry:
    """The tools a server exposes, with per-tool approval, and a card for registries."""

    name: str
    version: str
    rules: dict[str, ToolRule] = field(default_factory=dict)

    def __post_init__(self) -> None:
        if not _NAME.fullmatch(self.name) or not _VERSION.fullmatch(self.version):
            raise ValueError("Use a short server name and a x.y.z version.")

    def register(self, rule: ToolRule) -> None:
        if not _NAME.fullmatch(rule.name) or rule.name in self.rules or len(self.rules) >= 128:
            raise ValueError("Register each tool once, up to 128 tools.")
        if len(rule.description) > 512:
            raise ValueError("Keep tool descriptions within 512 characters.")
        if rule.approve is not None and not re.fullmatch(r"[a-z][a-z0-9:_-]{0,63}", rule.approve):
            raise ValueError("Name the approver permission in lowercase.")
        if rule.token_limit is not None and not 1 <= rule.token_limit <= 1048576:
            raise ValueError("Set a tool token limit from 1 to 1048576.")
        self.rules[rule.name] = rule

    def needs_approval(self, tool: str) -> str | None:
        """Return the approver permission for a tool, or None when it runs without review."""
        rule = self.rules.get(tool)
        if rule is None:
            raise Forbidden("The tool is not registered.")
        return rule.approve

    def card(self) -> dict:
        """A server card with tool names and approval flags. It holds no secrets and no endpoints."""
        return {
            "name": self.name,
            "version": self.version,
            "tools": [
                {"name": rule.name, "description": rule.description,
                 "approval": rule.approve is not None, "approver": rule.approve,
                 "tokenLimit": rule.token_limit}
                for rule in sorted(self.rules.values(), key=lambda r: r.name)
            ],
        }
