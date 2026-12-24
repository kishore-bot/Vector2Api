"""`vector dev`: hot reload and the local certificate."""

import asyncio
import contextlib
import ctypes
import datetime
import os
import re
import signal
import socket
import stat
import subprocess
import sys
from ctypes import wintypes
from pathlib import Path

import pytest

from vector2 import _native
from vector2.api.certificate import dev_certificate, trusted_for
from vector2.cli.dev import Files

WINDOWS = sys.platform == "win32"
SECOND = 1_700_000_000 * 10**9
VECTOR = str(Path(sys.executable).with_name("vector.exe" if WINDOWS else "vector"))
# Windows has no SIGTERM or SIGINT for another process. Ctrl+Break reaches the
# group of a process created in its own group, and `vector dev` handles it.
STOP_SIGNAL = signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGTERM
NEW_GROUP = subprocess.CREATE_NEW_PROCESS_GROUP if WINDOWS else 0
pytestmark = pytest.mark.subprocess_loop
APP = """\
import asyncio
import contextlib
from collections.abc import AsyncIterator
from vector2 import App, query, unit

@unit
class Shop:
    @query(public=True)
    async def word(self) -> str:
        return "one"

    @query(public=True)
    async def slow(self, seconds: float) -> str:
        print("slow begins", flush=True)
        await asyncio.sleep(seconds)
        return "done"

class Store: ...

async def store() -> AsyncIterator[Store]:
    yield Store()
    print("store closed", flush=True)

app = App(Shop, provide=[store])
"""


if WINDOWS:
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)

    class _Entry(ctypes.Structure):
        _fields_ = [
            ("size", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
            ("heap", ctypes.c_size_t), ("module", wintypes.DWORD), ("threads", wintypes.DWORD),
            ("parent", wintypes.DWORD), ("priority", wintypes.LONG), ("flags", wintypes.DWORD),
            ("exe", wintypes.WCHAR * 260),
        ]

    def _process_table() -> dict[int, int]:
        """Every process as {pid: parent pid}, from a Toolhelp snapshot."""
        snapshot = kernel.CreateToolhelp32Snapshot(0x2, 0)  # TH32CS_SNAPPROCESS
        table, entry = {}, _Entry(size=ctypes.sizeof(_Entry))
        found = kernel.Process32FirstW(snapshot, ctypes.byref(entry))
        while found:
            table[entry.pid] = entry.parent
            found = kernel.Process32NextW(snapshot, ctypes.byref(entry))
        kernel.CloseHandle(snapshot)
        return table

    def _descendants(pid: int) -> list[int]:
        """Every process under `pid`, except `pid` itself."""
        table = _process_table()
        below, grew = {pid}, True
        while grew:
            grew = False
            for child, parent in table.items():
                if parent in below and child not in below:
                    below.add(child)
                    grew = True
        below.discard(pid)
        return sorted(below)

    def _leaves(pid: int) -> list[int]:
        """The processes under `pid` that have no child: the app itself."""
        below = _descendants(pid)
        parents = {p for p in _process_table().values()}
        return [p for p in below if p not in parents]


def _children(pid: int) -> list[int]:
    """The app's process: on Windows the leaf under the launcher, since a venv's
    python.exe starts the real Python."""
    if WINDOWS:
        return _leaves(pid)
    return [int(Path(f"/proc/{pid}/task/{pid}/children").read_text().split()[0])]


class Dev:
    """A running `vector dev` and what it prints."""

    def __init__(self, folder: Path, process: asyncio.subprocess.Process):
        self.file = folder / "app.py"
        self.cert = folder / ".vector/cert.pem"
        self.process = process
        self.seen: list[str] = []
        self.port = 0
        self.edits = 0

    async def until(self, text: str) -> str:
        """The next line with `text`."""
        async with asyncio.timeout(15):
            while line := (await self.process.stdout.readline()).decode():
                self.seen.append(line)
                if text in line:
                    if found := re.search(r"^ready .*localhost:(\d+) ", line):
                        self.port = int(found[1])
                    return line
                if "Nothing is running" in line:
                    break
        raise AssertionError(f"no {text!r} in {''.join(self.seen)}")

    def edit(self, old: str, new: str) -> None:
        text = self.file.read_text()
        assert old in text
        self.file.write_text(text.replace(old, new))
        # Always within one second, so that Python's own cache is put to the test.
        # Windows keeps 100 ns steps, so each edit is 1 µs later than the last.
        self.edits += 1
        os.utime(self.file, ns=(SECOND, SECOND + self.edits * 1000))

    async def get(self, path: str) -> tuple[int, bytes]:
        url = f"https://localhost:{self.port}{path}"
        call = asyncio.to_thread(_native.call, "GET", url, [], b"", self.cert, 10)
        status, _, body = await call
        return status, body

    async def child(self) -> int:
        return _children(self.process.pid)[0]


@pytest.fixture
def dev(tmp_path):
    """Runs a test body against `vector dev`, and always stops it."""

    async def run(body, source=APP, *options):
        (tmp_path / "app.py").write_text(source)
        os.utime(tmp_path / "app.py", ns=(SECOND, SECOND))
        # With Python's cache as usual, but not in the folders of the project.
        env = {**os.environ, "PYTHONPYCACHEPREFIX": str(tmp_path / ".cache")}
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        process = await asyncio.create_subprocess_exec(
            *(VECTOR, "dev", "--port", "0", *options),
            cwd=tmp_path,
            env=env,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
            creationflags=NEW_GROUP,
        )
        try:
            await body(Dev(tmp_path, process))
        finally:
            if process.returncode is None:
                process.send_signal(STOP_SIGNAL)
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    raise

    return run


def gone(pid: int) -> bool:
    if WINDOWS:
        handle = kernel.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        if not handle:
            return True
        try:
            return kernel.WaitForSingleObject(handle, 0) == 0
        finally:
            kernel.CloseHandle(handle)
    try:
        return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] == "Z"
    except OSError:
        return True


