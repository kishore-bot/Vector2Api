"""A page that sorts by a field which its answer leaves out: the cursor is sealed
with `db.encryption_key`, and without a key the start stops.

Needs the modules db and sqlite; the database is a new file in the folder of the
test."""

import base64
import os
import subprocess
import sys
from dataclasses import dataclass

import pytest

from conftest import TCP, file_app, make_tables
from vector2 import command, query, unit
from vector2.errors import StartupError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Page, add, db, key, page  # noqa: E402

SECRET = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="
HIDDEN = (777001, 777002, 777003)


class Item(Model, table="cs_item"):
    id: int = key()
    title: str
    score: int


@dataclass
class Title:
    id: int
    title: str


@dataclass
class Titles:
    items: list[Title]
    next: str | None


@unit(path="/shop")
class Shop:
    @db
    def add(self, title: str, score: int) -> int:
        return add(Item(title=title, score=score)).id

    @db
    def listed(self, cursor: str | None) -> Titles:
        return page(Item, into=Titles, order=Item.score, size=1, cursor=cursor)

    @db
    @query(path="/direct", public=True)
    def direct(self, cursor: str | None = None) -> Titles:
        return page(Item, into=Titles, order=Item.score, size=1, cursor=cursor)

    @query(path="/python", public=True)
    async def python(self, cursor: str | None = None) -> Titles:
        return await self.listed(cursor)

    @command(path="/put/{score}", public=True)
    async def put(self, score: int) -> int:
        return await self.add(f"item {score}", score)


def _app(folder, which=Shop):
    config = (f'{TCP}[modules]\nuse = ["db", "sqlite"]\n'
              f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/cursor_test.db"\n')
    return file_app(folder, config, which)


def _store_key(folder):
    keys = folder / ".vector" / "keys"
    keys.mkdir(parents=True)
    (keys / "dev.key").write_text(f"vector-key-1:{SECRET}\n", encoding="utf-8")
    (keys / "dev.key").chmod(0o600)
    subprocess.run([sys.executable, "-m", "vector2", "secrets", "set", "db.encryption_key"],
                   check=True, cwd=folder, text=True, input=SECRET + "\n")


async def _read_all(client, path):
    """Every page of three, whose cursor shows nothing and takes no made-up one."""
    seen, cursor = [], None
    for _ in HIDDEN:
        reply = await client.call("GET", path if cursor is None else f"{path}?cursor={cursor}")
        assert reply.status == 200, reply.text
        seen += [item["title"] for item in reply.json["items"]]
        cursor = reply.json["next"]
        if cursor is not None:
            plain = base64.urlsafe_b64decode(cursor + "=" * (-len(cursor) % 4))
            assert b"777" not in plain and not plain.startswith(b"["), plain
    assert seen == [f"item {score}" for score in HIDDEN] and cursor is None
    made_up = base64.urlsafe_b64encode(b"[777001,1]").decode().rstrip("=")
    reply = await client.call("GET", f"{path}?cursor={made_up}")
    assert reply.status == 422 and "the cursor is not one of this list" in reply.text, reply.text


async def test_without_a_key_the_start_stops_and_says_what_to_do(tmp_path):
    with pytest.raises(StartupError) as stopped:
        await make_tables(_app(tmp_path), tmp_path)
    assert (
        'Shop.direct sorts by "score", but the answer leaves it out, so the cursor would show it.\n'
        "Add score to the answer, sort by another field, or set db.encryption_key."
    ) in str(stopped.value).replace("Shop.listed", "Shop.direct")


async def test_with_a_key_the_cursor_is_sealed_with_and_without_python(tmp_path, serving):
    _store_key(tmp_path)
    await make_tables(_app(tmp_path), tmp_path)
    async with serving(_app(tmp_path)) as (client, _):
        for score in HIDDEN:
            made = await client.call("POST", f"/shop/put/{score}")
            assert made.status == 200, made.text
        for path in ("/shop/direct", "/shop/python"):
            await _read_all(client, path)


@unit(path="/narrow")
class Narrow:
    """The page has every column; the route promises fewer."""

    @db
    def add(self, title: str, score: int) -> int:
        return add(Item(title=title, score=score)).id

    @db
    def whole(self, cursor: str | None) -> Page[Item]:
        return page(Item, order=Item.score, size=1, cursor=cursor)

    @query(path="/", public=True)
    async def titles(self, cursor: str | None = None) -> Page[Title]:
        return await self.whole(cursor)

    @command(path="/put/{score}", public=True)
    async def put(self, score: int) -> int:
        return await self.add(f"item {score}", score)


async def test_a_route_that_promises_less_than_its_page_needs_a_key(tmp_path):
    with pytest.raises(StartupError) as stopped:
        await make_tables(_app(tmp_path, Narrow), tmp_path)
    assert (
        'Narrow.whole sorts by "score", but the answer leaves it out, so the cursor would show it.\n'
        "Add score to the answer, sort by another field, or set db.encryption_key."
    ) in str(stopped.value)


async def test_a_route_that_promises_less_than_its_page_seals_the_cursor(tmp_path, serving):
    _store_key(tmp_path)
    await make_tables(_app(tmp_path, Narrow), tmp_path)
    async with serving(_app(tmp_path, Narrow)) as (client, _):
        for score in HIDDEN:
            await client.call("POST", f"/narrow/put/{score}")
        await _read_all(client, "/narrow")
