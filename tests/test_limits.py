"""Limits per unit, tenant and time, essential routes, and the circuit breaker."""

import asyncio
import subprocess
import time
from collections.abc import AsyncIterator

import pytest
from conftest import until

from vector2 import (
    AdaptiveLimit,
    App,
    Breaker,
    Caller,
    Limits,
    NotFound,
    Rate,
    StartupError,
    Unavailable,
    query,
    scope,
    stream,
    unit,
)


async def test_route_rate_keys_on_the_verified_subject_and_the_declared_path(tls):
    @unit(path="/quota")
    class Quota:
        @query(path="/{item}", allow="read", rate=Rate(2, per="minute"))
        def item(self, item: int) -> int:
            return item

        @query(path="/other", allow="read", rate=Rate(2, per="minute"))
        def other(self) -> int:
            return 42

    tokens = {
        "alice1": Caller("tenant", "alice", ("read",)),
        "alice2": Caller("tenant", "alice", ("read",)),
        "bob": Caller("tenant", "bob", ("read",)),
        "another": Caller("another", "alice", ("read",)),
        "denied": Caller("tenant", "alice"),
    }
    async with App(Quota, tokens=tokens).serve(**tls.files) as server:
        call = lambda path, token: tls.get(server.port, f"/quota/{path}", token=token)
        assert (await call("1", "denied")).status == 403
        assert (await call("bad", "alice1")).status == 400
        assert (await call("1", "alice1")).status == 200
        assert (await call("2", "alice2")).status == 200
        refused = await call("3", "alice1")
        assert (refused.status, refused.error) == (429, "E_RATE_LIMIT")
        process = await tls.start(server.port, "/quota/3", "-D", "-", "-o", "/dev/null", token="alice2")
        header = (await process.communicate())[0].decode().lower()
        assert 50 <= int(header.split("retry-after: ")[1].split()[0]) <= 60
        for path, token in [("other", "alice1"), ("3", "bob"), ("3", "another")]:
            assert (await call(path, token)).status == 200


async def test_adaptive_refusal_releases_permits_and_does_not_take_caller_quota(tls):
    gate = Gate()

    @unit(path="/quota")
    class Quota:
        @query(public=True, adaptive=AdaptiveLimit(minimum=1, maximum=4, target_ms=100), rate=Rate(2))
        async def slow(self) -> int:
            return await gate.wait()

        @query(public=True, essential=True)
        def health(self) -> str:
            return "ok"

    async with App(Quota).serve(**tls.files) as server, asyncio.timeout(15):
        pending = asyncio.create_task(tls.get(server.port, "/quota/slow"))
        await until(lambda: gate.waiting == 1)
        busy = await tls.get(server.port, "/quota/slow")
        assert (busy.status, busy.error) == (503, "E_OVERLOAD")
        assert (await tls.get(server.port, "/quota/health")).status == 200
        gate.open.set()
        assert (await pending).status == 200
        assert (await tls.get(server.port, "/quota/slow")).status == 200
        assert (await tls.get(server.port, "/quota/slow")).status == 429

TOKENS = {"a1": Caller("a"), "a2": Caller("a"), "b": Caller("b")}


class Gate:
    def __init__(self):
        self.open = asyncio.Event()
        self.waiting = 0

    async def wait(self):
        self.waiting += 1
        await self.open.wait()
        return self.waiting


def waiting_app(**limits):
    gate = Gate()

    @unit(max_inflight=2)
    class Reports:
        @query
        async def slow(self) -> int:
            return await gate.wait()

        @stream
        async def feed(self) -> AsyncIterator[bool]:
            yield await gate.wait()

    @unit
    class Orders:
        @query
        async def slow(self) -> int:
            return await gate.wait()

        @query
        def fast(self) -> int:
            return 1

        @query(public=True, essential=True)
        def health(self) -> str:
            return "ok"

    return App(Reports, Orders, tokens=TOKENS, limits=Limits(**limits)), gate


