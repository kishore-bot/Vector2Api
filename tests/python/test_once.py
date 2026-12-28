"""`@command(once=True)`: a request with an `Idempotency-Key` runs once.

Needs the modules db and sqlite, which the switch of the `only` tests
says are built; the database is a new file in the folder of the test."""

import asyncio
import base64
import contextlib
import importlib
import os
import sqlite3
import subprocess
import sys
import types
from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Protocol

import pytest

from conftest import file_app, make_tables
from vector2 import (
    App, Caller, Created, Header, Inject, Reply, SetCookie, command, contract, provider, unit,
)
from vector2.errors import NotFound, StartupError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key, once  # noqa: E402

TOKENS = {
    "one": Caller("acme", "u1", ("notes:write",)),
    "two": Caller("acme", "u2", ("notes:write",)),
    "far": Caller("globex", "u1", ("notes:write",)),
    "none": Caller("acme", "u3"),
}


class OnceNote(Model, tenant=True):
    id: int = key()
    tenant_id: str
    text: str


@dataclass(frozen=True, slots=True)
class NewNote:
    text: str


@unit
class Notes:
    @db
    def put(self, text: str) -> OnceNote:
        return add(OnceNote(text=text))

    @db
    def held(self) -> list[OnceNote]:
        return find(OnceNote, order=OnceNote.id, limit=100)

    @command(path="/", once=True, allow="notes:write")
    async def write(self, new: NewNote) -> OnceNote:
        made = await self.put(new.text)
        if new.text == "fail":
            raise NotFound("after the write")
        # Time for a second request with the same key to arrive.
        await asyncio.sleep(0.05)
        return made

    @command(allow="notes:write")
    async def all(self) -> list[OnceNote]:
        return await self.held()


def _config(tmp_path, more: str = "") -> str:
    return (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/once_test.db"\n{more}'
    )


async def _app(tmp_path, more: str = "", units: tuple = (Notes,)) -> App:
    config = _config(tmp_path, more)
    await make_tables(App(*units, tokens=TOKENS, config=config), tmp_path)
    return App(*units, tokens=TOKENS, config=config)


async def _file_app(tmp_path) -> App:
    """Made from a file of the folder, so that it reads the secrets there."""
    await make_tables(file_app(tmp_path, _config(tmp_path), Signed, tokens=TOKENS), tmp_path)
    return file_app(tmp_path, _config(tmp_path), Signed, tokens=TOKENS)


def _with(client, token: str, key: str | None = None) -> dict:
    headers = client.bearer(token)
    if key is not None:
        headers["idempotency-key"] = key
    return headers


async def _texts(client, token: str) -> list[str]:
    reply = await client.call("POST", "/notes/all", headers=_with(client, token))
    return [note["text"] for note in reply.json]


async def test_the_same_key_gives_the_first_answer_and_nothing_runs(serving, tmp_path):
    async with serving(await _app(tmp_path)) as (client, _):
        first = await client.call("POST", "/notes", {"text": "a"}, _with(client, "one", "k1"))
        again = await client.call("POST", "/notes", {"text": "a"}, _with(client, "one", "k1"))
        assert (first.status, again.status) == (200, 200)
        assert again.body == first.body
        assert await _texts(client, "one") == ["a"]

        other = await client.call("POST", "/notes", {"text": "b"}, _with(client, "one", "k1"))
        assert (other.status, other.error) == (422, "E_IDEMPOTENCY_KEY")

        # Without a key, as before.
        await client.call("POST", "/notes", {"text": "a"}, _with(client, "one"))
        assert await _texts(client, "one") == ["a", "a"]


async def test_a_key_belongs_to_one_caller(serving, tmp_path):
    async with serving(await _app(tmp_path)) as (client, _):
        mine = await client.call("POST", "/notes", {"text": "mine"}, _with(client, "one", "k"))
        theirs = await client.call("POST", "/notes", {"text": "mine"}, _with(client, "two", "k"))
        far = await client.call("POST", "/notes", {"text": "mine"}, _with(client, "far", "k"))
        assert [mine.status, theirs.status, far.status] == [200, 200, 200]
        assert len({mine.json["id"], theirs.json["id"], far.json["id"]}) == 3

        # A stored answer never goes to who may not call the route.
        for token, status in (("none", 403), ("wrong", 401)):
            reply = await client.call("POST", "/notes", {"text": "mine"}, _with(client, token, "k"))
            assert reply.status == status
        reply = await client.call("POST", "/notes", {"text": "mine"}, {"idempotency-key": "k"})
        assert reply.status == 401


