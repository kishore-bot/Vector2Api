"""`type A = ...` in front of a parameter changes nothing about what it is: an
injected class, a Caller or a contract never comes from the request. And two
things that one client could do to the others: change a shared default, or send
a set that is made to be slow."""

from collections.abc import Iterable
from dataclasses import dataclass
from decimal import Decimal
from typing import Annotated
from uuid import UUID

import pytest

from conftest import TCP
from vector2 import App, Caller, Inject, MaxLen, Query, command, query, service, unit
from vector2.errors import StartupError


@service
class Cart:
    owner: str = "the shop"


type C = Cart
type Twice = C
type Marked = Annotated[C, "a note"]
type Given = Inject[Cart]
type Who = Caller


@pytest.mark.parametrize("hint", [C, Twice, Marked, Annotated[Twice, "a note"], list[C]])
def test_an_alias_of_a_provided_class_is_no_body(hint):
    @unit
    class Shop:
        @command(public=True)
        def buy(self, cart: hint) -> str:
            return cart.owner

    with pytest.raises(StartupError, match="provides"):
        App(Cart, Shop).openapi()


@unit
class Orders:
    @query(public=True)
    def owner(self, cart: Given) -> str:
        return cart.owner

    @query
    def me(self, who: Who) -> str:
        return who.user_id

    @query(public=True)
    def tags(self, tags: Annotated[set[str], Query()] = {"new"}) -> int:  # noqa: B006
        tags.add(f"more-{len(tags)}")
        return len(tags)


@dataclass
class Ids:
    ids: Annotated[set[UUID], MaxLen(20_000)]
    sums: Annotated[set[Decimal], MaxLen(20_000)]


@unit
class Sets:
    @command(public=True)
    def many(self, body: Ids) -> int:
        return len(body.ids) + len(body.sums)


async def test_an_alias_is_injected_and_a_default_belongs_to_one_request(serving):
    async with serving(App(Cart, Orders, config=TCP, tokens={"t": Caller("one", "ann", ())})) as (client, _):
        assert (await client.call("GET", "/orders/owner")).json == "the shop"
        assert (await client.call("GET", "/orders/me", headers=client.bearer("t"))).json == "ann"
        for _ in range(3):
            assert (await client.call("GET", "/orders/tags")).json == 2


def crafted(count: int) -> Iterable[str]:
    """UUIDs of version 4 with one hash (python/cpython#164719)."""
    prime = 2**61 - 1
    for high in range(1, count + 1):
        base = (high << 80) | (4 << 76) | (1 << 63)
        yield str(UUID(int=base + (-base) % prime))


async def test_a_set_that_is_made_to_be_slow_is_refused(serving):
    async with serving(App(Sets, config=TCP)) as (client, _):
        same = list(crafted(4_000))
        assert len({hash(UUID(one)) for one in same}) == 1
        plain = {"ids": [str(UUID(int=n)) for n in range(4_000)], "sums": [f"{n}.25" for n in range(4_000)]}
        assert (await client.call("POST", "/sets/many", plain)).json == 8_000
        for body in ({**plain, "ids": same}, {**plain, "sums": [str(n * (2**61 - 1)) for n in range(1, 4_000)]}):
            reply = await client.call("POST", "/sets/many", body)
            assert reply.status == 422 and "crowded" in reply.text, reply.text[:300]
        # Some that share a hash by chance are no attack.
        assert (await client.call("POST", "/sets/many", {"ids": same[:10], "sums": []})).json == 10
