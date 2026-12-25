"""Test certificate and an independent HTTP/3 client (curl)."""

import asyncio
import inspect
import itertools
import json
import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

import pytest

from vector2.core.osfs import selector_loop_factory


def _symlinks_allowed() -> bool:
    """Windows lets only some users create symbolic links (Developer Mode or the privilege)."""
    import tempfile

    with tempfile.TemporaryDirectory() as folder:
        try:
            os.symlink(folder, os.path.join(folder, "probe"), target_is_directory=True)
        except OSError:
            return False
    return True


SYMLINKS = pytest.mark.skipif(
    not _symlinks_allowed(),
    reason="this user cannot create symbolic links (on Windows: Developer Mode or the symlink privilege)",
)


@dataclass(frozen=True)
class Reply:
    status: int
    body: str

    @property
    def json(self):
        return json.loads(self.body)

    @property
    def error(self):
        return self.json["error"]["code"]


@dataclass(frozen=True)
class Tls:
    cert: str
    key: str

    @property
    def files(self):
        return {"cert": self.cert, "key": self.key}

    def curl(self, port, path, *options, token=None):
        auth = ["-H", f"Authorization: Bearer {token}"] if token else []
        return [
            *("curl", "-s", "--http3-only", "--max-time", "20", "--cacert", self.cert),
            *("--resolve", f"localhost:{port}:127.0.0.1"),
            *(*auth, *options, f"https://localhost:{port}{path}"),
        ]

    async def start(self, port, path, *options, token=None):
        """Starts curl and returns the process."""
        return await asyncio.create_subprocess_exec(
            *self.curl(port, path, *options, token=token),
            stdout=asyncio.subprocess.PIPE,
        )

    async def get(self, port, path, token=None):
        process = await self.start(port, path, "-w", "\n%{http_code}", token=token)
        out, _ = await process.communicate()
        body, _, status = out.decode().rpartition("\n")
        return Reply(int(status), body)


@pytest.fixture(scope="session")
def tls(tmp_path_factory):
    if sys.platform == "win32":
        pytest.skip("curl --http3 is not available on Windows runners")
    directory = tmp_path_factory.mktemp("tls")
    cert, key = str(directory / "cert.pem"), str(directory / "key.pem")
    subprocess.run(
        [
            *("openssl", "req", "-x509", "-newkey", "ec", "-nodes", "-days", "2"),
            *("-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=localhost"),
            *("-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", cert),
        ],
        check=True,
        capture_output=True,
    )
    return Tls(cert, key)


@pytest.fixture(scope="session")
def postgres():
    """A PostgreSQL server for this run. The values of `[database]`.

    VECTOR_TEST_POSTGRES_PORT (with _HOST, _USER, _PASSWORD) points the run at a server that is
    already up, such as the PostGIS container from scripts/test-servers.sh geo.
    VECTOR_TEST_POSTGRES=skip skips these tests, for machines without PostgreSQL (Windows CI)."""
    if os.environ.get("VECTOR_TEST_POSTGRES") == "skip":
        pytest.skip("VECTOR_TEST_POSTGRES=skip: no PostgreSQL on this machine")
    if os.environ.get("VECTOR_TEST_POSTGRES_PORT"):
        yield {
            "name": "postgres",
            "host": os.environ.get("VECTOR_TEST_POSTGRES_HOST", "127.0.0.1"),
            "user": os.environ["VECTOR_TEST_POSTGRES_USER"],
            "port": int(os.environ["VECTOR_TEST_POSTGRES_PORT"]),
            "password": os.environ["VECTOR_TEST_POSTGRES_PASSWORD"],
        }
        return
    command = ["sh", Path(__file__).with_name("postgres.sh")]
    pipe = subprocess.PIPE
    with subprocess.Popen(command, stdin=pipe, stdout=pipe, text=True) as server:
        words = server.stdout.readline().split()
        if words[:1] != ["ready"]:
            pytest.fail("these tests need PostgreSQL, see tests/postgres.sh", pytrace=False)
        yield {"name": "postgres", "user": "vector", "port": int(words[1]), "password": words[2]}


_numbers = itertools.count()


@pytest.fixture(autouse=True)
def no_framework_tables(monkeypatch):
    """A real app has the tables of the features that it imports. Here all tests share one
    process, so without this one test file would add tables to the migrations of another."""
    if (catalog := sys.modules.get("vector2.data.migrate.catalog")) is not None:
        monkeypatch.setattr(catalog, "FRAMEWORK_MODELS", ())


@pytest.fixture
def database(postgres):
    """An empty database for one test."""
    from vector2.config.settings import Config
    from vector2.data.db import open_db

    name = f"test_{next(_numbers)}"

    async def create():
        async with open_db(Config({"database": postgres}).database) as db:
            await db._run(f"CREATE DATABASE {name}", [])

    asyncio.run(create(), loop_factory=selector_loop_factory())
    return postgres | {"name": name}


