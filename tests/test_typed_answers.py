"""A route's answer is a class with named fields. A `dict`, `Any` or no type is refused at start."""

from collections.abc import AsyncIterator, Sequence
from dataclasses import dataclass
from enum import Enum
from typing import Any, Literal, TypedDict

import pytest

from vector2 import App, Flow, Reply, StartupError, query, stream, unit
from vector2.data.model import Model, key


@dataclass
class Price:
    amount: int
    currency: str


@dataclass
class Bag:
    values: dict


class Row(TypedDict):
    name: str


type Loose = dict[str, int]


@dataclass
class Page[T]:
    items: list[T]
    total: int


@dataclass
class Node:
    name: str
    children: "list[Node]"


class Colour(Enum):
    RED = "red"


class Note(Model):
    number: int = key()
    text: str


def build(answer):
    """Starts an app with one query, or one stream, that says it returns `answer`."""
    mark = stream if answer in (AsyncIterator[dict], AsyncIterator[Price], Flow[Price], Flow[dict]) else query

    async def one(self):
        return None

    if answer is not ...:
        one.__annotations__["return"] = answer
    return App(unit(type("Things", (), {"one": mark(public=True)(one)})), config={})


@pytest.mark.parametrize("answer", [
    dict, dict[str, Any], dict[str, int], list[dict], Any, object, list, Bag, Row, dict | None,
    AsyncIterator[dict], Flow[dict], Loose, Page[dict], Page[Any], Sequence[dict], Sequence, list[Page[dict]],
])
def test_an_answer_without_named_fields_is_refused(answer):
    with pytest.raises(StartupError, match="Return a dataclass|list\\[Order\\]"):
        build(answer)


def test_an_answer_without_a_return_type_is_refused():
    with pytest.raises(StartupError, match="needs a return type"):
        build(...)


@pytest.mark.parametrize("answer", [
    Price, Note, list[Note], tuple[int, str], tuple[Price, ...], None, Page[Price], Page[Page[Price]], Sequence[Price], Node, Colour,
    str, bytes, list[str],
    Literal["on", "off"], Reply, AsyncIterator[Price], Flow[Price],
])
def test_a_typed_answer_is_accepted(answer):
    build(answer)
