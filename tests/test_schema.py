"""Bodies and typed values, from the wire to a handler and back."""

import asyncio
import json
import logging
from dataclasses import InitVar, dataclass, field
from datetime import UTC, date, datetime, timedelta, timezone
from decimal import Decimal
from enum import Enum, IntEnum, StrEnum
from typing import Annotated, Literal
from uuid import UUID

import pytest

from vector2 import App, Caller, Invalid, MaxLen, MinLen, Range, StartupError, command, query, stream, unit
from vector2.core.graph import Graph
from vector2.core.plan import compile_units
from vector2.core.osfs import selector_loop_factory


class Color(StrEnum):
    RED = "red"
    BLUE = "blue"


class Level(IntEnum):
    LOW = 1
    HIGH = 2


type Price = Annotated[Decimal, "any other metadata is ignored"]


@dataclass(frozen=True, slots=True, kw_only=True)
class Line:
    product: Annotated[str, MinLen(1), MaxLen(20)]
    quantity: Annotated[int, Range(min=1)] = 1
    price: Price


@dataclass
class NewOrder:
    customer: str
    lines: Annotated[list[Line], MinLen(1), MaxLen(3)]
    due: date | None = None
    tags: list[str] = field(default_factory=lambda: ["new"])
    total: int = field(init=False, default=0)

    def __post_init__(self):
        if self.customer == "nobody":
            raise Invalid("nobody cannot order")
        if self.customer == "crash":
            raise RuntimeError("secret detail")
        self.total = sum(line.quantity for line in self.lines)


@dataclass
class Everything:
    flag: bool
    number: int
    ratio: float
    text: str
    day: date
    moment: datetime
    key: UUID
    money: Decimal
    color: Color
    level: Level
    size: Literal["s", "m"]
    matrix: list[list[int]]
    nothing: str | None


EVERYTHING = {
    "flag": True,
    "number": -(2**63),
    "ratio": 0.1,
    "text": 'é "x" \\ \n 😀',
    "day": "2024-02-29",
    "moment": "2026-12-20T10:00:00.123456+05:30",
    "key": "01234567-89ab-cdef-abcd-0123456789ab",
    "money": "100000000000000000000.10",
    "color": "blue",
    "level": 2,
    "size": "m",
    "matrix": [[1, 2], [], [3]],
    "nothing": None,
}


@unit
class Shop:
    def __init__(self):
        self.seen = []

    @command(path="/", public=True)
    async def create(self, new: NewOrder) -> NewOrder:
        self.seen.append(new)
        return new

    @command(public=True)
    def echo(self, every: Everything) -> Everything:
        self.seen.append(every)
        return every

    @command(method="PUT", path="/{key}", public=True)
    def replace(self, key: UUID, names: list[str], level: Level = Level.LOW) -> list[UUID | list[str] | Level]:
        return [key, names, level]

    @command(method="DELETE", path="/{key}", public=True)
    def remove(self, key: UUID) -> None:
        return None

    @query(public=True)
    def search(
        self,
        since: datetime,
        color: Color = Color.RED,
        strict: bool = False,
        ratio: Annotated[float, Range(0, 1)] = 0.5,
        day: date | None = None,
    ) -> None:
        self.seen.append((since, color, strict, ratio, day))
        return None


@pytest.fixture
def shop():
    return App(Shop)


def seen(app):
    call = app._operations[0].call
    return getattr(call, "__wrapped__", call).__self__.seen


def talk(app, tls, *requests):
    """Sends requests in order and returns the replies."""

    async def send(server, method, path, body=None, kind="application/json"):
        options = ["-X", method, "-w", "\n%{http_code}"]
        if body is not None:
            body = body if isinstance(body, str) else json.dumps(body)
            options += ["-H", f"content-type: {kind}", "--data-binary", body]
        process = await tls.start(server.port, path, *options)
        out, _ = await process.communicate()
        text, _, status = out.decode().rpartition("\n")
        return int(status), json.loads(text) if text else None

    async def main():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            return [await send(server, *request) for request in requests]

    return asyncio.run(main(), loop_factory=selector_loop_factory())


def fields(reply):
    status, body = reply
    assert (status, body["error"]["code"]) == (400, "E_VALIDATION"), reply
    return {f"{f['in']} {f['field']}".strip(): f["message"] for f in body["error"]["fields"]}


def test_every_type_survives_the_round_trip(shop, tls):
    ((status, body),) = talk(shop, tls, ("POST", "/shop/echo", EVERYTHING))
    assert (status, body) == (200, EVERYTHING)
    (every,) = seen(shop)
    assert every == Everything(
        flag=True,
        number=-(2**63),
        ratio=0.1,
        text=EVERYTHING["text"],
        day=date(2024, 2, 29),
        moment=datetime(
            2026, 12, 20, 10, 0, 0, 123456, timezone(timedelta(hours=5, minutes=30))
        ),
        key=UUID(EVERYTHING["key"]),
        money=Decimal("100000000000000000000.10"),
        color=Color.BLUE,
        level=Level.HIGH,
        size="m",
        matrix=[[1, 2], [], [3]],
        nothing=None,
    )
    assert type(every.color) is Color and type(every.level) is Level and type(every.flag) is bool