async def test_a_full_unit_does_not_stop_the_others(tls):
    app, gate = waiting_app()
    async with app.serve(**tls.files) as server, asyncio.timeout(15), scope() as s:

        def get(path, token="a1"):
            return s.start(tls.get(server.port, path, token=token))

        # A stream holds its place as long as it runs.
        running = [get("/reports/slow"), get("/reports/feed")]
        await until(lambda: gate.waiting == 2)
        refused = await get("/reports/slow", "b").result()
        assert (refused.status, refused.error) == (503, "E_OVERLOAD")
        assert (await get("/orders/fast").result()).status == 200
        assert (await get("/reports/slow", "wrong").result()).status == 401
        gate.open.set()
        for handle in running:
            assert (await handle.result()).status == 200
        await until(lambda: server.stats().in_flight == 0)
        assert (await get("/reports/slow").result()).status == 200
        assert server.stats().shed == 1


async def test_a_tenant_has_its_own_places_over_all_its_tokens(tls):
    app, gate = waiting_app(tenant_inflight=2)
    async with app.serve(**tls.files) as server, asyncio.timeout(15), scope() as s:
        running = [
            s.start(tls.get(server.port, "/orders/slow", token=token)) for token in ("a1", "a2")
        ]
        await until(lambda: gate.waiting == 2)
        for token in ("a1", "a2"):
            refused = await tls.get(server.port, "/orders/fast", token=token)
            assert (refused.status, refused.error) == (429, "E_RATE_LIMIT")
        assert (await tls.get(server.port, "/orders/fast", token="b")).status == 200
        gate.open.set()
        assert [(await h.result()).status for h in running] == [200, 200]


async def test_a_tenant_has_a_rate(tls):
    app, _ = waiting_app(tenant_rate=0.1, tenant_burst=3)
    async with app.serve(**tls.files) as server:
        statuses = [
            (await tls.get(server.port, "/orders/fast", token=token)).status
            for token in ("a1", "a2", "a1", "a2", "b")
        ]
        assert statuses == [200, 200, 200, 429, 200]
        process = await tls.start(server.port, "/orders/fast", "-D", "-", "-o", "/dev/null", token="a1")
        head = (await process.communicate())[0].decode().lower()
        retry = int(head.split("retry-after: ")[1].split()[0])
        assert 5 <= retry <= 10
        # Requests without a caller have no tenant.
        assert (await tls.get(server.port, "/orders/health")).status == 200


async def test_essential_routes_work_when_the_server_is_full(tls):
    app, gate = waiting_app(max_inflight=16)
    async with app.serve(**tls.files) as server, asyncio.timeout(20), scope() as s:
        # One of 16 places is kept for essential routes.
        running = [s.start(tls.get(server.port, "/orders/slow", token="a1")) for _ in range(15)]
        await until(lambda: gate.waiting == 15)
        refused = await tls.get(server.port, "/orders/fast", token="a1")
        assert (refused.status, refused.error) == (503, "E_OVERLOAD")
        assert (await tls.get(server.port, "/orders/health")).body == '"ok"'
        gate.open.set()
        assert {(await h.result()).status for h in running} == {200}


async def test_calls_that_waited_too_long_are_not_started(tls):
    ran = []
    clients = []

    @unit
    class Orders:
        @query(public=True)
        def blocks(self) -> int:
            # They arrive while this handler holds up the loop.
            for path in ("/orders/late", "/orders/health"):
                command = tls.curl(server.port, path, "-w", "%{http_code}")
                clients.append(subprocess.Popen(command, stdout=subprocess.PIPE, text=True))
            time.sleep(0.8)
            return 1

        @query(public=True)
        def late(self) -> int:
            ran.append("late")
            return 1

        @query(public=True, essential=True)
        def health(self) -> int:
            ran.append("health")
            return 1

    app = App(Orders, limits=Limits(max_wait=0.2, slow_step=0))
    async with app.serve(**tls.files) as server, asyncio.timeout(15):
        assert (await tls.get(server.port, "/orders/blocks")).status == 200
        late, health = [(await asyncio.to_thread(c.communicate))[0] for c in clients]
    assert late.endswith("503") and "E_OVERLOAD" in late
    assert health == "1200"
    assert ran == ["health"]


