"""422 for input that was read and breaks a rule, 400 for input that cannot be read."""

from dataclasses import dataclass
from typing import Annotated

import pytest

from conftest import TCP
from vector2 import App, Invalid, MaxLen, MinLen, Range, command, query, unit


@dataclass
class NewUser:
    name: Annotated[str, MinLen(2), MaxLen(5)]
    age: Annotated[int, Range(0, 150)]


@unit
class Users:
    @command(public=True)
    def create(self, new: NewUser) -> str:
        return new.name

    @query(public=True, path="/{id}")
    def get(self, id: int, limit: int = 5) -> int:
        return id + limit

    @query(public=True)
    def refuse(self) -> str:
        raise Invalid("this one is refused")


def rules(reply):
    body = reply.json.get("error", reply.json)
    return [(one["field"], one["rule"], one.get("limit")) for one in body["fields"]]


@pytest.mark.parametrize("shape", ["", 'errors = "problem"\n'])
async def test_broken_rules_are_422_with_all_problems(serving, shape):
    async with serving(App(Users, config=TCP + shape)) as (client, _):
        reply = await client.call("POST", "/users/create", {"name": "a", "age": 200, "x": "secret-value"})
        assert reply.status == 422
        assert (reply.json if shape else reply.json["error"])["code"] == "E_VALIDATION"
        assert rules(reply) == [("name", "min_length", 2), ("age", "max", 150), ("x", "unknown", None)]
        assert "secret-value" not in reply.text
        reply = await client.call("POST", "/users/create", {"name": "abcdefg"})
        assert rules(reply) == [("name", "max_length", 5), ("age", "required", None)]
        reply = await client.call("GET", "/users/abc?limit=x&other=1")
        assert reply.status == 422
        assert [one[1] for one in rules(reply)] == ["type", "type", "unknown"]


async def test_what_cannot_be_read_is_400(serving):
    async with serving(App(Users, config=TCP)) as (client, _):
        for body in [b"{\"name\":", b"not json", b"\xff\xfe", b"{} trailing"]:
            reply = await client.call("POST", "/users/create", body)
            assert (reply.status, reply.error) == (400, "E_BAD_REQUEST"), body
        assert "line 1, column" in (await client.call("POST", "/users/create", b"{")).json["error"]["fields"][0]["message"]
        reply = await client.call("GET", "/users/1?limit")
        assert (reply.status, reply.error) == (400, "E_BAD_REQUEST")
        reply = await client.call("POST", "/users/create", b"{}", {"content-type": "text/plain"})
        assert reply.status == 415
        reply = await client.call("POST", "/users/create", b"")
        assert (reply.status, rules(reply)) == (422, [("", "required", None)])


async def test_invalid_of_a_handler_is_422(serving):
    async with serving(App(Users, config=TCP)) as (client, _):
        reply = await client.call("GET", "/users/refuse")
        assert (reply.status, reply.error) == (422, "E_VALIDATION")
        assert "fields" not in reply.json["error"]


CONFIG = """
[modules]
use = ["languages"]
[languages]
fallback = "en"
available = ["en", "de"]
keys = ["error.rule.min_length(limit)", "error.rule.required"]
"""


async def test_rules_in_the_language_of_the_client(serving, tmp_path):
    pytest.importorskip("vector2.languages")
    folder = tmp_path / "locales"
    folder.mkdir()
    (folder / "en.toml").write_text('[error.rule]\nmin_length = "At least {limit}"\nrequired = "Missing"\n', encoding="utf-8")
    (folder / "de.toml").write_text('[error.rule]\nmin_length = "Mindestens {limit}"\nrequired = "Fehlt"\n', encoding="utf-8")
    from conftest import file_app

    async with serving(file_app(tmp_path, TCP + CONFIG, Users)) as (client, _):
        reply = await client.call("POST", "/users/create", {"name": "a"}, {"accept-language": "de"})
        assert [one["message"] for one in reply.json["error"]["fields"]] == ["Mindestens 2", "Fehlt"]
        assert reply.headers["content-language"] == "de"
        reply = await client.call("POST", "/users/create", {"name": "ab", "age": 200}, {"accept-language": "de"})
        assert reply.json["error"]["fields"][0]["message"] == "must be at most 150"


async def test_openapi_lists_both(serving):
    async with serving(App(Users, config=TCP + '[modules]\nuse = ["openapi"]\n')) as (client, _):
        document = (await client.call("GET", "/openapi.json")).json
        create = document["paths"]["/users/create"]["post"]["responses"]
        assert set(create) >= {"200", "400", "422"}
        assert create["422"]["$ref"].endswith("/Invalid")
        entry = document["components"]["schemas"]["Error"]["properties"]["error"]["properties"]["fields"]
        assert {"rule", "limit"} <= set(entry["items"]["properties"])
