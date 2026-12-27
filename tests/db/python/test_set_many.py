"""`set_many`: what is recorded, and what is refused at startup."""

import dataclasses
import uuid

from helpers import plan_of, refused
from vector2.db import Model, db, key, set_many, version


class Row(Model, tenant=True, table="sm_plain"):
    id: uuid.UUID = key()
    tenant_id: str
    position: int
    note: str | None = None
    rev: int = version()


@dataclasses.dataclass
class Move:
    id: uuid.UUID
    position: int


@dataclasses.dataclass
class Moves:
    moves: list[Move]


@dataclasses.dataclass
class TextKey:
    id: str
    position: int


@dataclasses.dataclass
class NoKey:
    position: int


@dataclasses.dataclass
class OnlyKey:
    id: uuid.UUID


@dataclasses.dataclass
class Unknown:
    id: uuid.UUID
    place: int


@dataclasses.dataclass
class WrongKind:
    id: uuid.UUID
    position: str


@dataclasses.dataclass
class MayBeNone:
    id: uuid.UUID
    position: int | None


@dataclasses.dataclass
class Version:
    id: uuid.UUID
    rev: int


@dataclasses.dataclass
class Tenant:
    id: uuid.UUID
    tenant_id: str


def test_the_step_holds_the_list_the_key_and_the_fields():
    @db
    def move(self, new: Moves) -> None:
        set_many(Row, new.moves)

    plan, _ = plan_of(move.__wrapped__)
    assert plan[1] == (("set_many", 0, ("arg", 0, (0,)), ("item", (0,)), ((2, ("item", (1,))),)),)


def test_a_key_may_be_text():
    @db
    def move(self, rows: list[TextKey]) -> None:
        set_many(Row, rows)

    assert plan_of(move.__wrapped__)[0][1][0][0] == "set_many"


def _refused(hint) -> str:
    def move(self, rows: hint) -> None:
        set_many(Row, rows)

    return refused(move)


def test_what_is_refused_at_startup():
    assert "needs the field id" in _refused(list[NoKey])
    assert "has no field to write" in _refused(list[OnlyKey])
    assert "place is not a field of Row" in _refused(list[Unknown])
    assert "position is text, but Row.position is int" in _refused(list[WrongKind])
    assert "may be None" in _refused(list[MayBeNone])
    assert "would write every field" in _refused(list[Row])
    assert "list argument of a dataclass" in _refused(list[int])
    assert "list argument of a dataclass" in _refused(Move)
    assert "tenant_id" in _refused(list[Tenant])
