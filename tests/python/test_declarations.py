"""Handler declarations: every mistake is found when the app is made, and the
message says what to change. A correct declaration gives the right routes."""

import builtins
from dataclasses import dataclass
from typing import AsyncIterator, Protocol

import pytest

from vector2.errors import VectorError
from vector2 import App, provider, Inject, Rate, StartupError, command, on_start, query, stream, unit
from conftest import TCP


@dataclass
class Item:
    name: str


@unit
class Orders:
    @query(public=True)
    def recent(self) -> list[Item]:
        return []

    @query(public=True, path="/{number}")
    def one(self, number: int) -> Item:
        return Item("x")

    @command(public=True)
    def place(self, item: Item) -> Item:
        return item

    @command(method="DELETE", public=True, path="/{number}")
    def drop(self, number: int) -> None:
        return None

    @stream(public=True)
    async def watch(self) -> AsyncIterator[Item]:
        yield Item("a")


@unit
class OrderLines:
    @query(path="/", public=True)
    def own(self) -> Item:
        return Item("own")


def test_routes_follow_the_names_of_units_and_methods():
    app = App(Orders, OrderLines, config=TCP)
    routes = sorted(app.routes())
    assert ("GET", "/orders/recent", "Orders.recent") in routes
    assert ("GET", "/orders/{number}", "Orders.one") in routes
    assert ("POST", "/orders/place", "Orders.place") in routes
    assert ("DELETE", "/orders/{number}", "Orders.drop") in routes
    assert ("GET", "/orders/watch", "Orders.watch") in routes
    assert ("GET", "/order-lines", "OrderLines.own") in routes


def _refused(unit_class, match):
    with pytest.raises(StartupError, match=match):
        App(unit_class, config=TCP)


def test_handler_without_return_type_is_refused():
    @unit
    class NoReturn:
        @query(public=True)
        def value(self):
            return 1

    _refused(NoReturn, "needs a return type")


def test_handler_returning_a_plain_dict_is_refused():
    @unit
    class Plain:
        @query(public=True)
        def value(self) -> dict:
            return {}

    _refused(Plain, "Return a dataclass")


class _Plain:
    secret = "x"


class _Shown(Protocol):
    name: str


@dataclass
class _Holds:
    one: _Plain


@pytest.mark.parametrize("returned", [_Plain, _Shown, list[_Plain], _Holds, Item | _Plain, VectorError, Item | VectorError])
def test_a_return_type_that_is_no_dataclass_is_refused(returned):
    @unit
    class Plain:
        @query(public=True)
        def value(self):
            return None

    Plain.value.__annotations__["return"] = returned
    _refused(Plain, "Return a dataclass")


@pytest.mark.skipif(not hasattr(builtins, "sentinel"), reason="Python 3.15 has sentinel()")
def test_a_sentinel_in_the_type_of_an_answer_field_is_refused():
    missing = builtins.sentinel("MISSING")

    @dataclass
    class Out:
        v: int | missing = missing

    @unit
    class Times:
        @query(public=True)
        def value(self) -> Out:
            return Out()

    _refused(Times, "sentinel")


def test_unsupported_parameter_type_is_named():
    @unit
    class Bad:
        @query(public=True)
        def value(self, tags: complex) -> Item:
            return Item("x")

    _refused(Bad, "not supported yet")


def test_two_body_parameters_are_refused():
    @unit
    class TwoBodies:
        @command(public=True)
        def place(self, first: Item, second: Item) -> Item:
            return first

    _refused(TwoBodies, "only one body")


def test_body_with_a_default_is_refused():
    @unit
    class DefaultBody:
        @command(public=True)
        def place(self, item: Item = None) -> Item:  # type: ignore[assignment]
            return Item("x")

    _refused(DefaultBody, "always required")


def test_path_parameter_with_a_default_is_refused():
    @unit
    class DefaultPath:
        @query(public=True, path="/{number}")
        def one(self, number: int = 3) -> Item:
            return Item("x")

    _refused(DefaultPath, "cannot have a default")


