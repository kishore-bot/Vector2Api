"""The part of `Session` that has to be Python: waiting. The queue, the checks
and the frames are the engine's."""

import asyncio


async def next_message(session):
    """A message leaves the engine only when it is handed over, so a read that is
    cancelled loses nothing. The engine ends the loop with StopAsyncIteration."""
    while True:
        done, value = session._take()
        if done:
            return value
        await value


async def send(session, item):
    """Waits while the buffer of the session is full, at most the write timeout."""
    data = session._encode(item)
    if (room := session._push(data)) is None:
        return
    try:
        async with asyncio.timeout(session._patience) as limit:
            while room is not None:
                await room
                room = session._push(data)
    except TimeoutError:
        if not limit.expired():
            raise
        session._slow()
