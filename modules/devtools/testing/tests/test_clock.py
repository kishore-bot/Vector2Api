"""The clock that a test moves. Needs the modules `testing`, `sqlite`, `jobs` and
`login` installed."""

import asyncio
import http.client
import importlib.util
import json
import sqlite3
import ssl
import sys
from datetime import UTC, datetime, timedelta

import pytest

from vector2 import _engine
from vector2.clock import Clock
from vector2.testing import Client, JobFailed

APP = '''
from datetime import datetime

from vector2 import App, Caller, command, query, unit
from vector2.clock import Clock
from vector2.db import Model, add, cached, db, find, key, now
from vector2.jobs import job

RAN: list = []


class Note(Model):
    id: int = key()
    text: str
    made: datetime = now()


@unit(path="/")
class Notes:
    clock: Clock

    @db
    def add_one(self, text: str) -> Note:
        return add(Note(text=text))

    @cached(seconds=600)
    @db
    def all(self) -> list[Note]:
        return find(Note)

    @command(public=True)
    async def write(self, text: str) -> Note:
        return await self.add_one(text)

    @query(public=True)
    async def read(self) -> list[Note]:
        return await self.all()

    @query(public=True)
    async def today(self) -> datetime:
        return self.clock.now()

    @job(retries=1)
    async def remind(self, text: str) -> None:
        RAN.append(text)

    @job(retries=1)
    async def broken(self) -> None:
        raise ValueError("no")

    @job(every="1h")
    async def hourly(self) -> None:
        RAN.append("hourly")

    @command(public=True)
    async def remind_later(self, text: str) -> str:
        return await self.remind.options(after="2d").later(text)

    @command(public=True)
    async def put_broken(self) -> str:
        return await self.broken.later()

    @query(allow="notes:read")
    async def secret(self) -> str:
        return "yes"


def make(**more):
    return App(Notes, **more)
'''

SETTINGS = """[server]
http_tcp = true
[modules]
use = ["db", "sqlite", "testing", "jobs", "login"]
[db]
kind = "sqlite"
name = "app_test.db"
[login]
sign_up = true
tenant = "acme"
permissions = ["notes:read"]
access = "15m"
"""


def loaded(folder):
    (folder / "vector.toml").write_text(SETTINGS, encoding="utf-8")
    (folder / "notes_app.py").write_text(APP, encoding="utf-8")
    spec = importlib.util.spec_from_file_location(f"notes_app_{folder.name}", folder / "notes_app.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def near(value: datetime, days: float) -> bool:
    return abs(value - datetime.now(UTC) - timedelta(days=days)) < timedelta(minutes=2)


def test_the_app_reads_the_time_of_the_test_and_loses_it_after(tmp_path):
    app = loaded(tmp_path)

    async def main():
        async with Client(app.make) as client:
            assert near(await client.call(app.Notes.today), 0)
            client.clock.move(days=3)
            client.clock.move(hours=24)
            assert near(await client.call(app.Notes.today), 4)
            assert near((await client.call(app.Notes.write, "x")).made, 4)
            client.clock.set(datetime(2031, 5, 1, 12, tzinfo=UTC))
            assert (await client.call(app.Notes.today)).year == 2031
            with pytest.raises(TypeError):
                client.clock.set(datetime(2031, 5, 1))
        assert near(Clock().now(), 0)
        with pytest.raises(RuntimeError):
            client.clock.move(days=1)

    asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)


def test_a_kept_answer_ends_when_the_clock_passes_its_seconds(tmp_path):
    app = loaded(tmp_path)

    async def main():
        async with Client(app.make) as client:
            assert await client.call(app.Notes.read) == []
            # Behind the back of the app, so only the end of the answer shows it.
            with sqlite3.connect(tmp_path / "app_test.db") as other:
                names = [row[0] for row in other.execute("SELECT name FROM sqlite_master WHERE type = 'table'")]
                table = next(name for name in names if name.startswith("note"))
                other.execute(f"INSERT INTO {table} (text, made) VALUES ('y', '2026-01-01T00:00:00.000000Z')")
            other.close()
            assert await client.call(app.Notes.read) == []
            client.clock.move(minutes=11)
            assert [one.text for one in await client.call(app.Notes.read)] == ["y"]

    asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)


def test_jobs_are_due_and_tried_again_by_the_clock_of_the_test(tmp_path):
    app = loaded(tmp_path)

    async def main():
        async with Client(app.make) as client:
            app.RAN.clear()
            await client.run_jobs()
            app.RAN.clear()
            await client.call(app.Notes.remind_later, "call")
            assert await client.run_jobs() == []
            client.clock.move(days=3)
            done = [one.name for one in await client.run_jobs()]
            assert sorted(done) == ["Notes.hourly", "Notes.remind"]
            assert sorted(app.RAN) == ["call", "hourly"]
            await client.call(app.Notes.put_broken)
            with pytest.raises(JobFailed) as first:
                await client.run_jobs()
            assert [one.outcome for one in first.value.runs] == ["retry"]
            assert await client.run_jobs() == []
            client.clock.move(hours=1)
            with pytest.raises(JobFailed) as second:
                await client.run_jobs()
            assert ("Notes.broken", "dead") in [(one.name, one.outcome) for one in second.value.runs]

    asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)


_TLS = ssl.create_default_context()
_TLS.check_hostname = False
_TLS.verify_mode = ssl.CERT_NONE


def ask(port: int, method: str, path: str, body=None, token: str = "") -> tuple[int, dict]:
    connection = http.client.HTTPSConnection("127.0.0.1", port, context=_TLS, timeout=10)
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    try:
        connection.request(method, path, None if body is None else json.dumps(body), headers)
        answer = connection.getresponse()
        return answer.status, json.loads(answer.read() or b"{}")
    finally:
        connection.close()


def test_a_token_and_a_session_end_by_the_clock_of_the_test(tmp_path):
    """The routes of a real server, because a client verifies no token."""
    app = loaded(tmp_path)

    async def main():
        async with Client(app.make):
            pass
        made = app.make()
        _engine.test_run(True)
        try:
            async with made.serve(port=0) as server:
                user = {"username": "ada@example.com", "password": "a long enough password 1"}
                call = lambda *args, **more: asyncio.to_thread(ask, server.port, *args, **more)
                status, body = await call("POST", "/auth/sign-up", user)
                assert status < 300, body
                status, tokens = await call("POST", "/auth/login", user)
                assert status == 200, tokens
                access, refresh = tokens["access_token"], tokens["refresh_token"]
                for _ in range(2):
                    assert (await call("GET", "/secret", token=access))[0] == 200
                assert _engine.test_clock(16 * 60 * 1_000_000)
                assert (await call("GET", "/secret", token=access))[0] == 401
                status, renewed = await call("POST", "/auth/refresh", {"refresh_token": refresh})
                assert status == 200, renewed
                assert (await call("GET", "/secret", token=renewed["access_token"]))[0] == 200
                assert _engine.test_clock(40 * 24 * 3600 * 1_000_000)
                status, body = await call("POST", "/auth/refresh", {"refresh_token": renewed["refresh_token"]})
                # The answer of login for a session that ended.
                assert status == 403, body
        finally:
            _engine.test_run(False)

    asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)
