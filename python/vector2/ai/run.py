"""Trusted per-run boundaries for model and operation calls."""

import asyncio
from contextlib import asynccontextmanager
from contextvars import ContextVar
from dataclasses import dataclass

from vector2.core.errors import DeadlineExceeded, Forbidden, Overloaded
from vector2.runtime.scope import seconds


@dataclass(slots=True)
class _Budget:
    remaining_steps: int
    remaining_tools: int
    remaining_tokens: int
    closed: bool = False
    planner_owned: bool = False  # True inside `Agent.run`, where each planner turn already paid its step

    def use(self, *, steps=1, tools=0, tokens=0):
        if self.closed:
            raise Forbidden("The agent run is closed.")
        if self.remaining_steps < steps or self.remaining_tools < tools or self.remaining_tokens < tokens:
            raise Overloaded("The agent reached its step, tool or token limit.")
        self.remaining_steps -= steps
        self.remaining_tools -= tools
        self.remaining_tokens -= tokens


_active = ContextVar("vector2_ai_budget", default=None)


@asynccontextmanager
async def run(*, steps: int = 12, tools: int = 8, tokens: int = 65536, deadline: str | float = "30s",
              planner: bool = False):
    """Bound all calls made by this agent run, including its child tasks.

    `planner=True` is set only by `Agent.run`: its tool and model calls inside a turn then cost no
    extra step. Anywhere else each tool or model call costs one step, as before.
    """
    if _active.get() is not None:
        raise Forbidden("Keep model and tool calls inside one agent budget.")
    values = ((steps, 64), (tools, 32), (tokens, 1048576))
    duration = seconds(deadline)
    if any(type(n) is not int or not 1 <= n <= maximum for n, maximum in values) or not 0 < duration <= 300:
        raise ValueError("Choose bounded agent steps, calls, tokens and a deadline up to five minutes.")
    budget = _Budget(steps, tools, tokens, planner_owned=planner)
    marker = _active.set(budget)
    try:
        try:
            async with asyncio.timeout(duration):
                yield
        except TimeoutError:
            raise DeadlineExceeded("The agent run reached its deadline.") from None
    finally:
        budget.closed = True
        _active.reset(marker)


def use(*, steps=1, tools=0, tokens=0, required=False, in_turn=False):
    """Charge the active budget before starting provider or tool work.

    A planner turn costs one step, charged by `Agent.run` itself. A tool or model call made
    inside that turn passes `in_turn=True`, so it costs no step when the budget is planner-owned.
    Every other call costs one step.
    """
    budget = _active.get()
    if budget is None:
        if required:
            raise Forbidden("Start tools inside a bounded agent run.")
        return
    charged = 0 if (in_turn and budget.planner_owned) else 1
    budget.use(steps=charged, tools=tools, tokens=tokens)
