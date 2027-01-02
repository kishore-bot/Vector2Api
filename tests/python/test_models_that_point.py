"""A model that no `@db` function uses but that points to one that does is known
to the engine, for the remove of MongoDB. It gets no table.

Needs the modules db and sqlite; the database is a new file in the folder of the
test."""

import os
import sqlite3
from typing import Annotated

import pytest

from conftest import TCP, file_app, make_tables
from vector2 import unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Ref, add, db, key, referring  # noqa: E402


class Crew(Model, table="mp_crew"):
    id: int = key()
    name: str


class Badge(Model, table="mp_badge"):
    id: int = key()
    crew: Annotated[int | None, Ref(Crew, on_delete="set_null")] = None


class Pin(Model, table="mp_pin"):
    id: int = key()
    badge: Annotated[int, Ref("Badge")]


class Apart(Model, table="mp_apart"):
    id: int = key()


class Wrong(Model, table="mp_wrong"):
    """No function uses it, and its link has another type than the key."""

    id: int = key()
    crew: Annotated[str, Ref(Crew)]


@unit(path="/crews")
class Crews:
    @db
    def add(self, name: str) -> int:
        return add(Crew(name=name)).id


def test_the_models_that_point_to_a_used_one_are_found_also_through_another():
    found = referring.models((Crew,))
    assert {Badge, Pin} <= set(found) and Apart not in found and Crew not in found


async def test_an_app_with_such_a_model_starts_and_makes_no_table_for_it(tmp_path):
    path = tmp_path / "pointing_test.db"
    config = f'{TCP}[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "{path.as_posix()}"\n'
    await make_tables(file_app(tmp_path, config, Crews), tmp_path)
    with sqlite3.connect(path) as found:
        tables = {row[0] for row in found.execute("SELECT name FROM sqlite_master WHERE type = 'table'")}
    assert "mp_crew" in tables and "mp_badge" not in tables
