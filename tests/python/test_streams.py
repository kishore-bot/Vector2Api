"""Streams: items go out one by one as ndjson or server-sent events, a slow
client slows the producer, a failure before or after the first item is
answered as the protocol allows, and a client that leaves closes the stream."""

import asyncio
import http.client
import json
from dataclasses import dataclass
from typing import AsyncIterator

from vector2 import App, stream, unit
from conftest import TCP


@dataclass
class Tick:
    n: int


PRODUCED = {"count": 0}


@dataclass
class Blob:
    n: int
    pad: str


PAD = "x" * 16384  # big items fill the socket buffers quickly


@unit
class Feed:
    @stream(public=True)
    async def ticks(self) -> AsyncIterator[Tick]:
        for n in range(3):
            yield Tick(n)

    @stream(public=True)
    async def endless(self) -> AsyncIterator[Blob]:
        n = 0
        while True:
            PRODUCED["count"] += 1
            yield Blob(n, PAD)
            n += 1

    @stream(public=True)
    async def fails_first(self) -> AsyncIterator[Tick]:
        raise ValueError("no items at all")
        yield Tick(0)  # pragma: no cover

    @stream(public=True)
    async def fails_later(self) -> AsyncIterator[Tick]:
        yield Tick(1)
        # Let the head reach the client first, so the failure is after the answer began.
        await asyncio.sleep(0.05)
        raise ValueError("broke after one item")

    @stream(public=True)
    async def numbered(self, count: int = 3) -> AsyncIterator[Tick]:
        for n in range(count):
            yield Tick(n)


async def read_all(client, path, headers=None) -> tuple[int, dict, str]:
    reply = await client.call("GET", path, None, headers)
    return reply.status, reply.headers, reply.text


async def test_ndjson_is_one_json_value_per_line(serving):
    app = App(Feed, config=TCP)
    async with serving(app) as (client, _):
        status, headers, text = await read_all(client, "/feed/ticks")
    assert status == 200
    assert headers["content-type"] == "application/x-ndjson"
    lines = [line for line in text.split("\n") if line]
    assert [json.loads(line) for line in lines] == [{"n": 0}, {"n": 1}, {"n": 2}]


async def test_accept_event_stream_gives_server_sent_events(serving):
    app = App(Feed, config=TCP)
    async with serving(app) as (client, _):
        status, headers, text = await read_all(client, "/feed/ticks", {"accept": "text/event-stream"})
    assert status == 200
    assert headers["content-type"] == "text/event-stream"
    data = [line[len("data:"):].strip() for line in text.splitlines() if line.startswith("data:")]
    assert [json.loads(item) for item in data] == [{"n": 0}, {"n": 1}, {"n": 2}]


async def test_stream_arguments_come_from_the_query(serving):
    app = App(Feed, config=TCP)
    async with serving(app) as (client, _):
        _, _, text = await read_all(client, "/feed/numbered?count=2")
    assert [json.loads(line)["n"] for line in text.split("\n") if line] == [0, 1]


async def test_failure_before_the_first_item_is_a_normal_error(serving):
    app = App(Feed, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/feed/fails-first")
    assert reply.status == 500
    assert reply.error == "E_INTERNAL"
    assert "no items at all" not in reply.text


async def test_failure_after_the_first_item_cuts_the_body(serving):
    app = App(Feed, config=TCP)
    async with serving(app) as (client, _):
        def read_partly():
            conn = client.open("GET", "/feed/fails-later")
            response = conn.getresponse()
            first = response.readline()
            try:
                rest = response.read()
            except http.client.IncompleteRead as cut:
                rest = cut.partial
            finally:
                conn.close()
            return response.status, first, rest

        status, first, rest = await asyncio.to_thread(read_partly)
    assert status == 200
    assert json.loads(first) == {"n": 1}
    assert b"broke after one item" not in rest


async def test_slow_client_slows_the_producer(serving):
    PRODUCED["count"] = 0
    app = App(Feed, config=TCP)
    async with serving(app) as (client, _):
        def start():
            conn = client.open("GET", "/feed/endless")
            return conn, conn.getresponse()

        conn, response = await asyncio.to_thread(start)
        first = await asyncio.to_thread(response.readline)
        assert json.loads(first)["n"] == 0
        # The client reads nothing more. Wait until the producer stops or stalls.
        last, stalled = -1, 0
        while stalled < 3:
            await asyncio.sleep(0.1)
            now = PRODUCED["count"]
            stalled = stalled + 1 if now == last else 0
            last = now
        assert PRODUCED["count"] == last
        await asyncio.sleep(0.3)
        assert PRODUCED["count"] == last, "the producer kept running while the client was slow"
        await asyncio.to_thread(conn.close)
    assert 1 <= last < 2_000
async def test_client_that_leaves_closes_the_stream(serving):
    closed = asyncio.Event()

    @unit
    class Leaves:
        @stream(public=True)
        async def values(self) -> AsyncIterator[Tick]:
            try:
                n = 0
                while True:
                    yield Tick(n)
                    n += 1
            finally:
                closed.set()

    app = App(Leaves, config=TCP)
    async with serving(app) as (client, _):
        def read_one_and_leave():
            conn = client.open("GET", "/leaves/values")
            response = conn.getresponse()
            line = response.readline()
            conn.close()
            return line

        first = await asyncio.to_thread(read_one_and_leave)
        assert json.loads(first) == {"n": 0}
        await asyncio.wait_for(closed.wait(), 5)