def test_a_class_applies_its_own_defaults(shop, tls):
    line = {"product": "tea", "price": "2.50"}
    order = {"customer": "Ana", "lines": [line, line | {"quantity": 4}]}
    first, second = talk(shop, tls, ("POST", "/shop", order), ("POST", "/shop", order))
    assert first[0] == 200
    assert first[1]["total"] == 5
    assert first[1]["tags"] == ["new"]
    assert first[1]["due"] is None
    one, two = seen(shop)
    assert one.tags is not two.tags, "each request gets its own default list"
    assert isinstance(one.lines[0], Line)


def test_bad_bodies_name_every_field(shop, tls):
    bad, broken, empty, plain, nobody = talk(
        shop,
        tls,
        (
            "POST",
            "/shop",
            {
                "customer": None,
                "lines": [{"product": "", "price": 2.5, "quantity": 0}, {"colour": 1}],
                "due": "2026-02-30",
                "total": 5,
            },
        ),
        ("POST", "/shop", '{"customer":'),
        ("POST", "/shop"),
        ("POST", "/shop", "{}", "text/plain"),
        ("POST", "/shop", {"customer": "nobody", "lines": [{"product": "a", "price": "1"}]}),
    )
    assert fields(bad) == {
        "body customer": "must not be null",
        "body lines[0].product": "must have at least 1 characters",
        "body lines[0].price": 'must be a decimal number in quotes, like "12.50"',
        "body lines[0].quantity": "must be at least 1",
        "body lines[1].colour": "is not a known field",
        "body lines[1].product": "is required",
        "body lines[1].price": "is required",
        "body due": "must be a date like 2026-12-20",
        "body total": "is not a known field",
    }
    assert fields(broken) == {"body": "is not valid JSON (line 1, column 12)"}
    # curl sends neither a body nor a content type.
    assert (empty[0], empty[1]["error"]["code"]) == (415, "E_MEDIA_TYPE")
    assert (plain[0], plain[1]["error"]["code"]) == (415, "E_MEDIA_TYPE")
    assert nobody == (
        400,
        {"error": {"code": "E_VALIDATION", "message": "nobody cannot order"}},
    )
    assert seen(shop) == [], "no handler ran"


def test_a_crash_while_building_is_hidden(shop, tls, caplog):
    body = {"customer": "crash", "lines": [{"product": "a", "price": "1"}]}
    with caplog.at_level(logging.ERROR, "vector2"):
        ((status, reply),) = talk(shop, tls, ("POST", "/shop", body))
    assert (status, reply["error"]["code"]) == (500, "E_INTERNAL")
    assert "secret" not in json.dumps(reply)
    assert "secret detail" in caplog.text


def test_methods_paths_and_queries(shop, tls):
    key = EVERYTHING["key"]
    replies = talk(
        shop,
        tls,
        ("PUT", f"/shop/{key}?level=2", ["a", "b"]),
        ("PUT", f"/shop/{key}", []),
        ("DELETE", f"/shop/{key}"),
        ("DELETE", f"/shop/{key}", "{}"),
        ("DELETE", "/shop/7"),
        ("PATCH", f"/shop/{key}", "{}"),
        ("GET", "/shop/search?since=2026-12-20T10:00:00%2B01:00&strict=true&color=blue&ratio=1&day=2026-01-02"),
        ("GET", "/shop/search?since=2026-12-20T10:00:00Z"),
        ("GET", "/shop/search?strict=yes&color=green&ratio=1.1&day=x&size=1&day=y"),
    )
    assert replies[0] == (200, [key, ["a", "b"], 2])
    assert replies[1] == (200, [key, [], 1])
    assert replies[2] == (200, None)
    assert (replies[3][0], replies[3][1]["error"]["code"]) == (400, "E_VALIDATION")
    assert fields(replies[4]) == {"path key": "must be a UUID"}
    assert replies[5] == (
        405,
        {"error": {"code": "E_METHOD", "message": "this path does not support the method"}},
    )
    hour = timezone(timedelta(hours=1))
    assert seen(shop) == [
        (datetime(2026, 12, 20, 10, tzinfo=hour), Color.BLUE, True, 1.0, date(2026, 1, 2)),
        (datetime(2026, 12, 20, 10, tzinfo=UTC), Color.RED, False, 0.5, None),
    ]
    assert fields(replies[8]) == {
        "query strict": "must be true or false",
        "query color": "must be one of: red, blue",
        "query ratio": "must be at most 1",
        "query day": "is given twice",
        "query size": "is not a known parameter",
        "query since": "is required",
    }


