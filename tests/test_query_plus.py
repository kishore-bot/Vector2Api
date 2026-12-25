"""A plus sign in a query is a space, so our own clients must send a real plus as %2B."""

from datetime import datetime

import pytest

from vector2 import App, command, query, unit
from vector2.api.address import find, target


@unit
class Notes:
    @query(public=True)
    def echo(self, word: str, since: datetime | None = None) -> list[str]:
        return [word]

    @command(method="PUT", path="/{key}", public=True)
    def put(self, key: str, word: str) -> str:
        return word


@pytest.fixture
def app():
    return App(Notes)


def test_vector_call_sends_a_plus_as_percent_2b(app):
    path = target(find(app, "Notes.echo"), ["word=a+b c", "since=2026-12-20T10:00:00+01:00"])
    assert path.endswith("?word=a%2Bb%20c&since=2026-12-20T10%3A00%3A00%2B01%3A00"), path


def test_vector_call_keeps_a_plus_in_the_path(app):
    path = target(find(app, "Notes.put"), ["key=a+b", "word=x"])
    assert path.split("?")[0].endswith("/a%2Bb"), path