async def test_new_work_is_refused_above_the_memory_budget(tls):
    app, _ = waiting_app(max_memory=1)
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/orders/fast", token="a1")).status == 503
        assert (await tls.get(server.port, "/orders/health")).status == 200
    app, _ = waiting_app(max_memory=1 << 40)
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/orders/fast", token="a1")).status == 200


def test_mistakes_in_limits():
    with pytest.raises(StartupError, match="max_inflight of Orders must be 1 or more"):

        @unit(max_inflight=0)
        class Orders: ...

    for wrong in ({"tenant_rate": 0}, {"tenant_burst": 0}, {"max_wait": -1}, {"tenant_inflight": 0}):
        with pytest.raises(ValueError, match=next(iter(wrong))):
            Limits(**wrong)


# Circuit breaker


async def fail(breaker):
    with pytest.raises(OSError):
        async with breaker.call():
            raise OSError("down")


async def test_a_breaker_opens_tries_again_and_closes():
    breaker = Breaker("payments", min_calls=4, pause="50ms")
    async with breaker.call():
        pass
    for _ in range(2):
        await fail(breaker)
    assert breaker.state == "closed", "3 calls are too few to judge"
    await fail(breaker)
    assert breaker.state == "open"
    made = False
    with pytest.raises(Unavailable, match="payments is not available") as refused:
        async with breaker.call():
            made = True
    assert not made and refused.value.status == 503

    await until(lambda: breaker.state == "trial")
    await fail(breaker)
    assert breaker.state == "open"
    began = time.monotonic()
    await until(lambda: breaker.state == "trial")
    assert time.monotonic() - began > 0.08, "the second pause is longer"

    async with breaker.call():
        # Only one call tries. The others do not wait for it.
        with pytest.raises(Unavailable):
            async with breaker.call():
                pytest.fail("a second trial")
    assert breaker.state == "closed"
    await fail(breaker)
    assert breaker.state == "closed", "old failures are forgotten"


async def test_a_breaker_counts_what_the_service_did():
    breaker = Breaker("stock", min_calls=1, timeout="20ms", failures=1)
    with pytest.raises(NotFound):
        async with breaker.call():
            raise NotFound("an answer, not a failure")
    with pytest.raises(TimeoutError):
        async with asyncio.timeout(0.005), breaker.call():
            await asyncio.sleep(60)
    assert breaker.state == "closed", "the caller gave up, not the service"

    breaker = Breaker("stock", min_calls=1, timeout="20ms")
    with pytest.raises(TimeoutError):
        async with breaker.call():
            await asyncio.sleep(60)
    assert breaker.state == "open"


async def test_a_cancelled_trial_lets_the_next_one_try():
    breaker = Breaker("stock", min_calls=1, pause="10ms")
    await fail(breaker)
    await until(lambda: breaker.state == "trial")
    with pytest.raises(TimeoutError):
        async with asyncio.timeout(0.005), breaker.call():
            await asyncio.sleep(60)
    async with breaker.call():
        pass
    assert breaker.state == "closed"


async def test_failures_outside_the_window_do_not_count():
    breaker = Breaker("stock", min_calls=3, window="60ms")
    await fail(breaker)
    await fail(breaker)
    await asyncio.sleep(0.07)
    await fail(breaker)
    assert breaker.state == "closed"


async def test_a_breaker_limits_calls_at_the_same_time():
    breaker = Breaker("stock", limit=1)
    async with breaker.call():
        with pytest.raises(Unavailable, match="too many calls to stock"):
            async with breaker.call():
                pytest.fail("no place")
    async with breaker.call():
        pass


def test_breaker_mistakes():
    for wrong in ({"failures": 0}, {"failures": 1.5}, {"limit": 0}, {"min_calls": 0}):
        with pytest.raises(ValueError):
            Breaker("x", **wrong)