async def test_an_edit_is_served(dev, tmp_path):
    async def body(it):
        await it.until("ready")
        assert await it.get("/shop/word") == (200, b'"one"')
        port = it.port
        # Same length and same second: Python's own cache would miss it.
        for old, new in (("one", "two"), ("two", "six"), ("six", "ten")):
            it.edit(f'"{old}"', f'"{new}"')
            assert "app.py" in await it.until("change")
            await it.until("ready")
            assert await it.get("/shop/word") == (200, f'"{new}"'.encode())
        assert it.port == port

    await dev(body)


async def test_broken_code_keeps_the_old_version(dev):
    async def body(it):
        await it.until("ready")
        it.edit('return "one"', 'retrn "one"')
        await it.until("SyntaxError")
        await it.until("The version before this one is still running")
        assert not any("cli/load.py" in line for line in it.seen), it.seen
        assert await it.get("/shop/word") == (200, b'"one"')
        it.edit('retrn "one"', 'return "two"')
        await it.until("ready")
        assert await it.get("/shop/word") == (200, b'"two"')

    await dev(body)


async def test_it_waits_when_the_first_start_fails(dev):
    async def body(it):
        await it.until("error: Shop.word needs a known caller")
        await it.until("Nothing is running. Waiting for a change")
        it.edit("@query\n", "@query(public=True)\n")
        await it.until("ready")
        assert await it.get("/shop/word") == (200, b'"one"')

    await dev(body, APP.replace("@query(public=True)\n    async def word", "@query\n    async def word"))


async def test_a_failure_while_starting(dev):
    async def body(it):
        await it.until("ready")
        it.edit("    yield Store()", "    raise OSError('no database')\n    yield Store()")
        await it.until("OSError: no database")
        await it.until("Nothing is running")
        assert not any("asyncio/runners.py" in line for line in it.seen), it.seen
        it.edit("raise OSError('no database')", "pass")
        await it.until("ready")

    await dev(body)


async def test_a_port_in_use(dev):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
        other.bind(("127.0.0.1", 0))
        port = other.getsockname()[1]

        async def body(it):
            await it.until("Choose another with --port")
            await it.until("Nothing is running")
            assert len(it.seen) == 2 and f"127.0.0.1:{port}" in it.seen[0], it.seen

        await dev(body, APP, "--port", str(port))


async def test_a_reload_lets_requests_finish_but_not_for_ever(dev):
    async def body(it):
        await it.until("ready")
        quick = asyncio.create_task(it.get("/shop/slow?seconds=0.9"))
        await it.until("slow begins")
        it.edit('"one"', '"two"')
        assert await quick == (200, b'"done"')
        await it.until("ready")
        endless = asyncio.create_task(it.get("/shop/slow?seconds=60"))
        await it.until("slow begins")
        it.edit('"two"', '"six"')
        async with asyncio.timeout(5):
            await it.until("ready")
        assert await it.get("/shop/word") == (200, b'"six"')
        with pytest.raises(OSError):
            status, _ = await endless
            assert status >= 500
            raise OSError("cut off with an answer")

    await dev(body)


@pytest.mark.parametrize("sig", [signal.SIGINT, signal.SIGTERM] if not WINDOWS else [STOP_SIGNAL])
async def test_it_stops_with_its_app(dev, sig):
    async def body(it):
        await it.until("ready")
        child = await it.child()
        it.process.send_signal(sig if not WINDOWS else STOP_SIGNAL)
        await it.until("store closed")  # the app can clean up
        await it.until("stopped")
        assert await asyncio.wait_for(it.process.wait(), 10) == 0
        assert gone(child)

    await dev(body)


