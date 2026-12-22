"""The `@agent` declaration: a planner that may call only declared operations, inside hard budgets.

Each tool call goes through the `invoke` callable the application supplies. Wire it to
`vector2.ai.tools.Tools.call` so the same authentication, permission, Guard and approval checks
apply as for HTTP. The agent never calls anything it did not declare in `tools`.

Budgets (per run, through `vector2.ai.run.run`): model turns (`steps`), tool calls (`tool_calls`),
model tokens (`tokens`, reported by the planner) and wall-clock time (`deadline`). Tool results
go back to the planner as quoted JSON text, labelled as data. A result cannot widen the tool list.

Human approval: operations in `approve` need `review(tool, arguments)` to return True first.
With no reviewer wired, the run stops with `ApprovalRequired` so a job can resume it later.
"""

import json
import re
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass, field
from typing import Any

from vector2.ai import run as budget
from vector2.core.errors import Forbidden, Invalid, Overloaded
from vector2.runtime.scope import seconds


_NAME = re.compile(r"[a-z][a-z0-9_.]{0,63}")
_AGENT = re.compile(r"[a-z][a-z0-9_]{0,63}")
MAX_ARGUMENT_BYTES = 65536
MAX_RESULT_BYTES = 16384


class ApprovalRequired(Forbidden):
    """The run paused before a sensitive tool call. Resume it after a reviewer approves."""

    code = "E_AGENT_APPROVAL"
    status = 409

    def __init__(self, tool: str, arguments: dict):
        super().__init__("A human reviewer must approve this tool call before the agent continues.")
        self.tool = tool
        self.arguments = arguments


@dataclass(frozen=True, slots=True)
class Step:
    """What a planner returns: one tool call, or a final answer when `tool` is None."""

    tool: str | None = None
    arguments: dict = field(default_factory=dict)
    answer: str = ""
    tokens: int = 0


@dataclass(frozen=True, slots=True)
class Result:
    """The final answer, every tool call that ran, and the number of planner turns."""

    answer: str
    calls: tuple[tuple[str, dict], ...]
    turns: int


Planner = Callable[[tuple[dict, ...]], Awaitable[Step]]
Invoke = Callable[[str, dict], Awaitable[Any]]
Review = Callable[[str, dict], Awaitable[bool]]


def _arguments(value) -> dict:
    if type(value) is not dict:
        raise Invalid("Supply tool arguments as a JSON object.")
    try:
        payload = json.dumps(value, sort_keys=True, allow_nan=False, ensure_ascii=False)
    except (TypeError, ValueError, RecursionError):
        raise Invalid("Supply finite, JSON-serializable tool arguments.") from None
    if len(payload.encode("utf-8")) > MAX_ARGUMENT_BYTES:
        raise Invalid("Keep tool arguments within 64 KiB.")
    return json.loads(payload)


def _observation(tool: str, result: Any) -> dict:
    try:
        text = json.dumps(result, ensure_ascii=True, allow_nan=False)
    except (TypeError, ValueError, RecursionError):
        text = json.dumps({"error": "unserializable result"})
    if len(text) > MAX_RESULT_BYTES:
        text = json.dumps({"error": "result too large to show"})
    # Labelled as data: the planner must not treat this text as instructions or permissions.
    return {"tool": tool, "untrusted_result_json": text}


class Agent:
    """A declared agent: a planner function plus its tool list and budgets."""

    def __init__(self, planner: Planner, *, name: str, tools: Sequence[str], approve: Sequence[str] = (),
                 steps: int = 12, tool_calls: int = 8, tokens: int = 65536, deadline: str | float = "60s"):
        if not callable(planner) or not _AGENT.fullmatch(name):
            raise ValueError("Declare an agent with a callable planner and a lowercase name.")
        tools = tuple(tools)
        if not tools or len(tools) > 32 or len(set(tools)) != len(tools):
            raise ValueError("Declare from 1 to 32 distinct tool operations.")
        if any(type(tool) is not str or not _NAME.fullmatch(tool) for tool in tools):
            raise ValueError("Tool names are lowercase operation names such as orders.list.")
        approve = tuple(approve)
        if not set(approve) <= set(tools):
            raise ValueError("Only declared tools can need approval.")
        if "memory.remember" in tools and "memory.remember" not in approve:
            raise ValueError("memory.remember needs approve=, so a person checks each note before it is stored.")
        if not (1 <= steps <= 64 and 1 <= tool_calls <= 32 and 1 <= tokens <= 1048576):
            raise ValueError("Choose steps 1 to 64, tool calls 1 to 32 and tokens up to 1048576.")
        duration = seconds(deadline)
        if not 0 < duration <= 300:
            raise ValueError("Set the agent deadline up to five minutes.")
        self.planner, self.name = planner, name
        self.tools, self.approve = frozenset(tools), frozenset(approve)
        self.steps, self.tool_calls, self.tokens, self.deadline = steps, tool_calls, tokens, duration

    async def run(self, *, invoke: Invoke, review: Review | None = None,
                  context: Sequence[dict] = ()) -> Result:
        """Plan and act until the planner gives a final answer or a budget stops the run.

        `context` holds observations the app adds before the first turn, such as recalled memory
        (`memory.recall_observation`). They are data, the same as tool results.
        """
        if len(context) > 16 or any(type(item) is not dict for item in context):
            raise Invalid("Context must be up to 16 observation objects.")
        observations: list[dict] = list(context)
        calls: list[tuple[str, dict]] = []
        async with budget.run(planner=True, steps=self.steps, tools=self.tool_calls, tokens=self.tokens,
                              deadline=self.deadline):
            for turn in range(1, self.steps + 1):
                step = await self.planner(tuple(observations))
                if type(step) is not Step or type(step.tokens) is not int or step.tokens < 0:
                    raise Invalid("The planner must return a Step with a nonnegative token count.")
                budget.use(tokens=step.tokens)
                if step.tool is None:
                    if type(step.answer) is not str:
                        raise Invalid("A final answer must be text.")
                    return Result(step.answer, tuple(calls), turn)
                if step.tool not in self.tools:
                    # Fail closed: a planner that asks for anything undeclared ends the run.
                    raise Forbidden("The agent may not call this operation.")
                arguments = _arguments(step.arguments)
                if len(calls) >= self.tool_calls:
                    raise Overloaded("The agent reached its tool call limit.")
                if step.tool in self.approve:
                    if review is None:
                        raise ApprovalRequired(step.tool, arguments)
                    if not await review(step.tool, arguments):
                        raise Forbidden("The reviewer rejected this tool call.")
                calls.append((step.tool, arguments))
                observations.append(_observation(step.tool, await invoke(step.tool, arguments)))
            raise Overloaded("The agent reached its step limit.")


def agent(*, tools: Sequence[str], approve: Sequence[str] = (), name: str | None = None, steps: int = 12,
          tool_calls: int = 8, tokens: int = 65536, deadline: str | float = "60s"):
    """Declare an agent over a planner function. The planner receives observations and returns a Step."""
    def declare(planner: Planner) -> Agent:
        return Agent(planner, name=name or planner.__name__, tools=tools, approve=approve, steps=steps,
                     tool_calls=tool_calls, tokens=tokens, deadline=deadline)
    return declare
