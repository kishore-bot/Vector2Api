"""`explain` tells apart what has the same name, and says when flags keep a route
in Python. Nothing is opened: explain only reads the declarations."""

import json
import subprocess
import sys
from pathlib import Path

import pytest
import vector2

FEATURE = """from dataclasses import dataclass

from vector2 import Feature, Send, command, event, unit


@event
@dataclass
class Changed:
    number: int


@unit
class UNIT:
    changed: Send[Changed]

    @command(public=True)
    async def touch(self, number: int) -> int:
        await self.changed(Changed(number))
        return number


made = Feature(UNIT)
"""

FLAGS_APP = """from vector2 import App, Caller, query, repo, unit
from vector2.db import Model, db, get, key
from vector2.flags import flags


@flags
class Switches:
    search: bool = False


class Word(Model, table="explain_word"):
    id: int = key()
    text: str


@repo
class Words:
    switches: Switches

    @db
    def one(self, id: int) -> Word:
        return get(Word, id)


@repo
class Plain:
    @db
    def one(self, id: int) -> Word:
        return get(Word, id)


@unit(path="/w")
class Show:
    words: Words

    @query(path="/flagged/{id}", public=True)
    async def a(self, id: int) -> Word:
        return await self.words.one(id)


@unit(path="/p")
class Bare:
    words: Plain

    @query(path="/plain/{id}", public=True)
    async def a(self, id: int) -> Word:
        return await self.words.one(id)


app = App(Show, Bare, config='''CONFIG''', tokens={'key': Caller('acme', 'ann')})
"""


def explained(folder, target):
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", target, "--json"],
        cwd=folder, capture_output=True, text=True, timeout=60,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_two_events_of_one_name_stay_apart(tmp_path):
    for package, unit in (("orders", "Orders"), ("stock", "Stock")):
        (tmp_path / package).mkdir()
        (tmp_path / package / "__init__.py").write_text(FEATURE.replace("UNIT", unit), encoding="utf-8")
    (tmp_path / "app.py").write_text(
        "import orders\nimport stock\nfrom vector2 import App\n\n"
        "app = App(orders.made, stock.made, config='[server]\\nhttp_tcp = true\\n')\n",
        encoding="utf-8",
    )
    found = explained(tmp_path, "app.py:app")
    events = {one["id"]: one for one in found["events"]}
    assert sorted(events) == ["orders.Changed", "stock.Changed"], events
    for feature, unit in (("orders", "Orders"), ("stock", "Stock")):
        senders = events[f"{feature}.Changed"]["sent_by"]
        assert senders and all(one.startswith(f"{feature}.") for one in senders), events
        route = next(one for one in found["routes"] if one["path"] == f"/{feature}/touch")
        assert route["events"] == [f"{feature}.Changed"], route


def test_a_route_that_reaches_flags_goes_through_python(tmp_path):
    root = Path(vector2.__file__).parent
    if any(not (root / module / "module.toml").is_file() for module in ("db", "flags", "sqlite")):
        pytest.skip("install flags, db, and sqlite wheels")
    config = (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "flags"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/words.db"\n'
        '[flags]\nnamespace = "explain_test"\n'
    )
    (tmp_path / "shown.py").write_text(FLAGS_APP.replace("CONFIG", config), encoding="utf-8")
    routes = {one["path"]: one["notes"][0] for one in explained(tmp_path, "shown.py:app")["routes"]}
    assert routes["/p/plain/{id}"] == "without Python", routes
    assert routes["/w/flagged/{id}"] == "through Python: feature flags are asked in Python", routes
