"""What the app sent during a test. Only stored events can be read back: the
module `events` has a service for it, and no other module has."""

import asyncio
import dataclasses
import json

from vector2 import _engine


@dataclasses.dataclass(frozen=True, slots=True)
class SentEvent:
    """One stored event: its id, the name of its type, its tenant and its data."""

    id: str
    name: str
    tenant: str
    data: object


class Sent:
    """`client.sent`. It starts where the client started."""

    def __init__(self):
        self._mark: int | None = None
        self._why = "the client has not started"

    async def _start(self):
        """Keeps the place of the newest event. An app without the module
        `events` has nothing to read."""
        try:
            flow = _engine.module_flow("events.tail/1", (None,), "")
            try:
                async with asyncio.timeout(10):
                    self._mark = json.loads(await anext(flow))[0]
            finally:
                flow.close()
        except Exception as error:
            self._mark, self._why = None, str(error)

    async def events(self, *, quiet: float = 0.5) -> list[SentEvent]:
        """The stored events of this client, of all tenants, in their order. It
        waits until none has come for `quiet` seconds."""
        if self._mark is None:
            raise RuntimeError(f"sent.events needs the module events and its tables: {self._why}")
        flow = _engine.module_flow("events.tail/1", (self._mark,), "")
        found = []
        try:
            while True:
                try:
                    async with asyncio.timeout(quiet):
                        item = json.loads(await anext(flow))
                except (TimeoutError, StopAsyncIteration):
                    return found
                # A single value only says where a tail starts.
                if len(item) == 5:
                    _place, ident, name, tenant, data = item
                    found.append(SentEvent(ident, name, tenant, json.loads(data)))
        finally:
            flow.close()
