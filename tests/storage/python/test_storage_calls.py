"""`Storage` sends each call to its service with the entry first and the asker second.
The engine is replaced by a recorder, so nothing real is called."""

import asyncio

import pytest

from vector2 import _engine
from vector2.errors import Invalid
from vector2.storage import FileRef, Storage


def _recorder(monkeypatch, answers):
    calls = []

    def module_ask(service, args, returns=None, entry=""):
        calls.append((service, args, entry))
        answer = answers.get(service)

        async def done():
            return answer

        return done()

    class Items:
        """A flow of the engine: `answers` has its items."""

        def __init__(self, items):
            self.items = iter(items)

        def __aiter__(self):
            return self

        async def __anext__(self):
            for item in self.items:
                return item
            raise StopAsyncIteration

        def close(self):
            pass

    def module_flow(service, args, entry=""):
        calls.append((service, args, entry))
        return Items(answers.get(service) or [])

    monkeypatch.setattr(_engine, "module_ask", module_ask, raising=False)
    monkeypatch.setattr(_engine, "module_flow", module_flow, raising=False)
    return calls


def test_put_bytes_is_one_service_call(monkeypatch):
    calls = _recorder(monkeypatch, {})
    ref = asyncio.run(Storage("logs").put("a/b.txt", b"hi"))
    assert ref == FileRef("a/b.txt")
    assert calls[0][0] == "storage.put/1"
    assert calls[0][1][0] == "logs"
    assert calls[0][1][2:] == ("a/b.txt", b"hi")
    assert calls[0][2] == "logs"


def test_signed_url_asks_for_seconds_and_no_share(monkeypatch):
    calls = _recorder(monkeypatch, {"storage.link/1": "/files?t=x"})
    url = asyncio.run(Storage().signed_url(FileRef("a.txt"), "10m"))
    assert url == "/files?t=x"
    assert calls[0][1][2:] == ("a.txt", 600, False)


def test_open_of_a_range_sends_start_and_end(monkeypatch):
    calls = _recorder(monkeypatch, {"storage.open/1": [b"a", b"b"]})

    async def read(**span):
        return [piece async for piece in Storage().open(FileRef("a.mp4"), **span)]

    assert asyncio.run(read(start=10, end=20)) == [b"a", b"b"]
    asyncio.run(read())
    opens = [args[2:] for service, args, _ in calls if service == "storage.open/1"]
    assert opens == [("a.mp4", 10, 20), ("a.mp4",)]


@pytest.mark.parametrize("span", [{"start": -1}, {"end": 0}, {"start": 5, "end": 5}, {"start": True}])
def test_a_bad_range_is_refused_before_any_call(monkeypatch, span):
    calls = _recorder(monkeypatch, {})
    with pytest.raises(Invalid):
        Storage().open(FileRef("a.mp4"), **span)
    assert calls == []
