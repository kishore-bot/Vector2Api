"""`vector2.testing.Client` sends a time, a duration and a set in a body and in the query."""

from dataclasses import dataclass
from datetime import time, timedelta
from typing import Annotated

import pytest

pytest.importorskip("vector2.testing")

from conftest import file_app  # noqa: E402
from vector2 import Query, command, query, unit  # noqa: E402
from vector2.testing import Client  # noqa: E402


@dataclass
class Shift:
    start: time
    length: timedelta
    days: set[str]


@unit
class Shifts:
    @command(public=True)
    async def plan(self, new: Shift) -> Shift:
        return new

    @query(public=True)
    async def find(self, start: time, length: timedelta, days: Annotated[set[int], Query()]) -> Shift:
        return Shift(start, length, {str(day) for day in days})


async def test_the_new_types_are_sent_as_the_app_reads_them(tmp_path):
    app = file_app(tmp_path, '[modules]\nuse = ["testing"]\n', Shifts)
    async with Client(app) as client:
        made = await client.post("/shifts/plan", json=Shift(time(14, 30), timedelta(hours=1.5), {"tue", "mon"}))
        assert (made.status, made.json) == (200, {"start": "14:30:00", "length": "PT1H30M", "days": ["mon", "tue"]})
        query_ = {"start": time(9), "length": timedelta(days=1), "days": {2, 1}}
        found = await client.get("/shifts/find", query=query_)
        assert (found.status, found.json) == (200, {"start": "09:00:00", "length": "P1D", "days": ["1", "2"]}), found.body
