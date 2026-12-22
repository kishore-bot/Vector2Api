"""Stream updates from an async agent in the request's lifetime."""

import asyncio
from collections.abc import AsyncIterator, Mapping
from typing import Any, Protocol

from vector2.core.errors import DeadlineExceeded, Overloaded
from vector2.runtime.flow import Flow
from vector2.runtime.scope import seconds


class Agent(Protocol):
    """The async stream interface used by LangGraph and adapters."""

    def astream(self, inputs: Mapping[str, Any], **options: Any) -> AsyncIterator: ...


def agent_flow[T](agent: Agent, inputs: Mapping[str, Any], *, items: int = 1024,
                  deadline: str | float = "30s", **options: Any) -> Flow[T]:
    """Run the agent lazily and close its source on timeout or departure."""
    if type(items) is not int or not 1 <= items <= 4096:
        raise ValueError("Set the agent update limit from 1 to 4096.")
    duration = seconds(deadline)
    if not 0 < duration <= 300:
        raise ValueError("Set the agent deadline between zero and five minutes.")
    inputs = dict(inputs)

    async def updates():
        source = agent.astream(inputs, **options)
        try:
            count = 0
            stop = asyncio.get_running_loop().time() + duration
            while True:
                async with asyncio.timeout_at(stop):
                    try:
                        update = await anext(source)
                    except StopAsyncIteration:
                        return
                count += 1
                if count > items:
                    raise Overloaded("The agent reached its update limit.")
                yield update
        except TimeoutError:
            raise DeadlineExceeded("The agent exceeded its deadline.") from None
        finally:
            if close := getattr(source, "aclose", None):
                await close()

    return Flow(updates)
