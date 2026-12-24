"""`vector explain`: the text, and how it finds the app."""

import subprocess
import sys
from pathlib import Path

import pytest

from vector2.cli.main import main

SHOP = '''\
from collections.abc import AsyncIterator
from dataclasses import dataclass

from vector2 import App, Caller, Inject, command, contract, provider, query, unit


class Db: ...


async def open_db() -> AsyncIterator[Db]:
    raise RuntimeError("explain must not start anything")
    yield Db()


@provider(scope="request")
class Cart:
    db: Db
    caller: Caller


@dataclass
class NewOrder:
    product: str


class Unused: ...


@unit
class Stock:
    @contract
    async def reserve(self, product: str, count: int | None = None) -> list[int]: ...


@unit
class Orders:
    db: Db
    stock: Stock

    @query(path="/{id}")
    def one(self, id: int, lines: bool = False, limit: int = 20) -> None: ...

    @command(path="/")
    def create(self, new: NewOrder, cart: Inject[Cart]) -> None: ...

    @query(path="/{id}/open", public=True)
    def is_open(self, id: int, at: str) -> None: ...


app = App(Orders, Stock, provide=[open_db, Cart, Unused()], tokens={"secret-token": Caller("blue")})
same = app
'''

TEXT = """\
2 units, 3 routes, 3 provided

UNITS
Orders  shop.py:35
  db: Db  from open_db
  stock: Stock  from Stock
  POST  /orders            create   body  injected: cart: Cart from Cart
  GET   /orders/{id}/open  is_open  path: id  query: at  public
  GET   /orders/{id}       one      path: id  query: lines?, limit?
Stock  shop.py:29
  offers reserve(product: str, count: int | None) -> list[int]
  used by Orders.stock

EXPORTS
  OpenAPI 3.1, Postman 2.1 and Bruno

PROVIDED
open_db  shop.py:10
  gives Db, one for the app
  used by Cart.db, Orders.db
Cart  shop.py:15
  gives Cart, one per request
  db: Db  from open_db
  caller: Caller  from the login
  used by Orders.create(cart)
Unused  object
  gives Unused, one for the app
  used by nothing

START ORDER
  1. open_db
  2. Unused
  3. Stock
  4. Orders
"""


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    return tmp_path


def explain(capsys, target):
    code = main(["explain", target])
    out, err = capsys.readouterr()
    return code, out, err


def test_the_text(folder, capsys):
    (folder / "shop.py").write_text(SHOP)
    assert explain(capsys, "shop.py") == (0, TEXT, "")
    assert explain(capsys, "shop.py:app") == (0, TEXT, "")
    assert explain(capsys, "shop:same") == (0, TEXT, "")


def test_an_empty_app(folder, capsys):
    (folder / "empty.py").write_text("from vector2 import App\napp = App()\n")
    assert explain(capsys, "empty") == (0, "0 units, 0 routes, 0 provided\n", "")


def test_mistakes_have_no_traceback(folder, capsys):
    (folder / "shop.py").write_text(SHOP)
    (folder / "two.py").write_text("from vector2 import App\napp, admin = App(), App()\nx = 1\n")
    (folder / "none.py").write_text("x = 1\n")
    (folder / "wrong.py").write_text(SHOP.replace("provide=[open_db, ", "provide=["))
    for target, expected in [
        ("gone.py", "gone.py"),
        ("gone", "gone"),
        ("gone.inside", "gone.inside"),
        ("two.py", "two.py has more than one App: app, admin. Write two.py:app"),
        ("two.py:nope", "nope"),
        ("two.py:x", "x"),
        ("none.py", "none.py"),
        ("wrong.py", "needs Db, but nothing provides it"),
    ]:
        code, out, err = explain(capsys, target)
        assert (code, out) == (1, ""), target
        assert err.startswith("error: ") and expected in err and "Traceback" not in err, err


def test_bugs_in_the_app_keep_their_traceback(folder):
    (folder / "bug.py").write_text("import no_such_module\n")
    for target in ("bug.py", "bug"):
        with pytest.raises(ModuleNotFoundError, match="no_such_module"):
            main(["explain", target])


def test_the_command_is_installed():
    vector = Path(sys.executable).with_name("vector")
    example = Path(__file__).parents[1] / "examples/orders.py"
    done = subprocess.run([vector, "explain", example], capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, done.stderr
    assert "POST  /orders/{id}/cancel  cancel  path: id" in done.stdout
