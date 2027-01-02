"""The databases of one client: the SQLite files and the server databases that are
made new before the app starts, and dropped after it closed."""

import asyncio
import contextlib
import os
import re
import secrets

from vector2 import _engine, _loop, errors
from vector2._engine import App
from vector2._event_loop import fitting_loop
from vector2._late import started

# The module reads it when it opens: "open" guards the databases, "fresh" also
# removes the SQLite files.
_RUN = "V2_TESTING"


@contextlib.contextmanager
def marked(run: str):
    before = os.environ.get(_RUN)
    os.environ[_RUN] = run
    try:
        yield
    finally:
        if before is None:
            del os.environ[_RUN]
        else:
            os.environ[_RUN] = before


async def whole(work):
    """Waits for `work` to end, also when the caller is cancelled meanwhile."""
    task = asyncio.ensure_future(work)
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        while not task.done():
            with contextlib.suppress(asyncio.CancelledError):
                await asyncio.wait([task])
        raise


class Databases:
    def __init__(self, app: App, fresh: bool):
        self._app = app
        self._fresh = fresh
        # (entry, name) of the server databases that this client made.
        self._made: list[tuple[str, str]] = []

    async def prepare(self, servers: bool = True):
        """Before the app starts: the module has checked the databases when it
        opened, and the databases and tables that are new are made. Nothing of
        the app has run by then. An app without the module stops here. With
        `servers` False a server database is used as it is."""
        async with self._opened() as (folder, files, found):
            if not self._fresh:
                return
            if not servers or not found:
                await self._tables(folder, files)
                return
            for entry, base in found:
                await self._make(entry, base)
        # Opened again: the modules now name the new databases.
        async with self._opened() as (folder, files, _):
            await self._tables(folder, files + [entry for entry, _ in self._made])

    async def drop(self):
        """Drops the databases that this client made, after the app has closed."""
        if not self._made:
            return
        app = self._app
        with marked("open"):
            app._open_modules()
        failed = None
        try:
            # Each one is tried: one that cannot be dropped must not leave the rest.
            for entry, name in list(self._made):
                try:
                    await _engine.module_ask("testing.database/1", ("drop", entry, name), None, "")
                    self._made.remove((entry, name))
                except Exception as error:
                    failed = failed or error
        finally:
            app._close_modules()
        if failed:
            raise failed

    @contextlib.asynccontextmanager
    async def _opened(self):
        """The modules open, and what `testing` says about the databases."""
        app = self._app
        fitting_loop()
        with marked("fresh" if self._fresh else "open"):
            app._open_modules()
        try:
            try:
                plan = _engine.module_call("testing.plan/1", (), None)
            except Exception as error:
                raise errors.StartupError(
                    f'the test client needs the module testing: add "testing" to [modules] use ({error})'
                ) from error
            folder, files, servers = plan
            yield folder, list(files), list(servers)
        finally:
            app._close_modules()

    async def _tables(self, folder: str, entries: list):
        app = self._app
        if not entries:
            return
        await started(app, "prepare")
        app._use_rules()
        _loop.open_app(app)
        for entry in entries:
            values = (entry, folder, ["create"], app.flavor)
            code, text = await _engine.module_ask("db.command/1", values, None, entry)
            if code:
                raise errors.StartupError(f"the tables of the test database could not be made: {text}")

    async def _make(self, entry: str, base: str):
        """A database of this run beside `base`, on the same server. A cancel
        waits until it is made, so that it is dropped and not left behind."""
        stem = re.sub(r"[^A-Za-z0-9-]", "_", base)[:32]
        name = f"{stem}_v2t_{secrets.token_hex(8)}"
        self._made.append((entry, name))
        await whole(_engine.module_ask("testing.database/1", ("create", entry, name), None, ""))
