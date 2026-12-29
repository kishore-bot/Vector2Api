"""The decorator: its mark, its name, the refusal of an async def, and what the
startup does with the numbers that the engine gives (a fake engine, no native module)."""

import asyncio

import pytest
from models import Task
from vector2 import _engine
from vector2.db import db, find
from vector2.db.decorator import DECLARED_ATTR, DIRECT_ATTR
from vector2.db.load import prepare
from vector2.errors import StartupError


class Unit:
    @db("logs")
    def tasks_of(self, project: int) -> list[Task]:
        return find(Task, where=[Task.project_id == project])


class Loose:
    @db
    def early(self, id: int) -> list[Task]:
        return find(Task, where=[Task.id == id])


def test_db_keeps_its_name_database_and_owner_before_startup() -> None:
    declared = getattr(Unit.tasks_of, DECLARED_ATTR)
    assert declared.name == "tasks_of"
    assert declared.database == "logs"


def test_db_without_a_name_is_the_main_database() -> None:
    assert getattr(Loose.early, DECLARED_ATTR).database is None


def test_a_bad_database_name_is_refused() -> None:
    with pytest.raises(StartupError, match="needs a database name"):

        @db("Bad Name")
        def bad(self, id: int) -> list[Task]:
            return find(Task, where=[Task.id == id])


def test_an_async_def_cannot_be_a_plan() -> None:
    with pytest.raises(StartupError, match="plan-await"):

        @db
        async def bad(self, id: int) -> list[Task]:
            return find(Task, where=[Task.id == id])


def test_startup_loads_each_database_entry_and_sets_the_direct_route(monkeypatch) -> None:
    calls = []

    def fake_call(service, args, none, entry):
        calls.append((service, args, none, entry))
        return [7]

    monkeypatch.setattr(_engine, "module_call", fake_call, raising=False)
    prepare([Unit])
    service, args, none, entry = calls[-1]
    assert service == "db.load/1"
    assert entry == "logs"
    assert args[0] == "logs" and isinstance(args[2], tuple)
    assert getattr(Unit.tasks_of, DIRECT_ATTR) == (Unit.tasks_of, "db.run/1", "logs", 7, True, False)


def test_every_start_loads_the_plans_again(monkeypatch) -> None:
    calls = []

    def fake_call(service, args, none, entry):
        calls.append(service)
        return [9]

    monkeypatch.setattr(_engine, "module_call", fake_call, raising=False)
    prepare([Unit])
    prepare([Unit])
    assert calls.count("db.load/1") == 2
    assert getattr(Unit.tasks_of, DIRECT_ATTR)[3] == 9


def test_a_method_outside_the_units_is_not_loaded() -> None:
    with pytest.raises(RuntimeError, match="is not loaded"):
        asyncio.run(Loose().early(1))
