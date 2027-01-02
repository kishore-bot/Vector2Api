"""Arithmetic in `change` that passes what a float holds: refused, as PostgreSQL
and MySQL do. Infinity in a row would make every read of the list fail.

Needs the modules `sqlite` and `testing`."""

from dataclasses import dataclass
from typing import Annotated

import pytest

pytest.importorskip("vector2.sqlite")
testing = pytest.importorskip("vector2.testing")

from conftest import file_app  # noqa: E402
from vector2 import command, query, unit  # noqa: E402
from vector2.db import Model, Sum, add, change, db, find, group, key


class Reading(Model, table="float_overflow_reading"):
    id: int = key()
    value: float
    tag: int


@dataclass
class Total:
    tag: int
    all: Annotated[float, Sum(Reading.value)]


@unit(path="/r")
class Readings:
    @command(public=True)
    @db
    def add_one(self, value: float) -> Reading:
        return add(Reading(value=value, tag=0))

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

    @query(public=True)
    @db
    def totals(self) -> list[Total]:
        return group(Total, of=Reading, limit=5)

    @db
    def summed(self) -> list[Total]:
        return group(Total, of=Reading, limit=5)

    @query(public=True)
    async def totals_py(self) -> list[Total]:
        out = await self.summed()
        return out


@pytest.mark.parametrize("path", ["/r/grow?by=1e308", "/r/scale?by=10", "/r/scale?by=-10"])
async def test_a_float_that_passes_the_largest_is_refused_and_the_list_stays(tmp_path, path):
    config = '[modules]\nuse = ["db", "sqlite", "testing"]\n[db]\nkind = "sqlite"\nname = ":memory:"\n'
    async with testing.Client(file_app(tmp_path, config, Readings)) as client:
        assert (await client.post("/r/add-one?value=1e308")).status == 200
        assert (await client.post(path)).status == 422
        listed = await client.get("/r/all")
        assert (listed.status, listed.json) == (200, [{"id": 1, "value": 1e308, "tag": 0}])


@pytest.mark.parametrize("path", ["/r/totals", "/r/totals-py"])
async def test_a_sum_of_rows_past_the_largest_float_is_refused_not_a_crash(tmp_path, path):
    config = '[modules]\nuse = ["db", "sqlite", "testing"]\n[db]\nkind = "sqlite"\nname = ":memory:"\n'
    async with testing.Client(file_app(tmp_path, config, Readings)) as client:
        assert (await client.post("/r/add-one?value=1e308")).status == 200
        assert (await client.post("/r/add-one?value=1e308")).status == 200
        assert (await client.get(path)).status == 422
