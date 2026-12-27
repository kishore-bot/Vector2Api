"""`check(cond, OwnError(...))` in a `@db` function: the class's own status and
code, with and without Python, with `errors=`, a wrapper and `@on_error`.

Needs the module `sqlite`."""

import subprocess
import sys

import pytest

from conftest import TCP, make_tables

APP = '''from vector2 import App, Wrapped, command, on_error, query, unit
from vector2.db import Model, add, check, db, get, key
from vector2.errors import Conflict, Forbidden, VectorError


class OutOfStock(VectorError):
    """There is none left."""

    status = 409
    code = "E_OUT_OF_STOCK"


class TooMany(VectorError):
    status = 429
    code = "E_TOO_MANY"


class Sold(VectorError):
    """Its own words are not those of its `__init__`."""

    status = 409
    code = "E_SOLD"

    def __init__(self, item):
        super().__init__(f"{item} is sold")
        self.item = item


class Full(Conflict):
    """A class that keeps the code of its base."""


class Gone(VectorError):
    status = 410
    code = "E_GONE"


class Item(Model, table="check_codes_item"):
    id: int = key()
    left: int


class Stock:
    @db
    @command(path="/add", public=True)
    def add_one(self, left: int) -> Item:
        return add(Item(left=left))

    @db
    @query(path="/direct/{id}", public=True, errors=[OutOfStock, TooMany, Full])
    def direct(self, id: int) -> Item:
        item = get(Item, id)
        check(item.left > 0, OutOfStock("none left"))
        check(item.left < 100, TooMany("ask for less"))
        check(item.left != 7, Full("it is full"))
        check(item.left != 8, Forbidden("not yours"))
        check(item.left != 9, Sold("tea"))
        return item

    @query(path="/python/{id}", public=True)
    async def python(self, id: int) -> Item:
        found = await self.direct(id)
        return Item(id=found.id, left=found.left)


@unit(path="/plain")
class Plain(Stock):
    pass


@unit(path="/wrapped", answer=Wrapped)
class Boxed(Stock):
    pass


@unit(path="/taken")
class Taken(Stock):
    @db
    @query(path="/gone/{id}", public=True)
    def gone(self, id: int) -> Item:
        item = get(Item, id)
        check(item.left > 0, Gone("it is gone"))
        return item

    @on_error(Gone)
    async def said(self, error: Gone) -> VectorError:
        return Conflict(f"taken: {error}")


app = App(Plain, Boxed, config="""[server]
http_tcp = true
[modules]
use = ["db", "sqlite"]
[db]
kind = "sqlite"
name = "DATABASE"
""")
taken = App(Taken, config="""[server]
http_tcp = true
[modules]
use = ["db", "sqlite"]
[db]
kind = "sqlite"
name = "DATABASE"
""")
'''

WANTED = {
    1: (200, None, None),
    0: (409, "E_OUT_OF_STOCK", "none left"),
    100: (429, "E_TOO_MANY", "ask for less"),
    7: (409, "E_CONFLICT", "it is full"),
    8: (403, "E_FORBIDDEN", "not yours"),
    9: (409, "E_SOLD", "tea is sold"),
}


def load(tmp_path, name):
    database = (tmp_path / "codes_test.db").as_posix()
    (tmp_path / f"{name}.py").write_text(APP.replace("DATABASE", database), encoding="utf-8")
    sys.path.insert(0, str(tmp_path))
    try:
        return __import__(name)
    finally:
        sys.path.remove(str(tmp_path))


def explain(tmp_path, target):
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", target], cwd=tmp_path, capture_output=True, text=True
    )
    return done.stdout + done.stderr


async def made(client, unit):
    for at, left in enumerate(WANTED, 1):
        reply = await client.call("POST", f"/{unit}/add?left={left}")
        assert reply.status == 200, reply.text
        yield at, WANTED[left]


async def test_the_own_code_with_and_without_python(tmp_path, serving):
    shown = load(tmp_path, "codes_app")
    said = explain(tmp_path, "codes_app.py:app")
    assert "GET /plain/direct/{id}: without Python" in said, said
    assert "GET /plain/python/{id}: through Python" in said, said
    await make_tables(shown.app, tmp_path)
    async with serving(shown.app) as (client, _):
        async for at, (status, code, message) in made(client, "plain"):
            direct = await client.call("GET", f"/plain/direct/{at}")
            python = await client.call("GET", f"/plain/python/{at}")
            assert (direct.status, direct.body) == (python.status, python.body), (direct.text, python.text)
            wrapped = await client.call("GET", f"/wrapped/direct/{at}")
            assert direct.status == wrapped.status == status, (direct.text, wrapped.text)
            if code:
                assert direct.json["error"] == {"code": code, "message": message}, direct.text
                assert wrapped.json == {"success": False, "message": message, "error": {"code": code}}, wrapped.text


async def test_on_error_takes_it(tmp_path, serving):
    shown = load(tmp_path, "codes_taken")
    said = explain(tmp_path, "codes_taken.py:taken")
    assert "GET /taken/gone/{id}: through Python: an @on_error method takes an error" in said, said
    # The other checks of the app are not taken, so their route stays without Python.
    assert "GET /taken/direct/{id}: without Python" in said, said
    await make_tables(shown.taken, tmp_path)
    async with serving(shown.taken) as (client, _):
        assert (await client.call("POST", "/taken/add?left=0")).status == 200
        reply = await client.call("GET", "/taken/gone/1")
        assert (reply.status, reply.json["error"]["message"]) == (409, "taken: it is gone"), reply.text


async def test_a_check_keeps_no_headers(tmp_path):
    gone = 'class Gone(VectorError):\n    status = 410\n    code = "E_GONE"'
    text = APP.replace(gone, gone + '\n    headers = {"Retry-After": "1"}')
    text = text.replace("DATABASE", (tmp_path / "bad_test.db").as_posix())
    (tmp_path / "codes_headers.py").write_text(text, encoding="utf-8")
    sys.path.insert(0, str(tmp_path))
    try:
        shown = __import__("codes_headers")
    finally:
        sys.path.remove(str(tmp_path))
    with pytest.raises(Exception, match="Leave out headers and details"):
        async with shown.taken.serve(port=0):
            pass
