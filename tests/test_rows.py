"""Rows by their key: routes that the engine serves without Python. Each
answer is compared with the one of a Python handler that does the same."""

from typing import Annotated, Literal

import pytest

from vector2 import App, Caller, Db, Deleted, MaxLen, Model, StartupError, key, query, unit
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.data.row import plan_row
from vector2.data.tenant import unscoped

TOKENS = {
    "blue": Caller("blue", permissions=("notes.read",)),
    "green": Caller("green", permissions=("notes.read",)),
    "plain": Caller("blue"),
}


class Note(Model, tenant=True, table="r_notes"):
    id: int = key()
    tenant_id: str
    title: Annotated[str, MaxLen(40)]
    state: Literal["open", "done"] = "open"
    deleted_at: Deleted = None


class Sheet(Model, table="r_sheets"):
    """Scoped by hand, with a condition on Caller.tenant."""

    id: int = key()
    tenant: str
    name: str


@unit
class Notes:
    db: Db

    one = query(Note, allow="notes.read").get()
    titled = query(Note, path="/titled/{id}").where(Note.state == "open").only(Note.id, Note.title).get()
    sheet = query(Sheet, path="/sheets/{id}").where(Sheet.tenant == Caller.tenant).get()

    @query(path="/py/{id}", allow="notes.read")
    async def python(self, id: int) -> Note:
        return await self.db.get(Note, id)


async def fill(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Note, Sheet)
        with unscoped():
            for i in range(3):
                for tenant in ("blue", "green"):
                    await db.add(Note(tenant_id=tenant, title=f"{tenant} {i}", state="done" if i == 2 else "open"))
            await db._run('UPDATE "r_notes" SET "deleted_at" = now() WHERE "id" = 3', [])
        await db.add(Sheet(tenant="blue", name="a"))
        await db.add(Sheet(tenant="green", name="b"))


async def test_one_row_as_python_gives_it(database, tls) -> None:
    await fill(database)
    app = App(Notes, config={"database": database}, tokens=TOKENS)
    async with app.serve(**tls.files) as server:
        port = server.port

        async def both(key: str, token: str | None):
            native = await tls.get(port, f"/notes/{key}", token=token)
            python = await tls.get(port, f"/notes/py/{key}", token=token)
            assert (native.status, native.body) == (python.status, python.body), (key, token)
            return native

        mine = await both("1", "blue")
        assert mine.json == {"id": 1, "tenant_id": "blue", "title": "blue 0", "state": "open", "deleted_at": None}
        # Another tenant's row, a soft-deleted one, one that never was: all 404.
        for key, token in (("2", "blue"), ("1", "green"), ("3", "blue"), ("99", "blue")):
            missing = await both(key, token)
            assert (missing.status, missing.json["error"]) == (
                404, {"code": "E_NOT_FOUND", "message": "there is no such Note"})
        assert (await both("2", "green")).json["title"] == "green 0"
        # A key that is not an int, no token, no permission.
        assert (await both("x", "blue")).status == 400
        assert (await both("1", None)).status == 401
        assert (await both("1", "plain")).status == 403

        titled = await tls.get(port, "/notes/titled/1", token="plain")
        assert (titled.status, titled.json) == (200, {"id": 1, "title": "blue 0"})
        # The condition of the declaration counts too.
        assert (await tls.get(port, "/notes/titled/6", token="green")).status == 404
        assert (await tls.get(port, "/notes/sheets/1", token="blue")).json == {"id": 1, "tenant": "blue", "name": "a"}
        assert (await tls.get(port, "/notes/sheets/2", token="blue")).status == 404
        assert (await tls.get(port, "/notes/sheets/2", token="green")).status == 200


def test_the_statement() -> None:
    plan = plan_row(query(Note).where(Note.state == "open").get(), "here", False)
    assert plan.statement == (
        'SELECT "id", "tenant_id", "title", "state", "deleted_at" FROM "r_notes" '
        'WHERE "id" = $1 AND "state" = $2 AND "tenant_id" = $3 AND "deleted_at" IS NULL'
    )
    assert plan.params == [("key",), ("fixed", "open"), ("tenant",)]
    assert (plan.tenant, plan.missing, plan.method) == (True, "there is no such Note", "GET")
    sheet = plan_row(query(Sheet).get(), "here", True)
    assert (sheet.params, sheet.tenant) == ([("key",)], False)


def test_wrong_rows() -> None:
    def refused(select, message, public=False):
        with pytest.raises(StartupError, match=message):
            plan_row(select, "Notes.x", public)

    refused(query(Note).get(), "a tenant route needs a caller", public=True)
    refused(query(Sheet).where(Sheet.tenant == Caller.tenant).get(), "public route has no caller", public=True)
    refused(query(Sheet).where(Sheet.tenant != Caller.tenant).get(), "with == and a str")
    refused(query(Note).newest().get(), r"one row by its key. Take out .order")
    refused(query(Note, replica=True).get(), "reads the primary")
    refused(query(Note).only(Note.id, Note.id).get(), "shows a field twice")
    with pytest.raises(TypeError, match=r"one route: it has .get\(\) already"):
        query(Note).get().page(5)
    with pytest.raises(TypeError, match=r"one route: it has .page\(\) already"):
        query(Note).page(5).get()
    with pytest.raises(TypeError, match=r"one route: it has .get\(\) already"):
        query(Note).get().get()


@pytest.mark.parametrize(
    ("member", "message"),
    [
        (query(Note, path="/all").get(), "has {id}, the key, and no other"),
        (query(Note, path="/{id}/{other}").get(), "has {id}, the key, and no other"),
        (query(Note, path="/{key}").get(), "has {id}, the key, and no other"),
    ],
)
def test_wrong_row_routes(member, message) -> None:
    Bad = unit(type("Bad", (), {"x": member}))
    with pytest.raises(StartupError, match=message):
        App(Bad, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)


async def test_rows_in_code_are_refused(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        with pytest.raises(TypeError, match="is a route"):
            await db.all(Notes.one)


def test_docs_and_explain() -> None:
    app = App(Notes, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)
    text = explain(app)
    assert "/notes/{id}" in text and "native" in text
    docs = render(app)
    assert "`GET /notes/{id}`" in docs and "Runs in the engine, without Python." in docs
    assert "an object with `id` (int), `title` (text). 404 when there is no such row." in docs
