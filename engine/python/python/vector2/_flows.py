"""The part of `Send` and `Flow` that has to be Python: waiting. The events, the
tenants and the channels are classes of the engine."""

import asyncio
import contextvars

# The `Scope` of the running request: its tenant, and what waits for its commit.
scope = contextvars.ContextVar("vector2_sending", default=None)


async def next_item(reading):
    """One read. An item leaves the reader only when it is handed over, so a read
    that is cancelled loses nothing."""
    while True:
        done, value = reading._take()
        if done:
            return value
        await value


def wake(future):
    if not future.done():
        future.set_result(None)


def read_ahead(items):
    """The next item of a plain async iterator, such as a flow of another service, as
    a task: it goes on when the read that asked for it is given up."""
    async def read():
        return await anext(items)

    return asyncio.ensure_future(read())


async def close(reading):
    """`aclose` of a reader of the engine, for who closes any async iterator."""
    reading.close()
