"""Unions in body fields: each JSON kind is read by the one member that takes it."""

from dataclasses import dataclass, make_dataclass
from datetime import date

import pytest
from test_schema import fields, talk

from vector2 import App, Model, StartupError, command, key, query, unit
from vector2.api.openapi import openapi
from vector2.data.model import meta_of


@dataclass
class Box:
    v: int | str | None


@unit
class Pick:
    @command(path="/", public=True)
    def put(self, box: Box) -> Box:
        return box


def test_openapi_says_any_of_the_members_for_a_union_field():
    body = openapi(App(Pick))["paths"]["/pick"]["post"]["requestBody"]["content"]["application/json"]["schema"]
    if "$ref" in body:
        body = openapi(App(Pick))["components"]["schemas"][body["$ref"].rsplit("/", 1)[-1]]
    schema = body
    assert schema["properties"]["v"] == {
        "anyOf": [
            {
                "anyOf": [
                    {"type": "integer", "minimum": -(2**63), "maximum": 2**63 - 1},
                    {"type": "string", "minLength": 0, "maxLength": 4096, "x-vector-max-bytes": 16384},
                ]
            },
            {"type": "null"},
        ]
    }, schema


def test_a_union_reads_each_json_kind_with_its_own_member(tls):
    replies = talk(
        App(Pick),
        tls,
        ("POST", "/pick", {"v": 5}),
        ("POST", "/pick", {"v": "5"}),
        ("POST", "/pick", {"v": None}),
        ("POST", "/pick", {"v": True}),
        ("POST", "/pick", {"v": 1.5}),
    )
    assert replies[0] == (200, {"v": 5})
    assert replies[1] == (200, {"v": "5"}), "text is never read as a number"
    assert replies[2] == (200, {"v": None})
    assert fields(replies[3]) == {"body v": "must be a whole number or text"}
    assert fields(replies[4]) == {"body v": "must be a whole number"}, "the number member says why"


def _unit_with_body(hint):
    Bad = make_dataclass("Bad", [("v", hint)])

    @unit
    class Bad_:
        @command(path="/", public=True)
        def put(self, bad: Bad) -> None:
            return None

    return Bad_


@pytest.mark.parametrize(
    ("hint", "message"),
    [
        (date | str, "Write str alone"),
        (int | float, "Write float alone"),
        (list[int] | list[str], "both take JSON list values"),
    ],
)
def test_a_union_that_json_cannot_tell_apart_is_refused_at_startup(hint, message):
    with pytest.raises(StartupError, match=message):
        App(_unit_with_body(hint))


def test_a_union_is_refused_in_a_query_value():
    @unit
    class Find:
        @query(public=True)
        def find(self, value: int | str) -> None:
            return None

    with pytest.raises(StartupError, match="is a union"):
        App(Find)


def test_a_union_is_refused_as_a_column_at_startup():
    class Note(Model):
        id: int = key()
        text: int | str

    with pytest.raises(StartupError, match="a union cannot be a column"):
        meta_of(Note).columns
