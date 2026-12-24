"""Runs `@stream` handlers: their items go to the client as they come."""

import asyncio
import inspect
from collections.abc import Callable, Coroutine
from typing import Any

from vector2.runtime.flow_shared import attach_native, serving

# A response starts with its first item. When that takes longer than this many
# seconds it starts without one, so that the client knows it is connected.
OPEN_AFTER = 1.0


def streaming(handler: Callable, where: str) -> Callable[..., Coroutine[Any, Any, None]]:
    """The handler as a coroutine function that writes to a sink, which it gets
    as its last argument."""

    async def run(*args: Any) -> None:
        *args, sink = args
        items = handler(*args)
        if inspect.isawaitable(items):
            items = await items
        # A SharedFlow or StateFlow: the native fan-out sends its items to this
        # response, so no Python code runs per listener and item. The drain of the
        # server ends these responses (see flow_shared.end_streams).
        serving(items)
        if attach_native(items, sink, sink.events):
            return
        if not hasattr(items, "__aiter__"):
            raise TypeError(f"{where} returned {type(items).__name__}, not a Flow")
        items = aiter(items)
        timer = asyncio.get_running_loop().call_later(OPEN_AFTER, sink.open)
        try:
            async for item in items:
                if (room := sink.send(item)) is not None:
                    await room
        finally:
            timer.cancel()
            if close := getattr(items, "aclose", None):
                await close()

    return run
