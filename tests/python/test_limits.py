"""Limits: a unit with `max_inflight` sheds the extra calls with 503, a full queue
sheds too, a call that waits longer than `max_wait` is refused before it starts,
a body above `max_body_bytes` gives 413, and a tenant over its rate gives 429."""

import asyncio
import time
from dataclasses import dataclass

from vector2 import App, Caller, command, query, unit
from conftest import TCP

STARTED: list[int] = []


@unit(max_inflight=1)
class Narrow:
    @query(public=True)
    async def slow(self, n: int) -> int:
        STARTED.append(n)
        await asyncio.sleep(0.3)
        return n


@unit
class Blocking:
    @query(public=True)
    def block(self, n: int) -> int:
        # A sync handler holds the loop, so the others wait in the queue.
        time.sleep(0.05)
        return n


async def test_unit_max_inflight_sheds_the_extra_calls_with_503(serving):
    app = App(Narrow, config=TCP)
    async with serving(app) as (client, _):
        replies = await asyncio.gather(*(client.call("GET", f"/narrow/slow?n={i}") for i in range(5)))
    statuses = [reply.status for reply in replies]
    assert 200 in statuses
    assert 503 in statuses
    assert set(statuses) <= {200, 503}
    for reply in replies:
        if reply.status == 503:
            assert reply.error == "E_OVERLOAD"
    served = [reply.json for reply in replies if reply.status == 200]
    assert sorted(served) == sorted(set(served))


async def test_full_queue_sheds_with_503(serving):
    app = App(Blocking, config=TCP + "\n[limits]\nmax_queue = 1\n")
    async with serving(app) as (client, _):
        replies = await asyncio.gather(*(client.call("GET", f"/blocking/block?n={i}") for i in range(12)))
    statuses = [reply.status for reply in replies]
    assert 503 in statuses, statuses
    assert 200 in statuses, statuses
    assert all(reply.error == "E_OVERLOAD" for reply in replies if reply.status == 503)


async def test_call_that_waits_too_long_is_refused_before_it_starts(serving):
    STARTED.clear()
    app = App(Narrow, config=TCP + "\n[limits]\nmax_wait = 0.05\n")
    async with serving(app) as (client, _):
        first, second = await asyncio.gather(
            client.call("GET", "/narrow/slow?n=1"),
            client.call("GET", "/narrow/slow?n=2"),
        )
    # Either one may arrive first.
    assert sorted([first.status, second.status]) == [200, 503]
    assert len(STARTED) == 1, "the refused call must not start"


@dataclass
class Note:
    text: str


@unit
class Writes:
    @command(public=True)
    def write(self, note: Note) -> Note:
        return note


async def test_body_above_the_limit_gives_413(serving):
    app = App(Writes, config=TCP + "\n[limits]\nmax_body_bytes = 100\n")
    async with serving(app) as (client, _):
        small = await client.call("POST", "/writes/write", {"text": "ok"})
        big = await client.call("POST", "/writes/write", {"text": "x" * 1000})
    assert small.status == 200
    assert big.status == 413
    assert big.error == "E_TOO_LARGE"


async def test_tenant_over_its_rate_gives_429(serving):
    @unit
    class Metered:
        @query
        def ping(self, caller: Caller) -> str:
            return "pong"

    tokens = {"t": Caller("acme", "u1"), "other": Caller("globex", "u1")}
    app = App(Metered, tokens=tokens, config=TCP + "\n[limits]\ntenant_rate = 0.5\ntenant_burst = 1\n")
    async with serving(app) as (client, _):
        first = await client.call("GET", "/metered/ping", None, client.bearer("t"))
        second = await client.call("GET", "/metered/ping", None, client.bearer("t"))
        other = await client.call("GET", "/metered/ping", None, client.bearer("other"))
    # The rate is of one tenant: another one with the same user id still gets in.
    assert other.status == 200, other.text
    assert first.status == 200
    assert second.status == 429
    assert second.error == "E_RATE_LIMIT"
