"""The same app on two databases gives the same answers where they could differ:
spaces at the end of a text, the zeros of a Decimal, a text that is too long.

SQLite always runs. MySQL and MariaDB run when VECTOR2_TEST_MYSQL has the lines of
their `[db]`, one server after another with an empty line between."""

import os
from dataclasses import dataclass
from decimal import Decimal
from typing import Annotated
from urllib.parse import urlencode

import pytest

from conftest import TCP, file_app, make_tables
from vector2 import command, query, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Page, Ref, add, db, find, get, key, page, remove, save  # noqa: E402

SERVERS = [lines for lines in os.environ.get("VECTOR2_TEST_MYSQL", "").split("\n\n") if lines.strip()]
NAMES = ("ann", "ann ", "bob", "bob  ")


class Who(Model, table="agree_who"):
    id: int = key()
    name: str
    nick: str | None = None
    price: Decimal = Decimal("0")


class Code(Model, table="agree_code"):
    code: str = key()
    about: str


class Uses(Model, table="agree_uses"):
    id: int = key()
    code: Annotated[str, Ref(Code)]


@dataclass
class New:
    name: str
    price: Decimal
    nick: str | None = None


@dataclass
class Names:
    names: list[str]


@dataclass
class Price:
    price: Decimal


@unit(path="/who")
class People:
    @db
    @command(path="/put", public=True)
    def put(self, new: New) -> int:
        return add(Who(name=new.name, nick=new.nick, price=new.price)).id

    @db
    @query(path="/same", public=True)
    def same(self, name: str) -> list[Who]:
        return find(Who, where=[Who.name == name], order=Who.id, limit=20)

    @db
    @query(path="/other", public=True)
    def other(self, name: str) -> list[Who]:
        return find(Who, where=[Who.name != name], order=Who.id, limit=20)

    @db
    @query(path="/nick", public=True)
    def nick(self, name: str) -> list[Who]:
        return find(Who, where=[Who.nick == name], order=Who.id, limit=20)

    @db
    @command(path="/among", public=True)
    def among(self, wanted: Names) -> list[Who]:
        return find(Who, where=[Who.name.in_(wanted.names)], order=Who.id, limit=20)

    @db
    @query(path="/rows", public=True)
    def rows(self, name: str) -> list[Who]:
        # The names of the rows whose nick is `name`.
        return find(Who, where=[Who.name.in_(find(Who.nick, where=[Who.nick == name]))], order=Who.id, limit=20)

    @db
    @query(path="/paged", public=True)
    def paged(self, cursor: str | None = None) -> Page[Who]:
        return page(Who, order=Who.name, size=1, cursor=cursor)

    @db
    @query(path="/price/{id}", public=True)
    def price(self, id: int) -> Price:
        return get(Who, id, into=Price)


@unit(path="/code")
class Codes:
    @db
    @command(path="/put", public=True)
    def put(self, code: str) -> str:
        return add(Code(code=code, about="x")).code

    @db
    @query(path="/get", public=True)
    def get(self, code: str) -> Code:
        return get(Code, code)

    @db
    @command(path="/change", public=True)
    def change(self, code: str) -> None:
        save(Code, code, about="changed")

    @db
    @command(path="/remove", public=True)
    def remove(self, code: str) -> None:
        remove(Code, where=[Code.code == code])

    @db
    @command(path="/use", public=True)
    def use(self, code: str) -> int:
        return add(Uses(code=code)).id


def _sqlite(folder):
    return "sqlite", f'kind = "sqlite"\nname = "{folder.as_posix()}/agree.db"\n'


@pytest.mark.parametrize("server", ["sqlite", *range(len(SERVERS))])
async def test_the_databases_agree(tmp_path, serving, server):
    kind, lines = _sqlite(tmp_path) if server == "sqlite" else ("mysql", SERVERS[server])
    config = f'{TCP}[modules]\nuse = ["db", "{kind}"]\n[db]\n{lines}\n'
    await make_tables(file_app(tmp_path, config, People, Codes), tmp_path)
    async with serving(file_app(tmp_path, config, People, Codes)) as (client, _):
        await _asked(client)


async def _asked(client):
    async def read(path, **values):
        reply = await client.call("GET", f"{path}?{urlencode(values)}" if values else path)
        assert reply.status == 200, reply.text
        return reply.json

    async def send(path, **values):
        if path.startswith("/code"):
            return await client.call("POST", f"{path}?{urlencode(values)}")
        return await client.call("POST", path, values)

    for name in NAMES:
        made = await send("/who/put", name=name, nick=name, price="1.50")
        assert made.status == 200, made.text

    def names(rows):
        return [row["name"] for row in rows]

    # Spaces at the end count.
    for name in NAMES:
        assert names(await read("/who/same", name=name)) == [name]
        assert names(await read("/who/nick", name=name)) == [name]
        assert names(await read("/who/rows", name=name)) == [name]
        assert names(await read("/who/other", name=name)) == [one for one in NAMES if one != name]
    assert names((await send("/who/among", names=["ann ", "bob"])).json) == ["ann ", "bob"]

    # No row is lost or shown twice between two pages.
    seen, cursor = [], None
    for _ in NAMES:
        found = await read("/who/paged", **({} if cursor is None else {"cursor": cursor}))
        seen += names(found["items"])
        cursor = found["next"]
    assert cursor is None and sorted(seen) == sorted(NAMES), seen

    # A Decimal has no zeros of its column.
    assert Decimal((await read("/who/price/1"))["price"]) == Decimal("1.5")
    assert len((await read("/who/price/1"))["price"]) <= 4

    # A text key too.
    assert (await send("/code/put", code="eur")).status == 200
    assert (await client.call("GET", "/code/get?code=eur%20")).status == 404
    assert (await send("/code/change", code="eur ")).status == 404
    await send("/code/remove", code="eur ")
    assert (await send("/code/use", code="eur ")).status in (404, 409, 422)
    assert (await send("/code/use", code="eur")).status == 200
    assert (await read("/code/get", code="eur"))["about"] == "x"
    # Only the key itself is stricter on MySQL.
    assert (await send("/code/put", code="eur ")).status in (200, 409)
    assert (await read("/code/get", code="eur"))["code"] == "eur"

    # Too long for a server is a clear answer, and nothing is cut.
    for length in (300, 70_000):
        name = "n" * length
        made = await send("/who/put", name=name, price="1")
        assert made.status in (200, 422), made.text
        if made.status == 200:
            assert names(await read("/who/same", name=name)) == [name]
