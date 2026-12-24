"""Providers: what units and handlers get, how long it lives, and which mistakes
stop the app before it serves."""

import asyncio
import gc
import logging
from abc import ABC
from collections.abc import AsyncIterator, Iterator
from dataclasses import dataclass, field
from typing import Protocol

import pytest

from vector2 import (
    App,
    Caller,
    Forbidden,
    Inject,
    StartupError,
    command,
    provider,
    query,
    unit,
)

TOKENS = {"blue": Caller("blue"), "red": Caller("red")}


class Db:
    def __init__(self, name="db"):
        self.name = name
        self.open = True


class Mail:
    db: Db


def broken(match, *units, provide=()):
    with pytest.raises(StartupError, match=match):
        App(*units, provide=provide, tokens=TOKENS)


@unit
class Ping:
    db: Db

    @query(public=True)
    def get(self) -> str:
        return self.db.name


# Objects for the whole app


async def test_resources_open_in_order_and_close_in_reverse(tls):
    events = []

    class Settings:
        name = "shop"

    async def database(settings: Settings) -> AsyncIterator[Db]:
        events.append("open database")
        yield Db(settings.name)
        events.append("close database")

    def mailer(db: Db) -> Iterator[Mail]:
        events.append(f"open mail on {db.name}")
        mail = Mail()
        mail.db = db
        yield mail
        events.append(f"close mail, database open: {events.count('close database') == 0}")

    @unit
    class Orders:
        mail: Mail

        @query(public=True)
        def get(self) -> str:
            return self.mail.db.name

    # The order of `provide` does not matter.
    app = App(Orders, Ping, provide=[mailer, database, Settings])
    assert events == [], "nothing starts before the app serves"
    for _ in range(2):
        async with app.serve(**tls.files) as server:
            assert events == ["open database", "open mail on shop"]
            assert (await tls.get(server.port, "/orders/get")).body == '"shop"'
            assert (await tls.get(server.port, "/ping/get")).body == '"shop"'
        assert events[2:] == ["close mail, database open: True", "close database"]
        events.clear()


async def test_a_failed_start_closes_what_was_open_and_says_where(tls):
    events = []

    async def database() -> AsyncIterator[Db]:
        try:
            yield Db()
        finally:
            events.append("closed")

    async def mailer(db: Db) -> Mail:
        raise ConnectionError("mail server is down")

    @unit
    class Orders:
        mail: Mail

    app = App(Orders, provide=[database, mailer])
    with pytest.raises(ConnectionError) as failure:
        async with app.serve(**tls.files):
            pytest.fail("must not serve")
    assert failure.value.__notes__ == ["while starting mailer, used by Orders.mail"]
    assert events == ["closed"]


async def test_an_app_runs_once_at_a_time(tls):
    app = App(Ping, provide=[Db])
    async with app.serve(**tls.files):
        with pytest.raises(StartupError, match="already running"):
            async with app.serve(**tls.files):
                pytest.fail("must not serve")


async def test_a_provider_must_give_what_it_says(tls):
    def database() -> Db:
        return None

    with pytest.raises(TypeError, match="database gave NoneType, not Db"):
        async with App(Ping, provide=[database]).serve(**tls.files):
            pytest.fail("must not serve")


def test_classes_are_wired_like_units_and_shared():
    class Base(ABC):
        pass

    class Real(Base):
        db: Db
        retries: int = 3

    @dataclass
    class Cache:
        entries: dict[str, str] = field(default_factory=dict)
        size: int = 5

    class Slotted:
        __slots__ = ("db",)
        db: Db

    seen = []

    @unit
    class Orders:
        base: Base
        cache: Cache
        slotted: Slotted
        db: Db

        @query(public=True)
        def get(self) -> None:
            seen.append(self)

    app = App(Orders, provide=[Real, Cache, Slotted, Db])
    app._operations[0].call()
    (orders,) = seen
    assert type(orders.base) is Real
    assert orders.base.db is orders.slotted.db is orders.db
    assert orders.base.retries == 3
    assert orders.cache == Cache()


# Objects for one request


@dataclass
class Cart:
    owner: str
    lines: list[str] = field(default_factory=list)


