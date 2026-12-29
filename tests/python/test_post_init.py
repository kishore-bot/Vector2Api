"""A check over several fields in a class of the body: a `ValueError` or
`Invalid` raised in `__post_init__` is a 422 with one entry of `fields` for each
object that refused."""

import asyncio
import logging
from dataclasses import dataclass

from conftest import TCP
from vector2 import App, Invalid, VectorError, command, on_error, service, unit


@dataclass
class Span:
    low: int
    high: int

    def __post_init__(self):
        if self.low > self.high:
            raise ValueError("low is above high")
        if self.low == 13:
            raise Invalid("thirteen is not taken")
        if self.low == 99:
            raise RuntimeError("a fault of the app")


@dataclass
class Plan:
    name: str
    span: Span
    more: list[Span]

    def __post_init__(self):
        if self.name == "no":
            raise ValueError("this name is taken")


@unit
class Plans:
    @command(public=True)
    def make(self, plan: Plan) -> str:
        return plan.name

    @command(public=True)
    def one(self, span: Span) -> int:
        return span.high - span.low

    @command(public=True)
    def many(self, spans: list[Span]) -> int:
        return len(spans)


def plan(name="a", span=(1, 2), more=()):
    spans = [{"low": low, "high": high} for low, high in more]
    return {"name": name, "span": {"low": span[0], "high": span[1]}, "more": spans}


def found(reply):
    assert (reply.status, reply.error) == (422, "E_VALIDATION"), reply.text
    assert all((one["in"], one["rule"]) == ("body", "check") for one in reply.json["error"]["fields"]), reply.text
    return [(one["field"], one["message"]) for one in reply.json["error"]["fields"]]


async def test_the_place_of_each_object_that_refused(serving):
    async with serving(App(Plans, config=TCP)) as (client, _):
        async def ask(path, body):
            return await client.call("POST", f"/plans/{path}", body)

        assert (await ask("make", plan())).status == 200
        assert found(await ask("make", plan(name="no"))) == [("", "this name is taken")]
        assert found(await ask("make", plan(span=(3, 2)))) == [("span", "low is above high")]
        assert found(await ask("make", plan(more=[(1, 2), (13, 14)]))) == [("more[1]", "thirteen is not taken")]
        # Two at once; the class around them is not built then.
        assert found(await ask("make", plan(name="no", span=(5, 4), more=[(9, 8)]))) == [
            ("span", "low is above high"), ("more[0]", "low is above high")]
        assert found(await ask("one", {"low": 2, "high": 1})) == [("", "low is above high")]
        assert found(await ask("many", [{"low": 1, "high": 2}, {"low": 2, "high": 1}])) == [("[1]", "low is above high")]
        assert len(found(await ask("many", [{"low": 2, "high": 1}] * 50))) == 20
        # A wrong type is told first: nothing is built then.
        reply = await ask("one", {"low": "2", "high": 1})
        assert reply.json["error"]["fields"][0]["rule"] == "type", reply.text


async def test_every_other_exception_is_a_500(serving, caplog):
    async with serving(App(Plans, config=TCP)) as (client, _):
        with caplog.at_level(logging.ERROR, logger="vector2"):
            reply = await client.call("POST", "/plans/one", {"low": 99, "high": 100})
            await asyncio.sleep(0.05)
        assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text
        assert "a fault of the app" in caplog.text and "Traceback" in caplog.text, caplog.text
        assert "a fault of the app" not in reply.text


@service
class Words:
    @on_error(Invalid)
    def invalid(self, error: Invalid) -> VectorError:
        return Invalid("worded", fields=error.fields)


async def test_on_error_and_problem_json(serving):
    async with serving(App(Plans, config=TCP, provide=[Words])) as (client, _):
        reply = await client.call("POST", "/plans/one", {"low": 2, "high": 1})
        assert reply.json["error"]["message"] == "worded" and found(reply) == [("", "low is above high")]
    async with serving(App(Plans, config=TCP + 'errors = "problem"\n')) as (client, _):
        reply = await client.call("POST", "/plans/one", {"low": 2, "high": 1})
        assert reply.status == 422 and reply.json["fields"][0]["rule"] == "check", reply.text