def test_path_placeholder_without_a_parameter_is_refused():
    @unit
    class MissingParameter:
        @query(public=True, path="/{number}")
        def one(self) -> Item:
            return Item("x")

    _refused(MissingParameter, "no such parameter")


def test_path_without_leading_slash_is_refused():
    @unit
    class NoSlash:
        @query(public=True, path="items")
        def one(self) -> Item:
            return Item("x")

    _refused(NoSlash, "must start with /")


def test_command_has_no_etag_argument():
    with pytest.raises(TypeError):
        command(etag=True)  # type: ignore[call-arg]


def test_handler_that_yields_must_be_a_stream():
    @unit
    class YieldsWithoutStream:
        @query(public=True)
        async def values(self) -> Item:
            yield Item("x")  # type: ignore[misc]

    _refused(YieldsWithoutStream, "Use @stream")


def test_stream_must_be_an_async_generator():
    @unit
    class PlainStream:
        @stream(public=True)
        def values(self):
            return [Item("x")]

    _refused(PlainStream, "async def")


def test_start_hook_must_be_async():
    @unit
    class SyncHook:
        @on_start
        def up(self):
            return None

    _refused(SyncHook, "is an `async def` method")


def test_hook_timeout_out_of_range_is_refused():
    @unit
    class BadTimeout:
        @on_start(timeout=-1)
        async def up(self):
            return None

    _refused(BadTimeout, "timeout is a number of seconds")


def test_inject_of_a_missing_type_is_refused():
    class Missing:
        pass

    @unit
    class NeedsMissing:
        @query(public=True)
        def value(self, part: Inject[Missing]) -> Item:
            return Item("x")

    _refused(NeedsMissing, "nothing provides it")


def test_rate_must_be_a_rate():
    @unit
    class ZeroRate:
        @query(public=True, rate=Rate(0))
        def value(self) -> Item:
            return Item("x")

    _refused(ZeroRate, "rate needs a Rate")


def test_max_inflight_below_one_is_refused():
    @unit(max_inflight=0)
    class NoRoom:
        @query(public=True)
        def value(self) -> Item:
            return Item("x")

    _refused(NoRoom, "max_inflight of NoRoom must be 1 or more")


def test_private_route_without_tokens_is_refused():
    @unit
    class Closed:
        @query
        def value(self) -> Item:
            return Item("x")

    with pytest.raises(StartupError, match="needs a known caller"):
        App(Closed, config=TCP)


@pytest.mark.parametrize("name", ["command", "query", "stream", "session", "unit"])
def test_a_path_as_the_first_word_says_to_write_path(name):
    import vector2

    with pytest.raises(StartupError) as refused:
        getattr(vector2, name)("/cart/{item}")
    assert f"test_declarations.py:" in str(refused.value)
    assert f"Write @{name}(path='/cart/{{item}}')" in str(refused.value)


def test_a_path_as_the_method_of_raw_says_to_write_the_method():
    from vector2 import raw

    with pytest.raises(StartupError) as refused:
        @raw("/cart/{item}")
        async def cart(self) -> None: ...

    assert "test_declarations.py:" in str(refused.value)
    assert 'Write @raw("POST", "/cart/{item}")' in str(refused.value)


async def test_a_client_cannot_send_what_an_alias_of_inject_gives(serving):
    @dataclass
    class Cart:
        owner: str = "server"

    @provider
    def make() -> Cart:
        return Cart()

    type Given = Inject[Cart]

    @unit
    class Shop:
        @command(public=True)
        def own(self, cart: Given) -> str:
            return cart.owner

    async with serving(App(Shop, provide=[make], config=TCP)) as (client, _):
        reply = await client.call("POST", "/shop/own", {"owner": "client"})
        assert "client" not in reply.text, reply.text
        assert (await client.call("POST", "/shop/own")).json == "server"
