"""Only the declared type leaves, on every way to the client that is not a plain
answer: a session, a stream behind an alias, a `@state` and the parts of an event.
`note` stands for a column that must stay inside."""

import asyncio
import json
from collections.abc import AsyncIterator
from dataclasses import dataclass

from conftest import TCP
from test_session import Line, open_socket
from vector2 import App, Caller, Flow, Send, Session, command, event, session, state, stream, unit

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