async def test_the_app_does_not_outlive_it(dev):
    async def body(it):
        await it.until("ready")
        child = await it.child()
        if WINDOWS:
            # Kill every process above the app, as a crash would. Windows cannot
            # send a signal the process handles, so the app sees its link close.
            for pid in [it.process.pid, *_descendants(it.process.pid)]:
                if pid != child:
                    with contextlib.suppress(OSError):
                        os.kill(pid, signal.SIGTERM)
        else:
            it.process.kill()
        async with asyncio.timeout(10):
            while not gone(child):
                await asyncio.sleep(0.01)
            await it.process.communicate()
        if not WINDOWS:
            assert it.process.returncode == -signal.SIGKILL

    await dev(body)


async def test_made_docs_stay_up_to_date(dev, tmp_path):
    async def body(it):
        await it.until("ready")
        assert not (tmp_path / "docs").exists()  # nobody asked for them
        subprocess.run([VECTOR, "docs"], cwd=tmp_path, check=True, capture_output=True)
        it.edit("async def word(self)", "async def word(self, size: int = 7)")
        await it.until(f"wrote  {Path('docs/api.md')}")  # the system's separator
        await it.until("ready")
        assert "default `7`" in (tmp_path / "docs/api.md").read_text()

    await dev(body)


async def test_which_files_count(tmp_path):
    for name in (".venv/a.py", ".git/a.py", "env/pyvenv.cfg", "env/a.py", "units/a.py", "gone.py"):
        (tmp_path / name).parent.mkdir(exist_ok=True)
        (tmp_path / name).write_text("1")
    files = Files(tmp_path)
    change = asyncio.create_task(files.changed())
    for name in (".venv/a.py", ".git/a.py", "env/a.py", "notes.txt", "__pycache__/a.py"):
        (tmp_path / name).parent.mkdir(exist_ok=True)
        (tmp_path / name).write_text("changed")
    await asyncio.sleep(0.7)
    assert not change.done()
    (tmp_path / "units/a.py").write_text("22")
    (tmp_path / "vector.toml").write_text("")
    (tmp_path / "gone.py").unlink()
    async with asyncio.timeout(5):
        # Paths come back with the system's separator: "/" on Linux, "\\" on Windows.
        assert [name.replace(os.sep, "/") for name in await change] == ["gone.py", "units/a.py", "vector.toml"]
        # A change during the start of a version is not lost.
        (tmp_path / "units/a.py").write_text("333")
        assert [name.replace(os.sep, "/") for name in await files.changed()] == ["units/a.py"]


def test_the_certificate(tmp_path):
    cert, key = dev_certificate(tmp_path)
    if not WINDOWS:  # Windows does not keep POSIX mode bits; the ACLs are its own
        assert stat.S_IMODE(key.stat().st_mode) == 0o600
        assert stat.S_IMODE(key.parent.stat().st_mode) == 0o700
    assert (tmp_path / ".vector/.gitignore").read_text() == "*\n"
    first = cert.read_text(), key.read_text()
    dev_certificate(tmp_path)
    assert (cert.read_text(), key.read_text()) == first
    old = datetime.datetime.now().timestamp() - 301 * 86400
    os.utime(cert, (old, old))
    dev_certificate(tmp_path)
    assert cert.read_text() != first[0] and key.read_text() != first[1]
    text = subprocess.run(
        ["openssl", "x509", "-in", cert, "-noout", "-checkend", str(364 * 86400)],
        capture_output=True,
        text=True,
    )
    assert text.returncode == 0, text.stdout


def test_the_certificate_is_trusted_only_for_this_computer(tmp_path):
    assert trusted_for(tmp_path, "https://localhost:8443") is None
    cert, _ = dev_certificate(tmp_path)
    for host in ("localhost", "127.0.0.1", "[::1]"):
        assert trusted_for(tmp_path, f"https://{host}:8443") == str(cert)
    assert trusted_for(tmp_path, "https://shop.example") is None
    assert trusted_for(tmp_path, "https://localhost.example") is None


async def test_sql_logging_renders_safe_summaries_after_reload(dev):
    source = """
from dataclasses import dataclass

from vector2 import App, Db, query, unit

@dataclass
class Selected:
    label: str
    bound: str

@unit
class Search:
    db: Db

    @query(public=True)
    async def rows(self) -> int:
        bound = "demo-bound"
        result = await self.db.sql(
            t"SELECT 'demo-literal' AS label, {bound} AS bound", Selected
        )
        return len(result)

app = App(Search, config={"database": {"kind": "sqlite", "name": ":memory:"}})
"""

    async def body(session):
        await session.until("ready")
        for run in range(2):
            assert await session.get("/search/rows") == (200, b"1")
            assert (await session.until("sql  ")).strip() == "sql  Search.rows sqlite SELECT"
            if run == 0:
                session.edit("demo-literal", "demo-edit")
                await session.until("ready")
        assert not any("demo-" in line for line in session.seen)

    await dev(body, source, "--sql")
