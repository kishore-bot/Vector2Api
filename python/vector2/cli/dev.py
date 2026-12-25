"""`vector dev`: serves an app and starts it again when its files change.

Every version runs in a process of its own. Reloading modules in one process
would keep old objects alive. The old version serves until the new one has
loaded, so a mistake in the code does not stop the server.

The two processes talk over a socket: the app says `loaded`, waits for `go`,
then says `ready PORT`. The end of the connection means that it died.
"""

import asyncio
import contextlib
import importlib.util
import os
import signal
import socket
import sys
import threading
import time
from collections.abc import Awaitable
from pathlib import Path

from vector2 import _native
from vector2.core import osfs
from vector2.api.certificate import dev_certificate
from vector2.config.settings import FLAVOR_VARIABLE
from vector2.api.docs import docs_path, is_outdated, write_docs
from vector2.core.errors import CliError
from vector2.api.load import folder_of, load_app
from vector2.cli.database import migrate
from vector2.config.secret import print_exception

# How long an old version may finish its requests, and then clean up.
_GRACE = 1.0
_SUFFIXES = (".py", ".toml")
_PAUSE = 0.2


def develop(target: str, host: str | None, port: int | None, *, sql: bool = False) -> int:
    """Runs until Ctrl+C or SIGTERM."""
    folder = folder_of(target)
    if not folder.is_dir():
        raise CliError(f"no such folder: {folder}")
    cert, key = dev_certificate(folder)
    os.environ[FLAVOR_VARIABLE] = "dev"
    with contextlib.suppress(asyncio.CancelledError, KeyboardInterrupt):
        options = [target, host or "", str(cert), str(key)]
        if sql:
            options.append("--sql")
        asyncio.run(_develop(folder, options, port))
    print("stopped", flush=True)
    return 0


async def _develop(folder: Path, options: list[str], port: int | None) -> None:
    loop, me = asyncio.get_running_loop(), asyncio.current_task()
    assert me is not None
    stopping = False

    def stop() -> None:
        # Once is enough, stopping has its own time limits.
        nonlocal stopping
        if not stopping:
            stopping = True
            me.cancel()

    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            loop.add_signal_handler(sig, stop)
        except NotImplementedError:  # Windows loops cannot watch signals
            pass
    if osfs.WINDOWS:
        # Ctrl+C is a KeyboardInterrupt there. Ctrl+Break (SIGBREAK) is the
        # other way to ask for a clean stop, as with SIGTERM on Linux.
        signal.signal(signal.SIGBREAK, lambda *_: loop.call_soon_threadsafe(stop))
    files = Files(folder)
    old: Version | None = None
    new: Version | None = None
    try:
        while True:
            change = asyncio.create_task(files.changed())
            began = time.monotonic()
            new = await Version.start(options)
            if await _before(change, new.says("loaded")) is not None:
                if old:
                    await old.stop()
                old, new = new, None
                old.tell(f"go {'' if port is None else port}")
                if (answer := await _before(change, old.says("ready"))) is not None:
                    if port == 0:
                        port = int(answer)  # it stays what it became
                    took = time.monotonic() - began
                    print(f"ready  https://localhost:{answer} in {took:.2f} s", flush=True)
            else:
                await new.stop()
                new = None
                if old and old.process.returncode is None and not change.done():
                    print("The version before this one is still running", flush=True)
            if not change.done() and old:
                await _before(change, old.process.wait())
            if not change.done():
                print("Nothing is running. Waiting for a change", flush=True)
            for name in await change:
                print(f"change {name}", flush=True)
    finally:
        for version in (new, old):
            if version:
                await version.stop()


async def _before[T](change: asyncio.Task, work: Awaitable[T]) -> T | None:
    """The result of `work`, or None when a file changes first."""
    task = asyncio.ensure_future(work)
    try:
        await asyncio.wait((task, change), return_when=asyncio.FIRST_COMPLETED)
        return task.result() if task.done() else None
    finally:
        task.cancel()


class Version:
    """One process with one version of the app."""

    def __init__(
        self,
        process: asyncio.subprocess.Process,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ):
        self.process = process
        self._reader = reader
        self._writer = writer

    @classmethod
    async def start(cls, options: list[str]) -> "Version":
        ours, theirs = socket.socketpair()
        with theirs:
            reader, writer = await asyncio.open_connection(sock=ours)
            # It keeps the terminal, so `breakpoint()` works in the app.
            process = await asyncio.create_subprocess_exec(
                *(sys.executable, "-m", "vector2.cli.dev", str(theirs.fileno()), str(os.getpid())),
                *options,
                **osfs.inherit([theirs.fileno()]),
            )
        return cls(process, reader, writer)

    async def says(self, word: str) -> str | None:
        """What comes after `word`, or None when the process has died."""
        try:
            line = (await self._reader.readline()).decode().split()
        except ConnectionError:
            return None
        return (line[1] if len(line) > 1 else "") if line and line[0] == word else None

    def tell(self, text: str) -> None:
        self._writer.write(f"{text}\n".encode())

    async def stop(self) -> None:
        """Finish the running requests, then cut them off, then kill."""
        if osfs.WINDOWS:
            # Windows has no SIGTERM that a process can handle: send_signal kills
            # at once. So ask over the link, then kill after the same grace time.
            with contextlib.suppress(OSError):
                self.tell("stop")
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self.process.wait(), _GRACE)
            if self.process.returncode is None:
                with contextlib.suppress(ProcessLookupError):
                    self.process.kill()
            await self.process.wait()
            self._writer.close()
            return
        for sig in (signal.SIGTERM, signal.SIGTERM, osfs.SIGKILL):
            if self.process.returncode is not None:
                break
            with contextlib.suppress(ProcessLookupError):
                self.process.send_signal(sig)
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self.process.wait(), _GRACE)
        self._writer.close()