async def test_requests_never_share_what_is_made_for_one(tls):
    @provider(scope="request")
    def new_cart(caller: Caller) -> Cart:
        return Cart(caller.tenant)

    @provider(scope="request")
    class Audit:
        cart: Cart
        db: Db

    @unit
    class Orders:
        @query
        def plain(self, n: int, cart: Inject[Cart], audit: Inject[Audit]) -> list[str]:
            cart.lines.append(str(n))
            return [audit.cart.owner, *audit.cart.lines, audit.db.name]

        @query
        async def waiting(self, cart: Inject[Cart], caller: Caller, n: int) -> list[str]:
            cart.lines.append(str(n))
            await asyncio.sleep(0.001)
            return [caller.tenant, cart.owner, *cart.lines]

    app = App(Orders, provide=[new_cart, Audit, Db], tokens=TOKENS)
    by_name = {o.name: o for o in app._operations}
    assert not by_name["Orders.plain"].is_async, "no task when nothing waits"
    async with app.serve(**tls.files) as server:

        async def one(n):
            tenant = ("blue", "red")[n % 2]
            plain = await tls.get(server.port, f"/orders/plain?n={n}", token=tenant)
            assert plain.json == [tenant, str(n), "db"]
            waiting = await tls.get(server.port, f"/orders/waiting?n={n}", token=tenant)
            assert waiting.json == [tenant, tenant, str(n)]

        await asyncio.gather(*(one(n) for n in range(40)))


async def test_request_resources_close_and_see_the_error(tls, caplog):
    events = []

    @provider(scope="request")
    async def session() -> AsyncIterator[Db]:
        try:
            yield Db()
        except ValueError as e:
            events.append(f"rolled back: {e}")
            raise
        else:
            events.append("committed")
        finally:
            events.append("closed")

    @unit
    class Orders:
        @command(public=True)
        def save(self, db: Inject[Db], fail: bool = False) -> bool:
            if fail:
                raise ValueError("secret detail")
            return db.open

    async with App(Orders, provide=[session]).serve(**tls.files) as server:
        post = ("-X", "POST", "-w", "\n%{http_code}")

        async def call(path):
            process = await tls.start(server.port, path, *post)
            return (await process.communicate())[0].decode()

        assert await call("/orders/save") == "true\n200"
        assert events == ["committed", "closed"]
        events.clear()
        with caplog.at_level(logging.CRITICAL, "vector2"):
            failed = await call("/orders/save?fail=true")
        assert failed.endswith("\n500") and "secret" not in failed
        assert events == ["rolled back: secret detail", "closed"]


async def test_a_request_resource_closes_when_the_client_leaves(tls):
    started, closed = asyncio.Event(), asyncio.Event()

    @provider(scope="request")
    async def session() -> AsyncIterator[Db]:
        try:
            yield Db()
        finally:
            closed.set()

    @unit
    class Orders:
        @query(public=True)
        async def slow(self, db: Inject[Db]) -> None:
            started.set()
            await asyncio.sleep(60)

    async with App(Orders, provide=[session]).serve(**tls.files) as server:
        async with asyncio.timeout(10):
            process = await tls.start(server.port, "/orders/slow", "--max-time", "1")
            await started.wait()
            await process.wait()
            await closed.wait()


async def test_a_provider_can_refuse_a_request(tls):
    class Admin:
        pass

    @provider(scope="request")
    def admin(caller: Caller) -> Admin:
        if caller.tenant != "blue":
            raise Forbidden("admins only")
        return Admin()

    ran = []

    @unit
    class Orders:
        @query
        def all(self, admin: Inject[Admin]) -> int:
            ran.append(1)
            return len(ran)

    async with App(Orders, provide=[admin], tokens=TOKENS).serve(**tls.files) as server:
        refused = await tls.get(server.port, "/orders/all", token="red")
        assert (refused.status, refused.error, ran) == (403, "E_FORBIDDEN", [])
        assert (await tls.get(server.port, "/orders/all", token="blue")).body == "1"
        assert (await tls.get(server.port, "/orders/all")).status == 401


