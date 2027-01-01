"""`save`, `change`, `remove` and `add` never reach the row of another tenant, also
when the caller names its key.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built; PostgreSQL also
needs VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG."""

import os
import uuid

import pytest

from conftest import make_tables, own_database
from vector2 import App, Caller, _loop, command, query, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Deleted, Model, add, change, db, find, key, remove, save  # noqa: E402

ADDRESS, LINES = own_database("v2_tenant_rows_test")
BACKENDS = ["sqlite", *(["postgres"] if ADDRESS else [])]
TOKENS = {"ann": Caller("one", "ann"), "far": Caller("two", "far")}


class Paper(Model, tenant=True, table="tr_paper"):
    id: uuid.UUID = key()
    tenant_id: str
    text: str


class Draft(Model, tenant=True, table="tr_draft"):
    id: uuid.UUID = key()
    tenant_id: str
    text: str
    gone: Deleted = None


@unit(path="/rows")
class Rows:
    @db
    def new(self, text: str) -> uuid.UUID:
        paper = add(Paper(text=text))
        add(Draft(id=paper.id, text=text))
        return paper.id

    @db
    def papers(self) -> list[Paper]:
        return find(Paper, limit=10)

    @db
    def drafts(self) -> list[Draft]:
        return find(Draft, limit=10)

    @db
    def saved(self, id: uuid.UUID) -> None:
        save(Paper, id, text="taken")

    @db
    def changed(self, id: uuid.UUID) -> None:
        change(Paper, where=[Paper.id == id], text="taken")
        change(Draft, where=[Draft.id == id], text="taken")

    @db
    def removed(self, id: uuid.UUID) -> None:
        remove(Paper, where=[Paper.id == id])
        remove(Draft, where=[Draft.id == id])

    @db
    def added(self, id: uuid.UUID) -> None:
        add(Paper(id=id, text="taken"))

    @command(path="/add/{id}")
    async def add_at(self, id: uuid.UUID) -> None:
        await self.added(id)

    @command(path="/")
    async def add_one(self) -> uuid.UUID:
        return await self.new("mine")

    @query(path="/")
    async def all(self) -> list[str]:
        return [row.text for row in await self.papers()] + [row.text for row in await self.drafts()]

    @command(path="/save/{id}")
    async def save_one(self, id: uuid.UUID) -> None:
        await self.saved(id)

    @command(path="/change/{id}")
    async def change_one(self, id: uuid.UUID) -> None:
        await self.changed(id)

    @command(path="/remove/{id}")
    async def remove_one(self, id: uuid.UUID) -> None:
        await self.removed(id)


class _Migrate:
    """The job of `vector2 migrate`, which also makes tables in a real database."""

    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


@pytest.mark.parametrize("backend", BACKENDS)
async def test_a_key_of_another_tenant_reaches_nothing(serving, tmp_path, backend):
    lines = f'kind = "sqlite"\nname = "{tmp_path.as_posix()}/rows.db"\n' if backend == "sqlite" else LINES
    used = "sqlite" if backend == "sqlite" else "postgres"
    config = f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "{used}"]\n[db]\n{lines}\n'
    if backend == "sqlite":
        await make_tables(App(Rows, tokens=TOKENS, config=config), tmp_path)
    else:
        await _loop._command(App(Rows, tokens=TOKENS, config=config), _Migrate(), str(tmp_path), "dev")
    async with serving(App(Rows, tokens=TOKENS, config=config)) as (client, _):
        ann, far = client.bearer("ann"), client.bearer("far")
        made = await client.call("POST", "/rows", headers=ann)
        assert made.status == 200, made.text
        other = made.json
        # A key is unique over all tenants, so `add` with it is refused and changes nothing.
        added = await client.call("POST", f"/rows/add/{other}", headers=far)
        assert added.status == 409, added.text
        assert (await client.call("GET", "/rows", headers=ann)).json == ["mine", "mine"]
        assert (await client.call("GET", "/rows", headers=far)).json == []
        # `save` says that there is no such row; `change` and `remove` match none.
        saved = await client.call("POST", f"/rows/save/{other}", headers=far)
        assert saved.status == 404, saved.text
        assert saved.error == "E_NOT_FOUND"
        for path in ("change", "remove"):
            reply = await client.call("POST", f"/rows/{path}/{other}", headers=far)
            assert reply.status in (200, 204), (path, reply.text)
            assert (await client.call("GET", "/rows", headers=ann)).json == ["mine", "mine"], path
        assert (await client.call("GET", "/rows", headers=far)).json == []
        # The same calls do work for the tenant whose row it is.
        assert (await client.call("POST", f"/rows/save/{other}", headers=ann)).status in (200, 204)
        assert (await client.call("GET", "/rows", headers=ann)).json == ["taken", "mine"]
        await client.call("POST", f"/rows/change/{other}", headers=ann)
        assert (await client.call("GET", "/rows", headers=ann)).json == ["taken", "taken"]
        await client.call("POST", f"/rows/remove/{other}", headers=ann)
        assert (await client.call("GET", "/rows", headers=ann)).json == []