def pytest_configure(config):
    config.addinivalue_line(
        "markers",
        "subprocess_loop: on Windows, run the test in a Proactor loop, which can start subprocesses",
    )


@pytest.hookimpl(tryfirst=True)
def pytest_pyfunc_call(pyfuncitem):
    """Runs `async def` tests, each in its own event loop."""
    if not inspect.iscoroutinefunction(pyfuncitem.obj):
        return None
    names = pyfuncitem._fixtureinfo.argnames
    # Windows' Selector loop cannot start subprocesses, so such tests get the Proactor loop.
    # Everything else keeps the loop the engine uses.
    proactor = sys.platform == "win32" and pyfuncitem.get_closest_marker("subprocess_loop") is not None
    factory = asyncio.ProactorEventLoop if proactor else selector_loop_factory()
    asyncio.run(pyfuncitem.obj(**{name: pyfuncitem.funcargs[name] for name in names}), loop_factory=factory)
    return True


async def until(check, seconds=10):
    """Waits until `check()` is true."""
    async with asyncio.timeout(seconds):
        while not check():
            await asyncio.sleep(0.002)


class Replica:
    """Two real servers. Only fixture controls use the administrator account."""

    def __init__(self, process, main, port, password):
        import secrets

        self.process = process
        self.primary = dict(name="postgres", user="vector", port=int(main), password=secrets.token_hex(16))
        self.port = int(port)
        self.standby = f"127.0.0.1:{port}"
        self._admin = dict(name="postgres", user="vector_admin", port=int(main), password=password)

    async def sql(self, sql, standby=False):
        """Run one trusted control statement on either server."""
        from vector2.config.settings import Config
        from vector2.data.db import open_db

        settings = self._admin | ({"port": self.port} if standby else {})
        async with open_db(Config({"database": settings}).database) as db:
            rows, _ = await db._run(sql, [])
            return rows

    async def _control(self, action):
        self.process.stdin.write(action + "\n")
        self.process.stdin.flush()
        async with asyncio.timeout(15):
            assert await asyncio.to_thread(self.process.stdout.readline) == "ok\n"

    async def _wait(self, predicate):
        async with asyncio.timeout(10):
            while not (await self.sql(f"SELECT ({predicate}) AS ready", standby=True))[0]["ready"]:
                await asyncio.sleep(0.05)

    async def sync(self):
        """Wait for WAL streaming and replay up to the primary's current position."""
        lsn = (await self.sql("SELECT pg_current_wal_flush_lsn()::text AS lsn"))[0]["lsn"]
        await self._wait(f"pg_last_wal_replay_lsn() >= '{lsn}'::pg_lsn AND "
                         "EXISTS (SELECT FROM pg_stat_wal_receiver WHERE status='streaming')")

    async def pause(self):
        """Pause WAL replay but continue receiving records."""
        await self.sql("SELECT pg_wal_replay_pause() IS NULL", standby=True)
        await self._wait("pg_get_wal_replay_pause_state() = 'paused'")

    async def resume(self):
        """Resume replay and wait until caught up."""
        await self.sql("SELECT pg_wal_replay_resume() IS NULL", standby=True)
        await self.sync()

    async def stop(self):
        """Stop the standby, leaving the primary running."""
        await self._control("stop")

    async def restart(self):
        """Start the standby on its original port."""
        await self._control("restart")
        await self.sync()

    async def disconnect(self):
        """Stop the WAL receiver while the standby remains queryable."""
        await self._control("disconnect")
        await self._wait("NOT EXISTS (SELECT FROM pg_stat_wal_receiver)")

    async def reconnect(self):
        """Restore streaming and wait for replay."""
        await self._control("reconnect")
        await self.sync()


@pytest.fixture
def replica():
    """An isolated primary and physical standby with an ordinary application login."""
    if os.environ.get("VECTOR_TEST_POSTGRES") == "skip":
        pytest.skip("VECTOR_TEST_POSTGRES=skip: no PostgreSQL on this machine")
    command = ["sh", Path(__file__).with_name("replica.sh")]
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as server:
        words = server.stdout.readline().split()
        if words[:1] != ["ready"]:
            pytest.fail("standby failed to start, see tests/replica.sh", pytrace=False)
        pair = Replica(server, *words[1:])

        async def prepare():
            await pair.sql(f"CREATE ROLE vector LOGIN PASSWORD '{pair.primary['password']}'")
            await pair.sql("GRANT CREATE ON SCHEMA public TO vector")
            await pair.sync()

        asyncio.run(prepare(), loop_factory=selector_loop_factory())
        yield pair
