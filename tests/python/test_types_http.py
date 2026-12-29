"""Types and validation over HTTP: every supported type round-trips, a wrong
body gives 422 with every problem listed, and rules from `fields` hold."""

from dataclasses import dataclass, field
from datetime import date, datetime
from decimal import Decimal
from enum import Enum
from typing import Annotated, Literal
from uuid import UUID

from vector2 import App, Email, MaxLen, MinLen, Pattern, Range, Schemes, Url, command, query, unit
from conftest import TCP


class Colour(Enum):
    RED = "red"
    BLUE = "blue"


@dataclass
class Every:
    number: int
    ratio: float
    text: str
    flag: bool
    day: date
    moment: datetime
    key: UUID
    money: Decimal
    colour: Colour
    mode: Literal["fast", "slow"]
    tags: list[str]
    maybe: int | None = None
    either: int | str = 0
    page: Annotated[int, Range(1, 100)] = 20


@dataclass
class Account:
    name: Annotated[str, MinLen(2), MaxLen(10)]
    code: Annotated[str, Pattern(r"[A-Z]{3}-[0-9]+")]
    mail: Email
    site: Url
    feed: Annotated[str, Schemes("https")]
    limit: Annotated[int, Range(min=0)] = 0


@unit
class Shapes:
    @command(public=True)
    def every(self, body: Every) -> Every:
        return body

    @command(public=True)
    def account(self, body: Account) -> Account:
        return body

    @query(public=True, path="/{number}")
    def number(self, number: int, scale: float = 1.0, label: str | None = None) -> str:
        return f"{number * scale}:{label}"


VALID_EVERY = {
    "number": 7, "ratio": 0.5, "text": "hi", "flag": True, "day": "2026-12-20",
    "moment": "2026-12-20T10:30:00Z", "key": "12345678-1234-5678-1234-567812345678", "money": "2.50",
    "colour": "red", "mode": "fast", "tags": ["a", "b"], "maybe": None, "either": "text", "page": 5,
}

VALID_ACCOUNT = {"name": "Ann", "code": "ABC-12", "mail": "a@example.com", "site": "https://example.com",
                 "feed": "https://example.com/feed"}


async def test_every_supported_type_round_trips(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/shapes/every", VALID_EVERY)
        assert reply.status == 200
        out = reply.json
        for key in ("number", "ratio", "text", "flag", "tags", "page", "either"):
            assert out[key] == VALID_EVERY[key], key
        assert out["day"] == "2026-12-20"
        assert out["moment"].startswith("2026-12-20T10:30:00")
        assert out["key"] == VALID_EVERY["key"]
        assert out["money"] == "2.50"
        assert out["colour"] == "red"
        assert out["mode"] == "fast"
        assert out["maybe"] is None


async def test_union_accepts_both_members(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        as_int = await client.call("POST", "/shapes/every", {**VALID_EVERY, "either": 3})
        as_str = await client.call("POST", "/shapes/every", {**VALID_EVERY, "either": "three"})
        assert as_int.json["either"] == 3
        assert as_str.json["either"] == "three"


async def test_defaults_fill_in_missing_keys(serving):
    app = App(Shapes, config=TCP)
    body = {k: v for k, v in VALID_EVERY.items() if k not in ("page", "either", "maybe")}
    async with serving(app) as (client, _):
        out = (await client.call("POST", "/shapes/every", body)).json
        assert out["page"] == 20
        assert out["either"] == 0
        assert out["maybe"] is None


async def test_wrong_body_lists_every_problem(serving):
    app = App(Shapes, config=TCP)
    bad = {**VALID_EVERY, "number": "seven", "colour": "green", "page": 500}
    del bad["tags"]
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/shapes/every", bad)
    assert reply.status == 422
    assert reply.error == "E_VALIDATION"
    fields = {problem["field"]: problem for problem in reply.json["error"]["fields"]}
    assert set(fields) == {"number", "colour", "page", "tags"}
    assert all(problem["in"] == "body" for problem in fields.values())
    assert fields["number"]["message"] == "must be a whole number"
    assert fields["tags"]["message"] == "is required"


async def test_unknown_key_is_a_problem(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/shapes/every", {**VALID_EVERY, "nope": 1})
    assert reply.status == 422
    assert {"in": "body", "field": "nope", "message": "is not a known field", "rule": "unknown"} in reply.json["error"]["fields"]


async def test_rules_on_fields_are_checked(serving):
    app = App(Shapes, config=TCP)
    cases = {
        "name": ("A", "at least"),
        "code": ("abc-12", "does not have the expected form"),
        "mail": ("not-an-address", "e-mail"),
        "site": ("ftp://example.com", "starts with http"),
        "feed": ("http://example.com/feed", "must be a URL"),
        "limit": (-1, "at least"),
    }
    async with serving(app) as (client, _):
        for field_name, (value, words) in cases.items():
            reply = await client.call("POST", "/shapes/account", {**VALID_ACCOUNT, field_name: value})
            assert reply.status == 422, field_name
            problems = {p["field"]: p["message"] for p in reply.json["error"]["fields"]}
            assert field_name in problems, field_name
            assert words in problems[field_name], (field_name, problems[field_name])


async def test_valid_account_is_accepted(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/shapes/account", VALID_ACCOUNT)
    assert reply.status == 200
    assert reply.json["limit"] == 0


async def test_query_and_path_values_are_typed(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        ok = await client.call("GET", "/shapes/4?scale=2.5&label=x")
        assert ok.status == 200
        assert ok.json == "10.0:x"
        bad_path = await client.call("GET", "/shapes/abc")
        assert bad_path.status == 422
        assert bad_path.json["error"]["fields"][0]["in"] == "path"
        bad_query = await client.call("GET", "/shapes/4?scale=fast")
        assert bad_query.status == 422
        assert bad_query.json["error"]["fields"][0]["in"] == "query"
        assert bad_query.json["error"]["fields"][0]["field"] == "scale"


async def test_body_that_is_not_json_gives_400_or_415(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        broken = await client.call("POST", "/shapes/every", b"{not json", {"content-type": "application/json"})
        assert broken.status == 400
        assert broken.error == "E_BAD_REQUEST"
        wrong_type = await client.call("POST", "/shapes/every", b"{}", {"content-type": "text/plain"})
        assert wrong_type.status == 415
        assert wrong_type.error == "E_MEDIA_TYPE"


async def test_body_that_is_a_list_instead_of_an_object_is_refused(serving):
    app = App(Shapes, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/shapes/every", [1, 2])
    assert reply.status == 422
    assert reply.error == "E_VALIDATION"