async def test_a_provider_cannot_hide_an_error(tls, caplog):
    @provider(scope="request")
    async def session() -> AsyncIterator[Db]:
        try:
            yield Db()
        except ValueError:
            pass

    @unit
    class Orders:
        @query(public=True)
        def get(self, db: Inject[Db]) -> int:
            raise ValueError

    async with App(Orders, provide=[session]).serve(**tls.files) as server:
        assert (await tls.get(server.port, "/orders/get")).status == 500
    assert "a provider of Orders.get swallowed an error" in caplog.text


async def test_request_objects_are_freed(tls):
    import weakref

    alive = weakref.WeakSet()

    @provider(scope="request")
    def session() -> Db:
        db = Db()
        alive.add(db)
        return db

    @unit
    class Orders:
        @query(public=True)
        def get(self, db: Inject[Db]) -> int:
            return len(alive)

    async with App(Orders, provide=[session]).serve(**tls.files) as server:
        for _ in range(5):
            assert (await tls.get(server.port, "/orders/get")).status == 200
        gc.collect()
        assert len(alive) == 0


# Mistakes


def test_missing_and_duplicate_providers():
    broken(r"Ping.db needs Db, but nothing provides it", Ping)

    def mailer(db: Db) -> Mail: ...

    broken(r"mailer.db needs Db, but nothing provides it", provide=[mailer])

    def database() -> Db: ...

    broken("Db is provided more than once: by Db and database", Ping, provide=[Db(), database])

    class Replica(Db):
        pass

    broken("Ping.db needs Db, but there is more than one: Db, Replica", Ping, provide=[Db, Replica])


def test_wrong_scope():
    @provider(scope="request")
    def session() -> Db: ...

    broken("Ping.db needs Db, which exists only during one request", Ping, provide=[session])

    def mailer(caller: Caller) -> Mail: ...

    broken("mailer.caller needs Caller, which exists only during", provide=[mailer])

    @unit
    class Keeps:
        caller: Caller

    broken("Keeps.caller needs Caller, which exists only during one request", Keeps)
    with pytest.raises(ValueError, match="not 'session'"):
        provider(scope="session")


def test_cycles_show_the_path():
    class First:
        pass

    class Second:
        first: First

    def first(second: Second) -> First: ...

    broken("in a circle: first -> Second -> first", provide=[first, Second])


def test_a_client_can_never_send_what_a_provider_gives():
    @dataclass
    class User:
        admin: bool

    @provider(scope="request")
    def user(caller: Caller) -> User: ...

    @unit
    class Orders:
        @command
        def create(self, user: User) -> None: ...

    broken(r"Orders.create\(user\) is a User, which user provides. Write user: Inject\[User\]",
           Orders, provide=[user])

    @unit
    class Forgot:
        @command
        def create(self, user: Inject[User]) -> None: ...

    broken(r"Forgot.create\(user\) needs User, but nothing provides it", Forgot)


def test_provider_mistakes():
    def untyped(): ...

    def wrong():
        yield 1

    def nothing() -> None: ...

    def no_hint(db) -> Mail: ...

    def star(*db: Db) -> Mail: ...

    def login() -> Caller: ...

    class Arguments:
        def __init__(self, url): ...

    @provider(scope="request")
    class RequestArguments(Arguments):
        pass

    class Named(Protocol):
        name: str

    @unit
    class UsesProtocol:
        named: Named

    broken("untyped must say what it provides, such as `-> Db`", provide=[untyped])
    broken(r"wrong must say what it provides, such as `-> Iterator\[Db\]`", provide=[wrong])
    broken("nothing must say what it provides", provide=[nothing])
    broken("no_hint.db needs a type", provide=[no_hint])
    broken("star.db: use plain parameters", provide=[star])
    broken("cannot provide a Caller", provide=[login])
    broken("cannot create Arguments: provided classes take no arguments", provide=[Arguments])
    broken("cannot create RequestArguments", provide=[RequestArguments])
    broken(r"Ping is a unit. List it as App\(Ping", provide=[Ping])
    broken("Use a normal base class", UsesProtocol, provide=[Db])


def test_public_handlers_cannot_need_the_caller():
    @provider(scope="request")
    def cart(caller: Caller) -> Cart: ...

    @unit
    class Orders:
        @query(public=True)
        def get(self, cart: Inject[Cart]) -> None: ...

    broken("Orders.get: a public handler has no caller", Orders, provide=[cart])
