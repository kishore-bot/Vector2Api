"""The live readers of stored events. One task of each process reads the tail of
all events from the module and feeds the channels of the engine; a reader that
goes on after an id reads what came before from the table."""

import asyncio
import json
import logging

from vector2 import _loop
from vector2._engine import module_ask, module_flow

log = logging.getLogger("vector2.events")

# The injected `Flow[T]` of each durable type, by the name of the type.
_flows: dict = {}
# Kept so that the task is not collected while it runs.
_tail: asyncio.Task | None = None
_PAUSE = 0.5


def watch(name: str, flow) -> None:
    """The engine says which durable types are read, when the app is made."""
    _flows[name] = flow


def start() -> None:
    """At every start of a served app."""
    global _tail
    if _flows:
        _tail = asyncio.get_running_loop().create_task(_follow())


async def _follow() -> None:
    after = None
    while True:
        try:
            async for text in module_flow("events.tail/1", (after,), ""):
                item = json.loads(text)
                if len(item) == 1:
                    # Where the tail starts: kept for a tail that is opened again.
                    after = item[0]
                    continue
                place, ident, name, tenant, data = item
                after = place
                if (flow := _flows.get(name)) is not None:
                    flow._feed(tenant, place, ident, data.encode())
            # The module ends the tail when the app stops.
            return
        except asyncio.CancelledError:
            raise
        except Exception:
            log.warning("the live events cannot be read; trying again", exc_info=True)
            await asyncio.sleep(_PAUSE)


async def after(reading, flow, last: str | None):
    """Fills a reader that has joined already with what came after `last`."""
    if last:
        name, shared = flow._event
        values = (name, shared, _loop.asker.get(), last)
        items, more, at = await module_ask("events.read/1", values, None, "")
        reading._resume(flow, [tuple(item) for item in items], more, (last, at))
    return reading
