"""A server releases its resources on the asyncio thread that started it."""

import asyncio
import errno
import gc
import os
import threading
from collections.abc import AsyncIterator
from concurrent.futures import ThreadPoolExecutor

import pytest
from conftest import until

from vector2 import App, query, stream, unit


def test_stopped_servers_can_be_collected_from_another_thread(tls, capfd):
    owner = threading.get_ident()

    @unit
    class Requests:
        @query(public=True)
        async def ping(self) -> int:
            await asyncio.sleep(0.001)
            return 1

    async def serve():
        assert threading.get_ident() != owner
        async with App(Requests, config={}).serve(**tls.files) as server:
            native = server._native
            fd = native.fileno()
            os.fstat(fd)
            with pytest.raises(RuntimeError, match="owning thread"):
                await asyncio.to_thread(native.stop)
            assert (await tls.get(server.port, "/requests/ping")).json == 1
            await until(lambda: server.stats().in_flight == 0)
            assert server.stats().served == 1
        with pytest.raises(OSError) as error:
            os.fstat(fd)
        assert error.value.errno == errno.EBADF
        assert await server.finished() == 0
        return server, native

    with ThreadPoolExecutor(max_workers=1) as executor:
        for _ in range(5):
            server, native = executor.submit(asyncio.run, serve()).result()
            assert server.stats().served == 1
            server.stop()
            cycle = [server, native]
            cycle.append(cycle)
            del server, native, cycle
            gc.collect()

    stderr = capfd.readouterr().err
    assert "unsendable" not in stderr
    assert "is being dropped on another thread" not in stderr


async def test_cancelling_shutdown_releases_a_running_stream(tls):
    ready = asyncio.get_running_loop().create_future()
    shutdown = asyncio.Event()
    scope_ready = asyncio.Event()
    source_closed = asyncio.Event()
    class Resource:
        open = False

    resource = Resource()

    async def connected() -> AsyncIterator[Resource]:
        resource.open = True
        try:
            yield resource
        finally:
            resource.open = False

    @unit
    class Requests:
        resource: Resource

        @stream(public=True)
        async def wait(self) -> AsyncIterator[int]:
            try:
                yield 1
                await asyncio.Future()
            finally:
                await asyncio.sleep(0)
                if self.resource.open:
                    source_closed.set()

    async def serve():
        async with App(Requests, config={}, provide=[connected]).serve(**tls.files) as server:
            ready.set_result(server)
            await shutdown.wait()
            scope_ready.set()

    async with asyncio.timeout(10):
        async with asyncio.TaskGroup() as tasks:
            running = tasks.create_task(serve())
            server = await ready
            client = await tls.start(server.port, "/requests/wait", "-N")
            try:
                assert await client.stdout.readline() == b"1\n"
                shutdown.set()
                await scope_ready.wait()
                running.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await running
                assert source_closed.is_set()
                assert not resource.open
                assert await server.finished() == 1
                assert server.stats().in_flight == 0
            finally:
                if client.returncode is None:
                    client.kill()
                await client.communicate()