class Files:
    """Looks at the source files again and again. Events of the system would be
    quicker, but they do not come for Windows folders in WSL."""

    def __init__(self, folder: Path):
        self._folder = folder
        self._known = self._scan()

    async def changed(self) -> list[str]:
        """Waits for a change, and then until the files are quiet."""
        while (now := await self._next_scan()) == self._known:
            pass
        while (later := await self._next_scan()) != now:
            now = later
        before, self._known = self._known, now
        names = sorted(n for n in before.keys() | now.keys() if before.get(n) != now.get(n))
        for name in names:
            _forget_bytecode(name)
        return [os.path.relpath(name, self._folder) for name in names]

    async def _next_scan(self) -> dict[str, tuple[int, int]]:
        await asyncio.sleep(self._pause)
        return self._scan()

    def _scan(self) -> dict[str, tuple[int, int]]:
        began = time.monotonic()
        found = {}
        folders = [str(self._folder)]
        while folders:
            # A file or folder can disappear at any time.
            with contextlib.suppress(OSError), os.scandir(folders.pop()) as entries:
                for entry in entries:
                    if entry.name.startswith((".", "__pycache__", "node_modules")):
                        continue
                    with contextlib.suppress(OSError):
                        if entry.is_dir(follow_symlinks=False):
                            if not os.path.exists(f"{entry.path}/pyvenv.cfg"):
                                folders.append(entry.path)
                        elif entry.name.endswith(_SUFFIXES):
                            stat = entry.stat()
                            found[entry.path] = (stat.st_mtime_ns, stat.st_size)
        # A large or slow folder must not keep the computer busy.
        self._pause = max(_PAUSE, 10 * (time.monotonic() - began))
        return found


def _forget_bytecode(name: str) -> None:
    """Python trusts its cache when the second of the change and the size are the
    same, so it would miss a quick edit such as `1` to `2`."""
    if name.endswith(".py"):
        with contextlib.suppress(OSError):
            os.unlink(importlib.util.cache_from_source(name))


def _main(fd: str, parent: str, target: str, host: str, cert: str, key: str, sql: str = "") -> int:
    """The process of one version."""
    _native.end_with_parent()
    # Windows: a venv's python.exe starts the real Python, so the parent PID is
    # not ours. The end of the link tells us that the parent is gone instead.
    if not osfs.WINDOWS and os.getppid() != int(parent):
        return 1
    with socket.socket(fileno=int(fd)) as link, link.makefile("rw") as lines:
        link.set_inheritable(False)

        def tell(text: str) -> None:
            lines.write(f"{text}\n")
            lines.flush()

        folder = str(folder_of(target).resolve())
        try:
            app = load_app(target)
            database = app._config.database
            if database is not None and database.kind == "postgres":
                migrate(app, Path(folder), "dev")
            path = docs_path(target)
            if is_outdated(app, path):
                write_docs(app, path)
                print(f"wrote  {path}", flush=True)
        except CliError as error:
            print(f"error: {error}", file=sys.stderr)
            return 1
        except Exception as error:
            _print_error(error, folder)
            return 1
        tell("loaded")
        wanted = lines.readline().split()[1:]
        server_settings = app._config.server
        port = int(wanted[0]) if wanted else server_settings.port

        async def serve() -> None:
            from vector2.data.query_observer import Observer

            async with app._serve(
                host or server_settings.host, port, cert, key, None,
                query_observer=Observer(log=True) if sql == "--sql" else None,
            ) as server:
                loop = asyncio.get_running_loop()
                for sig in (signal.SIGTERM, signal.SIGINT):
                    try:
                        loop.add_signal_handler(sig, server.stop)
                    except NotImplementedError:  # Windows loops cannot watch signals
                        pass
                tell(f"ready {server.port}")
                if osfs.WINDOWS:
                    _watch_link(lines, loop, server.stop)
                    asyncio.ensure_future(osfs.wake_for_signals())
                await server.finished()

        try:
            asyncio.run(serve(), loop_factory=osfs.selector_loop_factory(server_settings.loop))
        except Exception as error:
            # The engine says this, not the app.
            if isinstance(error, OSError) and str(error).startswith("cannot listen on"):
                print(f"error: {error}. Choose another with --port", file=sys.stderr)
            else:
                _print_error(error, folder)
            return 1
    return 0


def _watch_link(lines, loop: asyncio.AbstractEventLoop, stop) -> None:
    """Windows only: stops the server when the parent says `stop`, or when its end
    of the link closes (the parent died). Ctrl+Break also stops it, as it does
    for the parent. Linux uses the parent's signals and the orphan check."""
    signal.signal(signal.SIGBREAK, lambda *_: loop.call_soon_threadsafe(stop))

    def read() -> None:
        with contextlib.suppress(OSError, ValueError):
            while (line := lines.readline()) and line.strip() != "stop":
                pass
        with contextlib.suppress(RuntimeError):  # the loop may be closed already
            loop.call_soon_threadsafe(stop)

    threading.Thread(target=read, name="vector-dev-link", daemon=True).start()


def _print_error(error: Exception, folder: str) -> None:
    """Leaves out the part of the traceback before the app's own code."""
    trace = error.__traceback__
    while trace:
        file = trace.tb_frame.f_code.co_filename
        if file.startswith(folder) and "site-packages" not in file:
            break
        trace = trace.tb_next
    if trace is None and not isinstance(error, SyntaxError):
        trace = error.__traceback__  # a SyntaxError names its place itself
    print_exception(error, trace)


if __name__ == "__main__":
    try:
        sys.exit(_main(*sys.argv[1:]))
    except KeyboardInterrupt:  # Ctrl+C reaches the version too; it stops quietly
        sys.exit(0)