async def test_two_at_once_run_once_and_a_failure_keeps_the_key_free(serving, tmp_path):
    async with serving(await _app(tmp_path)) as (client, _):
        headers = _with(client, "one", "k2")
        replies = await asyncio.gather(*(client.call("POST", "/notes", {"text": "twice"}, headers) for _ in range(2)))
        assert [reply.status for reply in replies] == [200, 200]
        assert replies[0].body == replies[1].body
        assert await _texts(client, "one") == ["twice"]

        headers = _with(client, "one", "k3")
        failed = await client.call("POST", "/notes", {"text": "fail"}, headers)
        assert failed.status == 404
        done = await client.call("POST", "/notes", {"text": "after"}, headers)
        assert done.status == 200
        assert await _texts(client, "one") == ["twice", "after"]


async def test_a_bad_key_and_a_large_answer_are_refused(serving, tmp_path):
    async with serving(await _app(tmp_path, "[limits]\nonce_answer_bytes = 80\n")) as (client, _):
        bad = await client.call("POST", "/notes", {"text": "a"}, _with(client, "one", "x" * 256))
        assert bad.status == 400
        large = await client.call("POST", "/notes", {"text": "a" * 100}, _with(client, "one", "k4"))
        assert (large.status, large.error) == (413, "E_TOO_LARGE")
        assert await _texts(client, "one") == []


async def test_the_longest_key_is_what_the_limits_say(serving, tmp_path):
    async with serving(await _app(tmp_path, "[limits]\nonce_key = 200\n")) as (client, _):
        fits = await client.call("POST", "/notes", {"text": "a"}, _with(client, "one", "x" * 200))
        assert fits.status == 200
        long = await client.call("POST", "/notes", {"text": "b"}, _with(client, "one", "x" * 201))
        assert (long.status, long.error) == (400, "E_BAD_REQUEST")
        assert await _texts(client, "one") == ["a"]


async def test_a_key_that_is_too_old_runs_again(serving, tmp_path):
    app = await _app(tmp_path)
    async with serving(app) as (client, _):
        await client.call("POST", "/notes", {"text": "a"}, _with(client, "one", "k5"))
    # No app has the file open now.
    with contextlib.closing(sqlite3.connect(tmp_path / "once_test.db")) as file, file:
        file.execute("update vector2_idempotency_keys set made = '2000-01-01T00:00:00.000000Z'")
    async with serving(App(Notes, tokens=TOKENS, config=_config(tmp_path))) as (client, _):
        again = await client.call("POST", "/notes", {"text": "a"}, _with(client, "one", "k5"))
        assert again.status == 200
        assert await _texts(client, "one") == ["a", "a"]


class Held:
    pass


@provider
async def swallowing() -> AsyncIterator[Held]:
    with contextlib.suppress(Exception):
        yield Held()


@unit
class Silenced:
    @db
    def put(self, text: str) -> OnceNote:
        return add(OnceNote(text=text))

    @command(path="/{text}", once=True, allow="notes:write")
    async def write(self, text: str, held: Inject[Held]) -> int:
        await self.put(text)
        raise NotFound("after the write")


async def test_a_provider_that_hides_the_error_does_not_commit_the_key(serving, tmp_path):
    app = App(Silenced, Notes, provide=[swallowing], tokens=TOKENS, config=_config(tmp_path))
    await make_tables(App(Silenced, Notes, provide=[swallowing], tokens=TOKENS, config=_config(tmp_path)), tmp_path)
    async with serving(app) as (client, _):
        headers = _with(client, "one", "k6")
        for _ in range(2):
            assert (await client.call("POST", "/silenced/x", headers=headers)).status == 500
        assert await _texts(client, "one") == []


LEDGER = """
from typing import Protocol
from vector2 import command, contract

@contract
class Ledger(Protocol):
    @command
    async def add_line(self, text: str) -> None: ...
"""

