"""A lock that the database took and whose confirmation came too late is given back: the
caller got an error, so nobody else would ever let it go before its time is up. A proxy
holds back the answer to COMMIT, as a slow disk or a copy that hangs does."""

import asyncio
import os
import subprocess
import tomllib

import pytest

from vector2 import App, command, unit

pytest.importorskip("vector2.locks")
CONFIG = os.environ.get("VECTOR2_TEST_DB_CONFIG", "")
if not CONFIG:
    pytest.skip("VECTOR2_TEST_DB_CONFIG is not set", allow_module_level=True)

from vector2.locks import Locks  # noqa: E402

WHERE = tomllib.loads(CONFIG)
HOST, PORT = WHERE["host"], WHERE.get("port", 5432)


def sql(text: str, database: str | None = None) -> str:
    command_line = ["psql", "-h", HOST, "-p", str(PORT), "-U", WHERE["user"], "-d", database or WHERE["name"], "-tAc", text]
    return subprocess.run(command_line, capture_output=True, text=True, check=True).stdout.strip()


class Late:
    """Hands everything on; while `holding`, what follows a COMMIT waits for `seconds`."""

    def __init__(self) -> None:
        self.holding, self.held, self.seconds, self.tasks = False, 0, 2.5, set()

    async def __aenter__(self):
        self.server = await asyncio.start_server(self._client, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]
        return self

    async def __aexit__(self, *_):
        self.server.close()
        for task in self.tasks:
            task.cancel()

    async def _client(self, reader, writer):
        self.tasks.add(asyncio.current_task())
        from_base, to_base = await asyncio.open_connection(HOST, PORT)
        wait = [0.0]
        loop = asyncio.get_running_loop()

        async def up():
            while data := await reader.read(65536):
                if self.holding and b"COMMIT\0" in data:
                    wait[0], self.holding = loop.time() + self.seconds, False
                    self.held += 1
                to_base.write(data)
            to_base.close()

        async def down():
            while data := await from_base.read(65536):
                await asyncio.sleep(max(0.0, wait[0] - loop.time()))
                writer.write(data)

        await asyncio.gather(up(), down(), return_exceptions=True)


@unit(path="/p")
class Work:
    locks: Locks

    @command(path="/take", public=True)
    async def take(self) -> str:
        async with self.locks.hold("report", seconds=6):
            return "done"


@pytest.fixture
def database():
    name = f"late_commit_{os.getpid()}"
    sql(f"CREATE DATABASE {name}")
    sql("CREATE TABLE v2_locks (id text PRIMARY KEY, token text, lease_until timestamptz, fence bigint NOT NULL)", name)
    yield name
    sql(f"DROP DATABASE {name} WITH (FORCE)")


async def test_a_lock_that_was_confirmed_too_late_is_given_back(serving, database):
    async with Late() as late:
        entry = "\n".join(line for line in CONFIG.splitlines() if line.split("=")[0].strip() not in ("host", "port", "name"))
        config = ('[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "postgres", "locks"]\n[locks]\nglobal = true\n'
                  f'[db]\n{entry}\nhost = "127.0.0.1"\nport = {late.port}\nname = "{database}"\n')
        async with serving(App(Work, config=config)) as (client, _):
            first = await client.call("POST", "/p/take")
            assert first.status == 200, first.text
            late.holding = True
            refused = await client.call("POST", "/p/take")
            assert refused.status == 503 and late.held == 1, refused.text
            # The database took it: without the repair it is held for the whole 6 seconds.
            assert sql("SELECT fence FROM v2_locks", database) == "2"
            async with asyncio.timeout(4):
                while (again := await client.call("POST", "/p/take")).status == 409:
                    await asyncio.sleep(0.1)
            assert again.status == 200, again.text
