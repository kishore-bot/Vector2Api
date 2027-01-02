"""A client that starts calls and leaves at once runs no more of the slow code
at the same moment than the pool has threads, and nothing piles up without end."""

import asyncio
import socket
import ssl
import threading
import time

from conftest import TCP
from vector2 import App, blocking, command, on, service, unit

LOCK = threading.Lock()
RUNNING = [0]
MOST = [0]
DONE = [0]


@service
class Slow:
    @on(blocking)
    def work(self) -> None:
        with LOCK:
            RUNNING[0] += 1
            MOST[0] = max(MOST[0], RUNNING[0])
        time.sleep(0.1)
        with LOCK:
            RUNNING[0] -= 1
            DONE[0] += 1


@unit(path="/", max_inflight=1)
class Door:
    slow: Slow

    @command(path="/enter", public=True)
    async def enter(self) -> str:
        await self.slow.work()
        return "in"


def leave(port: int) -> None:
    """One call whose client is gone as soon as its handler has had time to start."""
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    head = b"POST /enter HTTP/1.1\r\nHost: a\r\nContent-Length: 0\r\n\r\n"
    with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10)) as wire:
        wire.sendall(head)
        time.sleep(0.01)


async def test_calls_that_are_left_stay_within_the_pool(serving):
    app = App(Door, config=TCP + "\n[pools]\nblocking = 2\n")
    async with serving(app) as (client, _):
        for _ in range(60):
            await asyncio.to_thread(leave, client.port)
        # The threads finish what they took; what still waited is dropped.
        for _ in range(100):
            await asyncio.sleep(0.1)
            if not RUNNING[0]:
                break
        ran = DONE[0]
        await asyncio.sleep(0.5)
    print(f"most at once {MOST[0]}, ran {ran} of 60")
    # A place of the unit is free when its client has left; the pool is the bound.
    assert 1 <= MOST[0] <= 2 and ran < 60
    assert RUNNING[0] == 0 and DONE[0] == ran