BOOKS = """
from vector2 import Feature, service
from vector2.db import add, db
from books.api import Ledger
from test_once import OnceNote

@service
class Books(Ledger):
    @db
    def put(self, text: str) -> OnceNote:
        return add(OnceNote(text=text))

    async def add_line(self, text: str) -> None:
        await self.put(text)

made = Feature(Books)
"""

ORDERS = """
from vector2 import command, unit
from vector2.db import add, db
from books.api import Ledger
from test_once import OnceNote

@unit
class Orders:
    ledger: Ledger

    @db
    def put(self, text: str) -> OnceNote:
        return add(OnceNote(text=text))

    @command(path="/{text}", once=True, allow="notes:write")
    async def place(self, text: str) -> int:
        await self.put(text)
        await self.ledger.add_line(text)
        return 1
"""


def _module(folder, monkeypatch, name: str, source: str) -> types.ModuleType:
    """A file of the app: the source of a `@db` function is read from it."""
    path = folder.joinpath(*name.split("."))
    path = path / "__init__.py" if not source else path.with_suffix(".py")
    path.parent.mkdir(exist_ok=True)
    path.write_text(source, encoding="utf-8")
    importlib.invalidate_caches()
    monkeypatch.delitem(sys.modules, name, raising=False)
    return importlib.import_module(name)


async def test_a_command_of_a_contract_is_refused_inside(serving, tmp_path, monkeypatch):
    monkeypatch.setitem(sys.modules, "test_once", sys.modules[__name__])
    monkeypatch.syspath_prepend(tmp_path)
    _module(tmp_path, monkeypatch, "books", "")
    _module(tmp_path, monkeypatch, "books.api", LEDGER)
    books = _module(tmp_path, monkeypatch, "books.service", BOOKS)
    orders = _module(tmp_path, monkeypatch, "orders", ORDERS)
    app = await _app(tmp_path, units=(orders.Orders, books.made, Notes))
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/orders/x", headers=_with(client, "one", "k7"))
        assert reply.status == 500
        assert await _texts(client, "one") == []


class Elsewhere(Model, table="once_elsewhere"):
    id: int = key()


@unit
class Both:
    @db
    def here(self) -> OnceNote:
        return add(OnceNote(text="x"))

    @db("other")
    def there(self) -> Elsewhere:
        return add(Elsewhere())

    @command(once=True)
    async def write(self) -> int:
        return 1


async def test_the_sweep_removes_old_keys_of_every_tenant(serving, tmp_path):
    app = await _app(tmp_path)
    async with serving(app) as (client, _):
        for token in ("one", "far"):
            await client.call("POST", "/notes", {"text": token}, _with(client, token, "old"))
    with contextlib.closing(sqlite3.connect(tmp_path / "once_test.db")) as file, file:
        file.execute("update vector2_idempotency_keys set made = '2000-01-01T00:00:00.000000Z'")
    async with serving(App(Notes, tokens=TOKENS, config=_config(tmp_path))) as (client, _):
        await client.call("POST", "/notes", {"text": "new"}, _with(client, "one", "fresh"))
        await once.sweep()
        await once.sweep()
    with contextlib.closing(sqlite3.connect(tmp_path / "once_test.db")) as file:
        left = file.execute("select route, user_id from vector2_idempotency_keys order by route").fetchall()
    # The lease row, which has no route, and the new key.
    assert left == [("", ""), ("POST /notes", "u1")]


def test_a_command_over_two_databases_is_refused_at_start(tmp_path):
    other = f'[db.other]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/other_test.db"\n'
    app = App(Both, tokens=TOKENS, config=_config(tmp_path, other))

    async def start():
        async with app.serve(port=0):
            pass

    with pytest.raises(StartupError, match="exactly one database"):
        asyncio.run(start())


def test_once_on_a_contract_method_is_refused():
    with pytest.raises(StartupError, match="without options"):

        @contract
        class Wrong(Protocol):
            @command(once=True)
            async def write(self) -> None: ...


def test_once_without_a_caller_is_refused():
    @unit
    class Open:
        @command(once=True, public=True)
        async def write(self) -> int:
            return 1

    with pytest.raises(StartupError, match="once=True"):
        App(Open, config='[server]\nhttp_tcp = true\n')


