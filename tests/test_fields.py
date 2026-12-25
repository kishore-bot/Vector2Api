"""Email, Url and Pattern: refused by the engine before any Python runs."""

import contextlib
import json
from dataclasses import dataclass
from typing import Annotated

import pytest

from vector2 import App, Caller, MaxLen, Model, StartupError, command, key, query, unit
from vector2.api.openapi import openapi
from vector2.config.settings import Config
from vector2.core.unit import Email, Pattern, Schemes, Url
from vector2.core.types import shape_of
from vector2.data.db import open_db
from vector2.jobs.api import _fingerprint
from vector2.testing import TestApp

TOKENS = {"demo": Caller("acme", "ann", ("people:write",))}
Code = Annotated[str, Pattern(r"[A-Z]{3}-[0-9]+")]
RAN: list[str] = []


@dataclass
class Person:
    email: Email
    site: Url | None = None
    codes: Annotated[list[Code], MaxLen(3)] = None


@unit
class People:
    @command(path="/", public=True)
    def add(self, person: Person) -> str:
        RAN.append(person.email)
        return person.email

    @query(path="/find/{code}", public=True)
    def find(self, code: Code, mail: Email | None = None,
             secure: Annotated[str, Schemes("https")] = "https://example.com") -> str:
        RAN.append(code)
        return code


def problems(reply) -> list[str]:
    assert reply.status == 400, reply.body
    return [field["field"] for field in reply.json["error"]["fields"]]


@contextlib.asynccontextmanager
async def served():
    RAN.clear()
    async with TestApp(App(People)) as test:
        yield test


@pytest.mark.parametrize("email", ["ann", "ann@", "@example.com", "ann@example", "a b@example.com",
                                   "a..b@example.com", "ann@@example.com", "ann@-x.com",
                                   "ann@example.com\n", "a" * 65 + "@example.com"])
async def test_a_bad_email_never_reaches_python(email):
    async with served() as test:
        reply = await test.request("POST", "/people", body=json.dumps({"email": email}).encode(),
                                   headers=[("content-type", "application/json")])
        assert problems(reply) == ["email"]
        assert email.strip() not in reply.body.decode() or email == "ann"
        assert RAN == []


@pytest.mark.parametrize("site", ["javascript://x", "ftp://example.com", "example.com", "http://",
                                  "http://a b.com", "http://user:pw@example.com", "http://ex\\ample.com",
                                  "http://good.com@example.com", "http://example.com/a\\b",
                                  "http://[zz]", "http://example.com:99999", "http://example.com:x"])
async def test_a_bad_url_is_refused(site):
    async with served() as test:
        reply = await test.call("People.add", data={"email": "ann@example.com", "site": site})
        assert problems(reply) == ["site"]
        assert RAN == []


async def test_good_values_and_values_inside_lists():
    async with served() as test:
        good = {"email": "Ann.O+x@sub.example.com", "site": "HTTPS://[::1]:8443/a?b=c", "codes": ["ABC-1"]}
        assert (await test.call("People.add", data=good)).status == 200
        for bad in ("abc-1", "ABC-1x", "xABC-1", "ABC-1\n"):
            assert problems(await test.call("People.add", data=good | {"codes": ["ABC-1", bad]})) == ["codes[1]"]


async def test_path_and_query_values_are_checked_too():
    async with served() as test:
        assert (await test.call("People.find", {"code": "ABC-12"})).status == 200
        assert problems(await test.call("People.find", {"code": "ABC"})) == ["code"]
        assert problems(await test.call("People.find", {"code": "ABC-1", "mail": "no"})) == ["mail"]
        assert problems(await test.call("People.find", {"code": "ABC-1", "secure": "http://example.com"})) == ["secure"]
        assert RAN == ["ABC-12"]


async def test_a_pattern_cannot_backtrack_for_long():
    @unit
    class Slow:
        @command(path="/", public=True)
        def add(self, text: Annotated[str, Pattern(r"(a+)+$")]) -> int:
            return 1

    async with TestApp(App(Slow)) as test:
        reply = await test.call("Slow.add", {"text": "a" * 4000 + "!"}, timeout=5)
        assert reply.status == 400


def test_openapi_says_what_is_accepted():
    body = openapi(App(People))["paths"]["/people"]["post"]["requestBody"]["content"]["application/json"]["schema"]
    schema = body["properties"] if "properties" in body else None
    assert schema is not None, body
    assert schema["email"]["format"] == "email"
    assert schema["email"]["maxLength"] == 254
    assert schema["site"]["anyOf"][0]["format"] == "uri"
    assert schema["codes"]["items"]["pattern"] == "^(?:[A-Z]{3}-[0-9]+)$"


@pytest.mark.parametrize("hint, text", [
    (Annotated[str, Pattern("(")], "regex"),
    (Annotated[str, Pattern("a)|(b")], "regex"),
    (Annotated[str, Pattern(r"(?=a)b")], "look-ahead"),
    (Annotated[str, Pattern("a{1000000}{1000000}")], "size"),
    (Annotated[str, Pattern("(?:a{1000}){60}")], "size"),
    (Annotated[str, Pattern("")], "needs a regular expression"),
    (Annotated[int, Pattern("1")], "does not apply"),
    (Annotated[str, Schemes()], "needs a scheme"),
    (Annotated[str, Schemes("HTTP")], "small letters"),
    (Annotated[Email, Schemes("https")], "not both"),
])
def test_a_bad_rule_stops_the_start(hint, text):
    @unit
    class Bad:
        @query(public=True)
        def one(self, value: hint) -> int:
            return 1

    with pytest.raises(StartupError, match=text):
        App(Bad)


def test_a_default_must_keep_its_rule():
    @unit
    class Bad:
        @query(public=True)
        def one(self, mail: Email = "nobody") -> int:
            return 1

    with pytest.raises(StartupError):
        App(Bad)


class Contact(Model, table="field_contacts", tenant=True):
    id: int = key()
    tenant_id: str
    email: Email
    code: Code


async def test_routes_without_python_check_the_model_fields(database):
    @unit
    class Fast:
        add = query(Contact, path="/", allow="people:write").create(Contact.email, Contact.code)
        one = query(Contact, allow="people:write").get()

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Contact)
    async with TestApp(App(Fast, tokens=TOKENS, config={"database": database})) as test:
        bad = await test.call("Fast.add", data={"email": "no", "code": "no"}, token="demo")
        assert sorted(problems(bad)) == ["code", "email"]
        good = await test.call("Fast.add", data={"email": "a@example.com", "code": "ABC-1"}, token="demo")
        assert good.status in (200, 201), good.body
        # The row is read back through the same shapes.
        assert (await test.call("Fast.one", {"id": good.json["id"]}, token="demo")).status == 200


def test_a_queued_job_knows_when_the_rule_of_a_text_changed():
    def print_of(hint):
        return _fingerprint(shape_of(hint, "Jobs.send"), "Jobs.send")

    plain = print_of(Annotated[str, MaxLen(254)])
    # Jobs that wait in the queue keep their fingerprint when they use none of the rules.
    assert len(plain) == 7
    assert len({plain, print_of(Email), print_of(Annotated[str, MaxLen(254), Pattern("a")]),
                print_of(Annotated[str, MaxLen(254), Pattern("b")])}) == 4
