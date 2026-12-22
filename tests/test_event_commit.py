"""Transaction boundaries and HTTP/3 streams used by local event delivery."""

import asyncio
from contextlib import aclosing

import pytest

from vector2 import App, Flow, command, contract, event, live_events, publish, query, stream, unit
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.data.tx import current, register_after_commit
from vector2.testing import TestApp


async def test_event_notifications_merge_only_committed_savepoints(database):
    async with open_db(Config({"database": database}).database) as db:
        delivered = []
        async with db.transaction():
            assert "commit" not in vars(current())
            register_after_commit(lambda: delivered.append("outer"))
            with pytest.raises(ValueError, match="undo"):
                async with db.transaction():
                    register_after_commit(lambda: delivered.append("rolled back"))
                    raise ValueError("undo")
            async with db.transaction():
                register_after_commit(lambda: delivered.append("released"))
            assert delivered == []
        assert delivered == ["outer", "released"]


async def test_rolled_back_notifications_release_their_reservation(database):
    async with open_db(Config({"database": database}).database) as db:
        delivered = []
        async with db.transaction():
            with pytest.raises(ValueError, match="undo"):
                async with db.transaction():
                    for _ in range(1024):
                        register_after_commit(lambda: delivered.append("rolled back"))
                    raise ValueError("undo")
            register_after_commit(lambda: delivered.append("committed"))
        assert delivered == ["committed"]


async def test_no_sql_transaction_delivers_only_after_commit(database, caplog):
    async with open_db(Config({"database": database}).database) as db:
        delivered = []
        with pytest.raises(ValueError, match="undo"):
            async with db.transaction():
                register_after_commit(lambda: delivered.append("rolled back"))
                raise ValueError("undo")

        def fails():
            raise ValueError("identifier-free diagnostic fixture")

        async with db.transaction():
            register_after_commit(fails)
            register_after_commit(lambda: delivered.append("committed"))
            assert current().id is None and not delivered
        assert delivered == ["committed"]
        assert "post-commit notification failed" in caplog.text
        assert "identifier-free diagnostic fixture" not in caplog.text


async def test_sync_stream_factory_reads_live_events_after_commit(tls):
    started = asyncio.Event()

    @event
    class NumberSent:
        number: int

    @unit
    class Numbers:
        publishes = (NumberSent,)

        @stream(public=True)
        def read(self) -> Flow[int]:
            incoming = live_events(NumberSent)

            async def first():
                async with aclosing(aiter(incoming)) as items:
                    started.set()
                    yield (await anext(items)).number

            return Flow(first)

        @command(public=True)
        async def send(self, number: int) -> str:
            return await publish(NumberSent(number))

    async with App(Numbers, config={}).serve(**tls.files) as server:
        reader = await tls.start(server.port, "/numbers/read", "-N")
        try:
            async with asyncio.timeout(5):
                await started.wait()
                sender = await tls.start(server.port, "/numbers/send?number=7", "-X", "POST", "-w", "%{http_code}")
                reply, _ = await sender.communicate()
                assert sender.returncode == 0 and reply.endswith(b"200")
                assert await reader.stdout.readline() == b"7\n"
                assert await reader.wait() == 0
        finally:
            if reader.returncode is None:
                reader.kill()
                await reader.wait()


async def test_app_without_events_starts_no_event_bus(monkeypatch):
    def refuse(*args, **kwargs):
        pytest.fail("An app without events initialized the event bus.")

    monkeypatch.setattr("vector2.events.bus.EventBus.__init__", refuse)

    @unit
    class Plain:
        @command(public=True)
        async def publishes(self) -> int:
            assert "commit" not in vars(current())
            return 1

    async with TestApp(App(Plain, config={})) as test:
        assert (await test.call("Plain.publishes")).json == 1
        assert test.published_events() == []


async def test_nested_unit_contract_preserves_read_only_permission():
    @event
    class NumberPlaced:
        number: int

    @unit
    class Numbers:
        publishes = (NumberPlaced,)

        @contract
        async def place(self, number: int) -> str:
            return await publish(NumberPlaced(number))

    @unit
    class Submit:
        numbers: Numbers

        @command(public=True)
        async def save(self, number: int) -> str:
            return await self.numbers.place(number=number)

        @query(public=True)
        async def read(self, number: int) -> str:
            return await self.numbers.place(number)

    async with TestApp(App(Submit, Numbers, config={})) as test:
        refused = await test.call("Submit.read", {"number": 7})
        assert refused.status == 400 and refused.json["error"]["code"] == "E_EVENT"
        assert test.published_events() == []
        accepted = await test.call("Submit.save", {"number": 7})
        assert accepted.status == 200
        assert test.published_events() == [{"id": accepted.json, "event": "NumberPlaced"}]
