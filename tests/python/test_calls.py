"""Calls: sync and async handlers answer, request providers open and close
around each call, errors become answers, unknown errors are 500 and logged,
context variables do not leak, and a client that leaves cancels its handler."""

import asyncio
import logging
from contextvars import ContextVar
from dataclasses import dataclass
from typing import AsyncIterator

from vector2 import App, Conflict, Forbidden, Inject, Invalid, NotFound, Unavailable, command, provider, query, unit
from conftest import TCP

EVENTS: list[str] = []
SEEN = ContextVar("seen", default="unset")


class Session:
    def __init__(self):
        self.open = True


@provider(scope="request")
async def session() -> AsyncIterator[Session]:
    EVENTS.append("open")
    item = Session()
    try:
        yield item
    except NotFound:
        EVENTS.append("close after not found")
        raise
    else:
        EVENTS.append("close")
    finally:
        item.open = False


@dataclass
class Note:
    text: str


@unit
class Calls:
    @query(public=True)
    def sync_value(self) -> str:
        return "sync"

    @query(public=True)
    async def async_value(self) -> str:
        await asyncio.sleep(0)
        return "async"

    @query(public=True)
    async def with_session(self, current: Inject[Session]) -> str:
        EVENTS.append("handler")
        return "open" if current.open else "closed"

    @query(public=True)
    async def missing(self, current: Inject[Session]) -> str:
        raise NotFound("no such order 7")

    @query(public=True)
    def invalid(self) -> str:
        raise Invalid("the amount is too small")

    @query(public=True)
    def forbidden(self) -> str:
        raise Forbidden("not for you")

    @query(public=True)
    def conflict(self) -> str:
        raise Conflict("already paid")

    @query(public=True)
    def unavailable(self) -> str:
        raise Unavailable("the bank is down")

    @query(public=True)
    def unknown(self) -> str:
        raise ValueError("database password is hunter2")

    @query(public=True)
    async def set_seen(self, value: str) -> str:
        SEEN.set(value)
        await asyncio.sleep(0.05)
        return SEEN.get()

    @query(public=True)
    async def read_seen(self) -> str:
        return SEEN.get()

    @command(public=True)
    async def note(self, body: Note) -> Note:
        return Note(body.text.upper())


async def test_sync_and_async_handlers_answer(serving):
    app = App(Calls, provide=[session], config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/calls/sync-value")).json == "sync"
        assert (await client.call("GET", "/calls/async-value")).json == "async"
        assert (await client.call("POST", "/calls/note", {"text": "tea"})).json == {"text": "TEA"}


async def test_request_provider_opens_before_and_closes_after(serving):
    EVENTS.clear()
    app = App(Calls, provide=[session], config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/calls/with-session")
    assert reply.json == "open"
    assert EVENTS == ["open", "handler", "close"]


async def test_request_provider_closes_when_the_handler_fails(serving):
    EVENTS.clear()
    app = App(Calls, provide=[session], config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/calls/missing")
    assert reply.status == 404
    assert EVENTS == ["open", "close after not found"]


async def test_domain_errors_become_answers_with_their_status_and_code(serving):
    app = App(Calls, provide=[session], config=TCP)
    expected = {
        "invalid": (422, "E_VALIDATION", "the amount is too small"),
        "forbidden": (403, "E_FORBIDDEN", "not for you"),
        "conflict": (409, "E_CONFLICT", "already paid"),
        "unavailable": (503, "E_UNAVAILABLE", "the bank is down"),
    }
    async with serving(app) as (client, _):
        for name, (status, code, message) in expected.items():
            reply = await client.call("GET", f"/calls/{name}")
            assert reply.status == status, name
            assert reply.json["error"] == {"code": code, "message": message}
            # Clients pause before they ask again.
            assert reply.headers.get("retry-after") == ("1" if status == 503 else None), name


async def test_not_found_error_message_reaches_the_client(serving):
    app = App(Calls, provide=[session], config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/calls/missing")
    assert reply.status == 404
    assert reply.json["error"] == {"code": "E_NOT_FOUND", "message": "no such order 7"}


async def test_unknown_error_is_500_without_its_message(serving, caplog):
    caplog.set_level(logging.ERROR, logger="vector2")
    app = App(Calls, provide=[session], config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/calls/unknown")
    assert reply.status == 500
    assert reply.json["error"]["code"] == "E_INTERNAL"
    assert reply.json["error"]["message"] == "internal error"
    assert "hunter2" not in reply.text
    failures = [r for r in caplog.records if r.name == "vector2" and "failed" in r.getMessage()]
    assert failures, "the error must be logged"
    assert failures[0].exc_info is not None
    assert failures[0].exc_info[0] is ValueError


async def test_context_variables_do_not_leak_between_requests(serving):
    app = App(Calls, provide=[session], config=TCP)
    async with serving(app) as (client, _):
        first = asyncio.create_task(client.call("GET", "/calls/set-seen?value=one"))
        await asyncio.sleep(0.01)
        second = await client.call("GET", "/calls/read-seen")
        assert (await first).json == "one"
        assert second.json == "unset"


async def test_client_that_leaves_cancels_the_handler(serving):
    started = asyncio.Event()
    stopped = asyncio.Event()

    @unit
    class Waits:
        @query(public=True)
        async def hold(self) -> str:
            started.set()
            try:
                await asyncio.sleep(30)
            except asyncio.CancelledError:
                stopped.set()
                raise
            return "late"

    app = App(Waits, config=TCP)
    async with serving(app) as (client, server):
        conn = await asyncio.to_thread(client.open, "GET", "/waits/hold")
        await asyncio.wait_for(started.wait(), 5)
        await asyncio.to_thread(conn.close)
        await asyncio.wait_for(stopped.wait(), 5)
        # Counted when the handler has ended, which is a moment after it noticed.
        async with asyncio.timeout(5):
            while not server.stats().cancelled:
                await asyncio.sleep(0.01)
        assert server.stats().cancelled == 1


async def test_provider_that_swallows_an_error_gives_500(serving):
    @provider(scope="request")
    async def silent() -> AsyncIterator[str]:
        try:
            yield "value"
        except NotFound:
            return

    @unit
    class Silent:
        @query(public=True)
        async def ask(self, value: Inject[str]) -> str:
            raise NotFound("gone")

    app = App(Silent, provide=[silent], config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/silent/ask")
    assert reply.status == 500
    assert reply.json["error"]["code"] == "E_INTERNAL"