@unit
class Signed:
    @db
    def put(self, text: str) -> OnceNote:
        return add(OnceNote(text=text))

    @command(path="/", once=True, allow="notes:write", success=Created("/signed/{id}"))
    async def write(self, new: NewNote, caller: Caller) -> Reply[OnceNote]:
        made = await self.put(new.text)
        session = f"secret-of-{caller.tenant}-{caller.user_id}-{made.id}"
        return Reply(made, headers=[Header("X-Made", str(made.id))], cookies=[SetCookie("visit", session)])

    @command(path="/plain", once=True, allow="notes:write")
    async def plain(self, new: NewNote) -> Reply[OnceNote]:
        made = await self.put(new.text)
        return Reply(made, headers=[Header("X-Made", str(made.id))], status=202)


def _secret(tmp_path, name: str, value: str) -> None:
    keys = tmp_path / ".vector" / "keys"
    keys.mkdir(parents=True, exist_ok=True)
    master = base64.b64encode(b"m" * 32).decode()
    (keys / "dev.key").write_text(f"vector-key-1:{master}\n", encoding="utf-8")
    (keys / "dev.key").chmod(0o600)
    subprocess.run([sys.executable, "-m", "vector2", "secrets", "set", name],
                   check=True, cwd=tmp_path, text=True, input=value + "\n", capture_output=True)


def _cookie(reply) -> str:
    return reply.headers.get("set-cookie", "")


def _sql(tmp_path, code: str) -> str:
    """In a process of its own: a second SQLite library in this one would drop the
    file locks of the server's, and the server's writes would be lost."""
    opened = f"import sqlite3; d = sqlite3.connect({str(tmp_path / 'once_test.db')!r}); {code}; d.commit(); d.close()"
    return subprocess.run([sys.executable, "-c", opened], check=True, capture_output=True, text=True).stdout


def _rows(tmp_path) -> str:
    """The stored answers, each as hex on a line."""
    return _sql(tmp_path, "[print(row[0].hex()) for row in d.execute('select answer from vector2_idempotency_keys')]")


async def test_a_repeat_of_a_reply_is_the_same_answer_and_never_goes_to_another(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    _secret(tmp_path, "db.encryption_key", base64.b64encode(b"k" * 32).decode())
    async with serving(await _file_app(tmp_path)) as (client, _):
        async def send(token: str, path: str = "/signed"):
            return await client.call("POST", path, {"text": "a"}, _with(client, token, "k1"))

        first, again = await send("one"), await send("one")
        assert (first.status, again.status) == (201, 201), again.body
        for name in ["set-cookie", "x-made", "location", "cache-control"]:
            assert again.headers[name] == first.headers[name], name
        assert again.body == first.body
        # Another user, and the same user id of another tenant, run their own.
        for token, who in [("two", "acme-u2"), ("far", "globex-u1")]:
            other = await send(token)
            assert other.status == 201 and f"secret-of-{who}-" in _cookie(other)
            assert "secret-of-acme-u1-" not in _cookie(other)
        refused = await client.call("POST", "/signed", {"text": "a"}, _with(client, "none", "k1"))
        assert refused.status == 403 and not _cookie(refused)
        # The cookie is nowhere in the table.
        rows = _rows(tmp_path).split()
        assert rows and not any(b"secret-of" in bytes.fromhex(row) for row in rows)

        first, again = await send("one", "/signed/plain"), await send("one", "/signed/plain")
        assert (first.status, again.status) == (202, 202)
        assert (again.body, again.headers["x-made"]) == (first.body, first.headers["x-made"])


async def test_a_row_of_before_still_reads_and_no_key_saves_nothing(serving, tmp_path):
    async with serving(await _app(tmp_path, units=(Signed,))) as (client, _):
        # A cookie and no key: the command fails and keeps nothing.
        failed = await client.call("POST", "/signed", {"text": "a"}, _with(client, "one", "k1"))
        assert failed.status == 500 and not _cookie(failed) and _rows(tmp_path) == ""
        # Headers alone need no key.
        first = await client.call("POST", "/signed/plain", {"text": "a"}, _with(client, "one", "k2"))
        assert first.status == 202, first.body
        # As the engine stored an answer before: the JSON alone.
        _sql(tmp_path, """d.execute('update vector2_idempotency_keys set answer = ?', (b'{"old":true}',))""")
        again = await client.call("POST", "/signed/plain", {"text": "a"}, _with(client, "one", "k2"))
        assert (again.status, again.body) == (200, b'{"old":true}')
