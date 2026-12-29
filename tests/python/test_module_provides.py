"""Objects of modules given by type (`[[provides]]`). The fixture `door` says that it
provides `door_things:Shelf`, one object for each entry; this file stands for that
Python module. Needs the fixture installed and VECTOR2_TEST_DOOR set; otherwise it
is skipped."""

import os
import sys
from types import ModuleType
from typing import Annotated

import pytest

if not os.environ.get("VECTOR2_TEST_DOOR"):
    pytest.skip("VECTOR2_TEST_DOOR is not set", allow_module_level=True)

from vector2 import App, Caller, Inject, Named, query, unit  # noqa: E402
from vector2.errors import StartupError  # noqa: E402


# The fixture has a route that needs a caller, so each app that starts has a token.
TOKENS = {"a": Caller("one", "ann")}


class Shelf:
    def __init__(self, entry: str):
        self.entry = entry


class Spare(Shelf):
    def __init__(self):
        super().__init__("spare")


things = ModuleType("door_things")
things.Shelf = Shelf
sys.modules["door_things"] = things


def config(*sections: str) -> str:
    entries = "".join(f'[{section}]\nkind = "door"\n' for section in sections)
    return f'[server]\nhttp_tcp = true\n[modules]\nuse = ["door"]\n{entries}'


@unit
class Both:
    plain: Shelf
    logs: Annotated[Shelf, Named("logs")]

    @query(public=True)
    async def seen(self, asked: Inject[Shelf]) -> list[str]:
        return [self.plain.entry, self.logs.entry, asked.entry]


@unit
class One:
    shelf: Shelf

    @query(public=True)
    async def seen(self) -> str:
        return self.shelf.entry


async def answer(serving, app: App, path: str):
    async with serving(app) as (client, _):
        reply = await client.call("GET", path)
        assert reply.status == 200, reply.body
        return reply.json


async def test_each_entry_has_its_object(serving):
    app = App(Both, tokens=TOKENS, config=config("shelf", "shelf.logs"))
    assert await answer(serving, app, "/both/seen") == ["", "logs", ""]


async def test_the_only_entry_is_given_without_its_name(serving):
    app = App(One, tokens=TOKENS, config=config("shelf.logs"))
    assert await answer(serving, app, "/one/seen") == "logs"


async def test_a_provider_of_the_app_wins(serving):
    app = App(One, provide=[Spare], tokens=TOKENS, config=config("shelf"))
    assert await answer(serving, app, "/one/seen") == "spare"


def test_several_entries_need_a_name():
    with pytest.raises(StartupError, match="logs"):
        App(One, config=config("shelf.logs", "shelf.old"))


def test_without_an_entry_the_message_says_to_add_one():
    with pytest.raises(StartupError, match='kind = "door"'):
        App(One, config=config())


def test_a_module_that_is_not_in_use_is_named():
    with pytest.raises(StartupError, match="not in use"):
        App(One, config="[server]\nhttp_tcp = true\n")
