"""The client for a test that is not `async`: its own loop, and one task that
holds the app open, so that it starts and stops in the same task."""

import asyncio

from vector2 import _loop
from vector2.testing._client import Client


class Blocking:
    """`with Blocking(Client(app)) as client:` then `client.get("/orders")`."""

    def __init__(self, client: Client):
        self._client = client

    def __enter__(self):
        factory = _loop.loop_factory(self._client.app) or asyncio.new_event_loop
        self._loop = factory()
        self._queue = asyncio.Queue()
        ready = self._loop.create_future()
        self._driver = self._loop.create_task(self._drive(ready))
        try:
            self._loop.run_until_complete(ready)
        except BaseException:
            self._loop.close()
            raise
        return self

    def __exit__(self, *_error):
        self._queue.put_nowait(None)
        try:
            self._loop.run_until_complete(self._driver)
        finally:
            self._loop.close()

    async def _drive(self, ready):
        try:
            async with self._client:
                ready.set_result(None)
                while (asked := await self._queue.get()) is not None:
                    coroutine, done = asked
                    try:
                        done.set_result(await coroutine)
                    except Exception as error:
                        done.set_exception(error)
                    except asyncio.CancelledError:
                        # Not an `Exception`: without this the caller waits for ever.
                        done.cancel()
                        if asyncio.current_task().cancelling():
                            raise
        except Exception as error:
            if ready.done():
                raise
            ready.set_exception(error)

    @property
    def clock(self):
        return self._client.clock

    def __getattr__(self, name: str):
        """`call`, `get`, `post` and the others of the client, waited for."""
        return self._waited(getattr(self._client, name))

    def events(self, *, quiet: float = 0.5):
        """`client.sent.events()`, waited for."""
        return self._waited(self._client.sent.events)(quiet=quiet)

    def mails(self):
        """`client.sent.mails()`, waited for."""
        return self._waited(self._client.sent.mails)()

    def calls(self):
        return self._waited(self._client.sent.calls)()

    def jobs(self):
        return self._waited(self._client.sent.jobs)()

    def messages(self):
        return self._waited(self._client.sent.messages)()

    def _waited(self, method):
        def waited(*args, **kwargs):
            done = self._loop.create_future()
            self._queue.put_nowait((method(*args, **kwargs), done))
            return self._loop.run_until_complete(done)

        return waited
