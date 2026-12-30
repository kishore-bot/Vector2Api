"""Only the declared type leaves, on every way to the client that is not a plain
answer: a session, a stream behind an alias, a `@state`, the parts of an event and
what an `@on_error` method gives. Also a value that fits no member of a union.
`note` stands for a column that must stay inside."""

import asyncio
import json
import logging
from collections.abc import AsyncIterator
from dataclasses import dataclass
from datetime import datetime

import pytest

from conftest import TCP
from test_session import Line, open_socket
from vector2 import (
    App, Caller, Conflict, Flow, Send, Session, StartupError, VectorError, command, event, on_error, query, service,
    session, state, stream, unit,
)

SECRET = "never-leaves"
TOKENS = {"ann": Caller(tenant="shop", user_id="ann", permissions=[])}


@dataclass
class Out:
    id: int


@dataclass
class Row:
    id: int
    note: str = SECRET


@dataclass
class Longer(Out):
    note: str = SECRET


@event(keep=1)
@dataclass
class Moved:
    one: Out


type Feed = AsyncIterator[Out]
type Feeds[T] = AsyncIterator[T]


@unit
class Leaks:
    moved: Send[Moved]
    moves: Flow[Moved]

    @session
    async def room(self, session: Session[Line, Out]) -> None:
        await session.send(Row(1))
        await session.send(Longer(2))
        await session.send(Out(3))
        async for _ in session:
            pass

    @session
    async def lists(self, session: Session[Line, list[Out] | None]) -> None:
        await session.send([Row(1), Longer(2)])
        await session.send(None)
        async for _ in session:
            pass

    @session
    async def follows(self, session: Session[Line, Out]) -> None:
        session.follow(self.newest.flow())
        async for _ in session:
            pass

    @stream
    async def feed(self) -> Feed:
        yield Row(1)

    @stream
    async def feeds(self) -> Feeds[Out]:
        yield Row(1)

    @session
    async def follows_rows(self, session: Session[Line, list[Out]]) -> None:
        session.follow(self.rows.flow())
        async for _ in session:
            pass

    @state(on=Moved)
    async def newest(self) -> Out:
        return Longer(1)

    @state(on=Moved)
    async def rows(self) -> list[Out]:
        return [Row(1)]

    @stream
    def live(self) -> Flow[Out]:
        return self.newest.flow()

    @stream
    def events(self) -> Flow[Moved]:
        return self.moves

    @command
    async def move(self) -> int:
        self.moved(Moved(Longer(1)))
        return 1


def app() -> App:
    return App(Leaks, tokens=TOKENS, config=TCP)


async def first_line(client, path: str):
    connection = await asyncio.to_thread(client.open, "GET", path, None, client.bearer("ann"))
    try:
        response = await asyncio.to_thread(connection.getresponse)
        assert response.status == 200
        while not (line := await asyncio.to_thread(response.readline)).strip():
            assert line, "the stream ended"
        return json.loads(line)
    finally:
        connection.close()


async def test_a_session_sends_only_what_it_declares(serving):
    async with serving(app()) as (client, _):
        async with open_socket(client, "/leaks/room") as sock:
            for number in (1, 2, 3):
                assert await asyncio.to_thread(sock.message) == {"id": number}
        async with open_socket(client, "/leaks/lists") as sock:
            assert await asyncio.to_thread(sock.message) == [{"id": 1}, {"id": 2}]
            assert await asyncio.to_thread(sock.message) is None


async def test_a_stream_behind_an_alias_keeps_its_promise(serving):
    async with serving(app()) as (client, _):
        assert await first_line(client, "/leaks/feed") == {"id": 1}
        assert await first_line(client, "/leaks/feeds") == {"id": 1}


async def test_a_state_sends_only_what_it_declares(serving):
    async with serving(app()) as (client, _):
        assert await first_line(client, "/leaks/live") == {"id": 1}
        async with open_socket(client, "/leaks/follows") as sock:
            assert await asyncio.to_thread(sock.message) == {"id": 1}
        async with open_socket(client, "/leaks/follows-rows") as sock:
            assert await asyncio.to_thread(sock.message) == [{"id": 1}]


async def test_an_event_sends_only_what_it_declares(serving):
    async with serving(app()) as (client, _):
        await client.call("POST", "/leaks/move", None, client.bearer("ann"))
        assert await first_line(client, "/leaks/events") == {"one": {"id": 1}}


class Plain(Exception):
    pass


class Waiting(Exception):
    pass


class Either(Exception):
    pass


@service
class Faults:
    @on_error(Plain, status=418)
    def plain(self, error: Plain) -> Out:
        return Longer(1)

    @on_error(Waiting, status=418)
    async def waiting(self, error: Waiting) -> Out:
        return Longer(2)

    @on_error(Either, status=418)
    async def either(self, error: Either) -> Out | VectorError:
        return Longer(3) if str(error) == "own" else Conflict("public")


