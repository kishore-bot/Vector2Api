"""What `await self.paid(Paid(1))` of a durable event does. Python only, because
only Python knows the transaction of the handler; every rule is in the module."""

from vector2 import _loop
from vector2._engine import module_ask
from vector2.db import context

# The database entry of the event tables, asked once at each start.
_entry: str | None = None


def reset(_classes) -> None:
    """The settings may differ at a new start."""
    global _entry
    _entry = None


async def store(name: str, shared: bool, key: str | None, data: bytes) -> str:
    """Stores one event in the transaction of the command, or on its own outside
    of one. Gives its id."""
    global _entry
    if _entry is None:
        _entry = await module_ask("events.open/1", (), None, "")
    transaction = await context.transaction(_entry)
    values = (name, data, key, _loop.asker.get(), transaction, shared, _loop.work_id.get())
    return await module_ask("events.add/1", values, None, "")
