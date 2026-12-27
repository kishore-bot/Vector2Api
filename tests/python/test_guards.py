"""`@guard` and `@around`: who may pass, in which order they run, and what the
app refuses at the start."""

from collections.abc import AsyncIterator
from typing import Protocol

import pytest

from vector2 import (
    App, Call, Caller, Conflict, Feature, Inject, StartupError, around, contract, guard, provider, query,
    service, unit,
)
from conftest import TCP

seen: list[str] = []


def step(name: str):
    @around
    class Step:
        async def around(self, call: Call) -> AsyncIterator[None]:
            seen.append(f"{name} in")
            yield
            seen.append(f"{name} out")

    return Step


Outer, Middle, Inner = step("app"), step("feature"), step("unit")


@guard
class Open:
    def allow(self, call: Call) -> bool:
        seen.append(f"guard {call.handler} {call.method} {call.path}")
        return True


@guard
class Shut:
    async def allow(self, call: Call) -> bool:
        return call.caller is not None and call.caller.user_id == "boss"


@guard
class Broken:
    def allow(self, call: Call) -> bool:
        raise KeyError("oops")


@guard
class Says:
    def allow(self, call: Call) -> bool:
        raise Conflict("come back later")


class Made:
    pass


@provider(scope="request")
def made() -> Made:
    seen.append("provider")
    return Made()


@unit(guards=(Open,), around=(Inner,))
class Pages:
    @query(public=True)
    def read(self, value: Inject[Made]) -> str:
        seen.append("handler")
        return "read"


async def test_the_order_is_guard_providers_then_app_feature_unit(serving):
    seen.clear()
    feature = Feature(Pages, name="web", around=(Middle,))
    app = App(feature, around=(Outer,), provide=[made], config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/pages/read")).status == 200
    assert seen == [
        "guard Pages.read GET /pages/read", "provider", "app in", "feature in", "unit in", "handler",
        "unit out", "feature out", "app out",
    ]


@unit(guards=(Shut,))
class Vault:
    @query
    def open(self) -> str:
        return "gold"


TOKENS = {"boss": Caller("t", "boss"), "other": Caller("t", "other")}


async def test_only_true_passes(serving):
    async with serving(App(Vault, tokens=TOKENS, config=TCP)) as (client, _):
        assert (await client.call("GET", "/vault/open", headers=client.bearer("boss"))).status == 200
        refused = await client.call("GET", "/vault/open", headers=client.bearer("other"))
        assert (refused.status, refused.error) == (403, "E_FORBIDDEN")
        assert (await client.call("GET", "/vault/open")).status == 401


@unit
class Door:
    @query(public=True)
    def knock(self) -> str:
        return "in"


@pytest.mark.parametrize("wall, status", [(Broken, 403), (Says, 409)])
async def test_an_unknown_error_is_a_no_and_a_known_one_is_told(serving, wall, status):
    async with serving(App(Door, guards=(wall,), config=TCP)) as (client, _):
        assert (await client.call("GET", "/door/knock")).status == status


@around
class Quiet:
    async def around(self, call: Call) -> AsyncIterator[None]:
        try:
            yield
        except Conflict:
            pass


@unit(around=(Quiet,))
class Failing:
    @query(public=True)
    def fail(self) -> str:
        raise Conflict("no")


async def test_an_around_cannot_swallow_an_error(serving):
    async with serving(App(Failing, config=TCP)) as (client, _):
        assert (await client.call("GET", "/failing/fail")).status == 409


@pytest.mark.parametrize(
    "options, text",
    [
        ({"guards": (Made,)}, "not a class marked @guard"),
        ({"around": (Open,)}, "not a class marked @around"),
        ({"guards": Open}, "takes a tuple"),
    ],
)
def test_a_wrong_list_stops_the_app(options, text):
    with pytest.raises(StartupError, match=text):
        App(Door, config=TCP, **options)


def test_a_guard_needs_allow():
    @guard
    class Empty:
        pass

    with pytest.raises(StartupError, match="async def allow"):
        App(Door, guards=(Empty,), config=TCP)


def test_a_feature_with_a_guard_cannot_give_a_contract():
    # Inside the test: the other features here are of this module too.
    @contract
    class Prices(Protocol):
        @query
        async def price(self) -> int: ...

    @service
    class PriceService(Prices):
        async def price(self) -> int:
            return 1

    feature = Feature(Door, PriceService, name="shop", guards=(Open,))
    with pytest.raises(StartupError, match="would pass them by"):
        App(feature, config=TCP)