@unit
class Fails:
    @query(public=True)
    def plain(self) -> int:
        raise Plain()

    @query(public=True)
    def waiting(self) -> int:
        raise Waiting()

    @query(public=True, path="/either/{kind}")
    def either(self, kind: str) -> int:
        raise Either(kind)


async def test_an_on_error_method_answers_only_what_it_declares(serving):
    async with serving(App(Fails, config=TCP, provide=[Faults])) as (client, _):
        for path, number in (("/fails/plain", 1), ("/fails/waiting", 2), ("/fails/either/own", 3)):
            reply = await client.call("GET", path)
            assert (reply.status, reply.json) == (418, {"id": number}), reply.text
        reply = await client.call("GET", "/fails/either/public")
        assert (reply.status, reply.error) == (409, "E_CONFLICT"), reply.text


@pytest.mark.parametrize("declared", [VectorError, str, Exception])
def test_a_status_without_a_declared_class_stops_the_start(declared):
    @service
    class Wrong:
        @on_error(Plain, status=418)
        def it(self, error: Plain) -> declared:
            return Longer(1)

    with pytest.raises(StartupError, match="names no dataclass"):
        App(Fails, config=TCP, provide=[Wrong])


@unit
class Mixed:
    @query(public=True)
    def rows(self) -> Out | str:
        return [Row(1)]

    @query(public=True)
    def nested(self) -> Out | str:
        return [[Longer(1)]]

    @query(public=True)
    async def pair(self) -> Out | str:
        return ("a", Row(1))

    @query(public=True)
    def text(self) -> Out | str:
        return "fine"

    @query(public=True)
    def row(self) -> Out | str:
        return Row(1)

    @query(public=True)
    def names(self) -> Out | list[str]:
        return ["ann"]

    @query(public=True)
    def when(self) -> Out | datetime:
        return datetime(2026, 1, 1)


async def test_what_fits_no_member_of_a_union_is_a_500(serving, caplog):
    async with serving(App(Mixed, config=TCP)) as (client, _):
        with caplog.at_level(logging.ERROR, logger="vector2"):
            for path in ("/mixed/rows", "/mixed/nested", "/mixed/pair"):
                reply = await client.call("GET", path)
                assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text
                assert SECRET not in reply.text
            await asyncio.sleep(0.05)
        assert "none of the types that the route promises" in caplog.text, caplog.text
        with caplog.at_level(logging.ERROR, logger="vector2"):
            assert (await client.call("GET", "/mixed/when")).status == 500
            await asyncio.sleep(0.05)
        # The reason is not lost behind that of the union.
        assert "Use datetime.now(UTC)" in caplog.text, caplog.text
        assert (await client.call("GET", "/mixed/text")).json == "fine"
        assert (await client.call("GET", "/mixed/row")).json == {"id": 1}
        assert (await client.call("GET", "/mixed/names")).json == ["ann"]


@event(keep=1)
@dataclass
class Wide:
    one: int
    note: str = SECRET


@unit
class Narrow:
    moved: Send[Moved]
    moves: Flow[Moved]
    widened: Send[Wide]
    wide: Flow[Wide]

    @state(on=Moved)
    async def narrow(self) -> Out:
        return Longer(1)

    @state(on=Moved)
    async def wider(self) -> Longer:
        return Longer(2)

    @stream
    def live(self) -> Flow[Out]:
        return self.wider.flow()

    @stream
    def events(self) -> Flow[Moved]:
        return self.wide

    @session
    async def follows(self, session: Session[Line, Out]) -> None:
        session.follow(self.wider.flow())
        async for _ in session:
            pass

    @session
    async def heard(self, session: Session[Line, Out]) -> None:
        session.follow(self.wide)
        async for _ in session:
            pass

    @session
    async def fits(self, session: Session[Line, Out | None]) -> None:
        session.follow(self.narrow.flow())
        async for _ in session:
            pass


async def test_a_flow_of_another_type_does_not_pass_a_route(serving, caplog):
    async with serving(App(Narrow, tokens=TOKENS, config=TCP)) as (client, _):
        with caplog.at_level(logging.ERROR, logger="vector2"):
            for path in ("/narrow/live", "/narrow/events"):
                reply = await client.call("GET", path, None, client.bearer("ann"))
                assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text
            for path in ("/narrow/follows", "/narrow/heard"):
                async with open_socket(client, path) as sock:
                    assert (await asyncio.to_thread(sock.closed))[0] == 1011
            await asyncio.sleep(0.05)
        assert "a flow of Longer cannot go where Out is declared" in caplog.text, caplog.text
        async with open_socket(client, "/narrow/fits") as sock:
            assert await asyncio.to_thread(sock.message) == {"id": 1}