def test_a_plus_in_a_query_is_a_space(shop, tls):
    replies = talk(
        shop,
        tls,
        ("GET", "/shop/search?since=2026-12-20T10:00:00+01:00"),
        ("GET", "/shop/search?since=2026-12-20T10:00:00%2B01:00&color=+blue"),
    )
    assert "query since" in fields(replies[0])
    assert "query color" in fields(replies[1])
    assert seen(shop) == []


@dataclass
class Words:
    short: Annotated[str, MaxLen(3)]
    two: Annotated[str, MinLen(2)]
    free: str


@unit
class Text:
    @command(path="/", public=True)
    def put(self, words: Words) -> None:
        return None


def test_text_limits_count_characters_and_the_default_is_stated(tls):
    replies = talk(
        App(Text),
        tls,
        ("POST", "/text", {"short": "\u00e9\u00e8\u00e0", "two": "\u00e9\u00e0", "free": "x"}),
        ("POST", "/text", {"short": "\u00e9\u00e8\u00e0x", "two": "\u00e9", "free": "x"}),
        ("POST", "/text", {"short": "a", "two": "\u00e9\u00e0", "free": "x" * 4097}),
    )
    assert replies[0][0] == 200, replies[0]
    assert fields(replies[1]) == {
        "body short": "must have at most 3 characters",
        "body two": "must have at least 2 characters",
    }
    assert fields(replies[2]) == {"body free": "must have at most 4096 characters"}


def test_a_text_limit_above_the_ceiling_is_refused_at_startup():
    @unit
    class Long:
        @command(public=True)
        def put(self, text: Annotated[str, MaxLen(262145)]) -> None:
            return None

    with pytest.raises(StartupError, match="262144 characters"):
        App(Long)


def test_results_that_json_cannot_hold(tls, caplog):
    values = {
        "naive": datetime(2026, 1, 1),
        "infinite": Decimal("Infinity"),
        "set": {1, 2},
    }

    @unit(path="/")
    class Results:
        @query(public=True)
        def get(self, name: str) -> datetime | Decimal | set[int]:
            return values[name]

        @query(public=True)
        def exponent(self) -> list[Decimal]:
            return [Decimal("1E+3"), Decimal("1E-7")]

    with caplog.at_level(logging.ERROR, "vector2"):
        *bad, good = talk(
            App(Results), tls, *(("GET", f"/get?name={n}") for n in values), ("GET", "/exponent")
        )
    assert [status for status, _ in bad] == [500] * 3
    assert "datetime.now(UTC)" in caplog.text
    assert good == (200, ["1000", "0.0000001"])


def test_mistakes_in_types_are_found_at_startup():
    def broken(match, hint, *, method=command):
        def handler(self, x): ...

        handler.__annotations__ = {"x": hint, "return": None}
        cls = unit(type("U", (), {"f": method(handler)}))
        with pytest.raises(StartupError, match=match):
            compile_units(Graph([cls], []))

    @dataclass
    class Tree:
        children: "list[Tree]"

    Tree.__annotations__ = {"children": list[Tree]}

    @dataclass
    class Hidden:
        a: int
        b: InitVar[int]

    @dataclass
    class Inner:
        bad: set[int]

    @dataclass
    class Outer:
        inner: list[Inner]

    class Mixed(Enum):
        A = 1
        B = "b"

    class Empty(Enum):
        pass

    broken("Tree contains itself", Tree)
    broken("'b' is not a field", Hidden)
    broken(r"Inner.bad: set\[int\] is not supported yet", Outer)
    broken("all str or all int", Mixed)
    broken("all str or all int", Empty)
    broken(r"is a union", int | str)
    broken("must be a|is not supported", list)
    broken("Range does not apply to str", Annotated[str, Range(1, 2)])
    broken("MaxLen does not apply to int", Annotated[int, MaxLen(2)])
    broken("no value can be between 5 and 1", Annotated[int, Range(5, 1)])
    broken("no value can be between", Annotated[int, Range(max=2**63)])
    broken("more than one Range", Annotated[int, Range(1), Range(2)])
    broken("a stream has none", list[int], method=stream)
    broken("always required", list[int] | None)
    broken("Add `= None`", int | None)

    @unit
    class Two:
        @command
        def f(self, a: list[int], b: list[int]) -> None: ...

    with pytest.raises(StartupError, match="only one body"):
        compile_units(Graph([Two], []))

    @unit
    class Default:
        @command
        def f(self, a: int = None) -> None: ...

    with pytest.raises(StartupError, match="breaks the parameter's own rules"):
        compile_units(Graph([Default], []))

    with pytest.raises(ValueError, match="not 'GET'"):
        command(method="GET")


def test_commands_are_closed_by_default(tls):
    @unit(path="/")
    class Closed:
        @command(path="/")
        def create(self, caller: Caller, n: list[int]) -> str:
            return caller.tenant

    with pytest.raises(StartupError, match="Closed.create needs a known caller"):
        App(Closed)
    app = App(Closed, tokens={"t": Caller("blue")})
    ((status, body),) = talk(app, tls, ("POST", "/", "not json"))
    assert (status, body["error"]["code"]) == (401, "E_UNAUTHORIZED")
