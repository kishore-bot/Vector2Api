"""Named live event rooms exercise authenticated routes over HTTP/3."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, aclosing

from conftest import until

from vector2 import App, Caller, Db, command, event, live_events, publish, stream, unit


@event
class Sent:
    number: int


@event
class Alternate:
    number: int


@unit
class Rooms:
    publishes = (Sent, Alternate)
    db: Db

    @stream
    async def read(self, room: str | None = None, alternate: bool = False) -> AsyncIterator[str | int]:
        event_type = Alternate if alternate else Sent
        async with aclosing(aiter(live_events(event_type, room=room, buffer=1))) as events:
            pending = asyncio.create_task(anext(events))
            try:
                await asyncio.sleep(0)
                if pending.done():
                    await pending
                yield "ready"
                yield (await pending).number
            finally:
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)

    @command
    async def send(self, number: int, room: str | None = None, rollback: bool = False) -> str:
        async with self.db.transaction():
            await self.db._run("SELECT 1", [])
            identifier = await publish(Sent(number), room=room)
            if rollback:
                raise RuntimeError("roll back test event")
            return identifier

    @stream(public=True)
    async def public_read(self, room: str) -> AsyncIterator[Sent]:
        async for item in live_events(Sent, room=room):
            yield item


async def test_room_isolation_quota_rollback_and_cleanup(tls, database):
    app = App(Rooms, tokens={"blue": Caller("blue"), "green": Caller("green")}, config={
        "database": database,
        "events": {"live_readers": 5, "live_readers_per_tenant": 3},
    })
    bus = app._graph.events

    async def stop(process):
        if process.returncode is None:
            process.kill()
            await process.communicate()

    async with app.serve(**tls.files) as server, AsyncExitStack() as readers, asyncio.timeout(10):
        async def read(token, query, *options):
            process = await tls.start(server.port, "/rooms/read" + query, "-N", *options, token=token)
            readers.push_async_callback(stop, process)
            assert await process.stdout.readline() == b'"ready"\n'
            return process

        async def send(token, query, status=200):
            process = await tls.start(
                server.port, "/rooms/send?" + query, "-X", "POST", "-w", "%{http_code}", token=token
            )
            reply, _ = await process.communicate()
            assert process.returncode == 0 and reply.endswith(str(status).encode())

        assert (await tls.get(server.port, "/rooms/read?room=gold")).status == 401
        public = await tls.get(server.port, "/rooms/public-read?room=gold")
        assert (public.status, public.error) == (400, "E_EVENT")
        invalid = await tls.get(server.port, "/rooms/read?room=bad%20room", token="blue")
        assert (invalid.status, invalid.error) == (400, "E_EVENT")
        gold = await read("blue", "?room=gold")
        duplicate = await tls.get(server.port, "/rooms/read?room=gold&alternate=true", token="blue")
        assert duplicate.status == 503
        assert "room" in duplicate.json["error"]["message"]
        other_tenant = await read("green", "?room=gold")
        silver = await read("blue", "?room=silver-2")
        unnamed = await read("blue", "")
        await send("blue", "room=gold&number=10&rollback=true", status=500)
        await send("blue", "room=gold&number=11")
        await send("green", "room=gold&number=22")
        await send("blue", "room=silver-2&number=33")
        await send("blue", "number=44")
        for process, expected in ((gold, b"11\n"), (other_tenant, b"22\n"),
                                  (silver, b"33\n"), (unnamed, b"44\n")):
            assert await process.stdout.readline() == expected
            assert await process.wait() == 0

        await until(lambda: bus._reader_count == 0)
        abandoned = await read("blue", "?room=gold", "--max-time", "1")
        assert await abandoned.wait() == 28
        await until(lambda: bus._reader_count == 0)
        assert bus._room_readers is None
        returned = await read("blue", "?room=gold")
        await send("blue", "room=gold&number=55")
        assert await returned.stdout.readline() == b"55\n"
        assert await returned.wait() == 0
