"""`vector docs` and the check for old docs."""

import sys
from pathlib import Path

import pytest

from vector2.cli.main import main

# The CLI prints paths the way the system writes them.
API = str(Path("docs/api.md"))

SHOP = """\
from collections.abc import AsyncIterator
from dataclasses import dataclass
from enum import StrEnum
from typing import Annotated

from vector2 import App, Flow, MaxLen, Range, command, query, stream, unit


class State(StrEnum):
    OPEN = "open"
    PAID = "paid"


@dataclass
class Line:
    product: Annotated[str, MaxLen(50)]
    amount: Annotated[int, Range(1, 9)]


@dataclass
class Order:
    id: int
    lines: list[Line]
    state: State


@dataclass
class NewOrder:
    lines: Annotated[list[Line], MaxLen(3)]
    note: str | None = None


@unit
class Orders:
    @query(path="/{id}", allow="orders:read")
    async def one(self, id: int, size: Annotated[int, Range(min=1)] = 5) -> Order:
        \"\"\"One order | with its lines.\"\"\"

    @command(public=True)
    async def create(self, new: NewOrder) -> Order: ...

    @command(path="/{id}/cancel", allow="orders:write")
    async def cancel(self, id: int, why: str | None = None) -> None: ...

    @stream(path="/changes/all", allow="orders:read")
    async def changes(self) -> AsyncIterator[Order]:
        yield


# vector: ignore[SEC002] because This fixed token is a sample for the documentation fixture.
app = App(Orders, tokens={"demo": "acme"})
"""


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    (tmp_path / "app.py").write_text(SHOP)
    return tmp_path


def test_the_docs_say_what_the_code_says(folder, capsys):
    assert main(["docs"]) == 0
    assert capsys.readouterr().out == f"wrote  {API}\n"
    text = (folder / "docs/api.md").read_text()

    def part(heading):
        return text.split(f"### {heading}\n", 1)[1].split("\n#", 1)[0]

    one = part("Orders.one")
    assert "`GET /orders/{id}`" in one and "One order | with its lines." in one
    assert "Needs a login" in one and "--token" in one
    assert "| `id` | path | int | yes |" in one
    assert "| `size` | query | int, at least 1 | no, default `5` |" in one
    assert "Answer: [Order](#order)" in one
    create = part("Orders.create")
    assert "Open to everyone." in create and "--token" not in create
    assert "Body: [NewOrder](#neworder)" in create and "--data @body.json" in create
    assert "Answer: nothing" in part("Orders.cancel")
    assert "| `why` | query | text, 0 to 4096 characters, or null | no |" in part("Orders.cancel")
    assert "Answer: a stream of [Order](#order)" in part("Orders.changes")
    # Limits hold for requests. Order is only an answer, Line is in both.
    assert "| `lines` | list of [Line](#line) | yes |" in part("Order")
    assert "| `state` | one of `open`, `paid` | yes |" in part("Order")
    assert "| `product` | text, 0 to 50 characters | yes |" in part("Line")
    assert "| `amount` | int, 1 to 9 | yes |" in part("Line")
    assert "| `lines` | list of [Line](#line), 0 to 3 items | yes |" in part("NewOrder")


def test_old_docs_are_found(folder, capsys):
    assert main(["check"]) == 0  # an app without docs is fine
    main(["docs"])
    assert main(["docs"]) == 0 and main(["check"]) == 0
    assert capsys.readouterr().out.endswith(f"same   {API}\nok\n")
    file = folder / "docs/api.md"
    file.write_text(file.read_text().replace("at least 1", "at least 2"))
    assert main(["check"]) == 1
    assert f"{API} does not match the code. Run: vector docs app.py" in capsys.readouterr().out


def test_docs_written_by_hand_are_kept(folder, capsys):
    (folder / "docs").mkdir()
    (folder / "docs/api.md").write_text("mine")
    assert main(["docs"]) == 1
    assert "written by hand" in capsys.readouterr().err
    assert (folder / "docs/api.md").read_text() == "mine"
    assert main(["check"]) == 0
