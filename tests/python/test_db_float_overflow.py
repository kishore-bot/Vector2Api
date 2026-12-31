"""Arithmetic in `change` that passes what a float holds: refused, as PostgreSQL
and MySQL do. Infinity in a row would make every read of the list fail.

Needs the modules `sqlite` and `testing`."""

import pytest

pytest.importorskip("vector2.sqlite")
testing = pytest.importorskip("vector2.testing")

from conftest import file_app  # noqa: E402
from vector2 import command, query, unit  # noqa: E402
from vector2.db import Model, add, change, db, find, key


class Reading(Model, table="float_overflow_reading"):
    id: int = key()
    value: float


@unit(path="/r")
class Readings:
    @command(public=True)
    @db
    def add_one(self, value: float) -> Reading:
        return add(Reading(value=value))

    @command(public=True)
    @db
    def grow(self, by: float) -> None:
        change(Reading, value=Reading.value + by, where=[Reading.id == 1])

    @command(public=True)
    @db
    def scale(self, by: float) -> None:
        change(Reading, value=Reading.value * by, where=[Reading.id == 1])

    @query(public=True)
    @db
    def all(self) -> list[Reading]:
        return find(Reading, limit=5)


@pytest.mark.parametrize("path", ["/r/grow?by=1e308", "/r/scale?by=10", "/r/scale?by=-10"])
async def test_a_float_that_passes_the_largest_is_refused_and_the_list_stays(tmp_path, path):
    config = '[modules]\nuse = ["db", "sqlite", "testing"]\n[db]\nkind = "sqlite"\nname = ":memory:"\n'
    async with testing.Client(file_app(tmp_path, config, Readings)) as client:
        assert (await client.post("/r/add-one?value=1e308")).status == 200
        assert (await client.post(path)).status == 422
        listed = await client.get("/r/all")
        assert (listed.status, listed.json) == (200, [{"id": 1, "value": 1e308}])
