"""`@on_error`: a method that makes the answer to an error, with injection."""

import asyncio
import dataclasses
import logging
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from conftest import TCP, Client
from vector2 import (
    App, Call, Caller, Conflict, Feature, Forbidden, Inject, Invalid, NotFound, Problem, StartupError, Unavailable,
    VectorError, command, on_error, provider, query, service, stream, unit,
)


class PaymentDown(Exception):
    pass


class CardDown(PaymentDown):
    pass


class Taken(Conflict):
    code = "E_TAKEN"


@dataclass
class Fields:
    name: str
    wanted: int


@dataclass
class Own:
    oops: str


@service
class Alerts:
    def __init__(self):
        self.told = []


@provider(scope="request")
class Audit:
    def __init__(self, alerts: Alerts):
        self.alerts = alerts


@service
class Faults:
    alerts: Alerts

    @on_error(PaymentDown)
    async def payment(self, error: PaymentDown, call: Call, log: Inject[Audit], caller: Caller | None) -> VectorError:
        await asyncio.sleep(0)
        who = None if caller is None else caller.user_id
        log.alerts.told.append((str(error), call.handler, call.method, call.path, who))
        return Unavailable("Paying does not work right now.", headers={"Retry-After": "30"})

    @on_error(CardDown)
    def card(self, error: CardDown) -> VectorError:
        return Conflict("another card", details=Fields("card", 2))

    @on_error(KeyError, status=418)
    async def key(self, error: KeyError) -> Own:
        return Own("no such key")

    @on_error(OverflowError)
    async def broken(self, error: OverflowError) -> VectorError:
        raise ValueError("the handler broke")

    @on_error(ZeroDivisionError)
    async def wrong(self, error: ZeroDivisionError) -> str:
        return "this is no answer"


@unit
class Shop:
    alerts: Alerts

    @query(public=True)
    async def pay(self) -> str:
        raise PaymentDown("no bank")

    @query(allow="shop:read")
    def mine(self) -> str:
        raise PaymentDown("no bank for you")

    @query(public=True)
    def card(self) -> str:
        raise CardDown("card")

    @query(public=True, path="/key")
    async def key_(self) -> str:
        return {}["x"]

    @query(public=True)
    def over(self) -> str:
        raise OverflowError("first fault")

    @query(public=True)
    def divide(self) -> int:
        return 1 // 0

    @query(public=True)
    def missing(self) -> str:
        raise NotFound("no such thing", details=Fields("thing", 1), headers={"X-Why": "gone"})

    @query(public=True)
    def bad_header(self) -> str:
        raise Conflict("no", headers={"Set-Cookie": "a=b"})

    @query(public=True)
    def told(self) -> int:
        return len(self.alerts.told)

    @stream(public=True)
    async def items(self) -> AsyncIterator[int]:
        raise PaymentDown("before the first")
        yield 1


TOKENS = {"ann": Caller("acme", "ann", ("shop:read",))}


def app(*more, config=TCP, **options):
    return App(Shop, *more, config=config, tokens=TOKENS, **options)


async def test_the_method_answers_with_what_it_is_given(serving):
    made = app(provide=[Faults])
    async with serving(made) as (client, _):
        for path in ["/shop/pay", "/shop/items"]:
            reply = await client.call("GET", path)
            assert (reply.status, reply.error) == (503, "E_UNAVAILABLE"), reply.text
            assert reply.headers["retry-after"] == "30"
        # Its own time stands alone, without the default of a 503.
        conn = await asyncio.to_thread(client.open, "GET", "/shop/pay")
        response = await asyncio.to_thread(conn.getresponse)
        assert response.headers.get_all("retry-after") == ["30"]
        conn.close()
        reply = await client.call("GET", "/shop/mine", headers=client.bearer("ann"))
        assert reply.status == 503
        # The same words about who may enter as before: the method is not reached.
        assert (await client.call("GET", "/shop/mine")).status == 401
        assert (await client.call("GET", "/shop/told")).json == 4


async def test_the_most_special_class_wins_and_details_go_out(serving):
    async with serving(app(provide=[Faults])) as (client, _):
        reply = await client.call("GET", "/shop/card")
        assert reply.json == {"error": {"code": "E_CONFLICT", "message": "another card", "details": {"name": "card", "wanted": 2}}}
        reply = await client.call("GET", "/shop/key")
        assert (reply.status, reply.json) == (418, {"oops": "no such key"})


async def test_a_fault_of_the_method_is_a_500_and_both_are_logged(serving, caplog):
    async with serving(app(provide=[Faults])) as (client, _):
        with caplog.at_level(logging.ERROR, logger="vector2"):
            for path in ["/shop/over", "/shop/divide"]:
                reply = await client.call("GET", path)
                assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text
            await asyncio.sleep(0.05)
        said = caplog.text
        assert "first fault" in said and "the handler broke" in said and "Give back a VectorError" in said, said


@pytest.mark.parametrize("shape", ["", 'errors = "problem"\n'])
async def test_details_and_headers_of_a_raised_error(serving, shape):
    async with serving(app(config=TCP + shape)) as (client, _):
        reply = await client.call("GET", "/shop/missing")
        assert reply.status == 404 and reply.headers["x-why"] == "gone"
        body = reply.json if shape else reply.json["error"]
        assert body["details"] == {"name": "thing", "wanted": 1}
        reply = await client.call("GET", "/shop/bad-header")
        assert (reply.status, "set-cookie" in reply.headers) == (500, False)
        # Without `@on_error` an own exception is a 500 as before.
        assert (await client.call("GET", "/shop/pay")).status == 500


def test_a_header_of_the_engine_and_a_broken_one_are_refused():
    for headers in [{"Content-Length": "1"}, {"X-A": "a\r\nb"}, {"X A": "1"}, {"Sec-WebSocket-Key": "1"}]:
        with pytest.raises(ValueError):
            Conflict("no", headers=headers)
    with pytest.raises(TypeError):
        Conflict("no", details={"a": 1})


def test_details_hold_no_row_of_a_table():
    @dataclass
    class Row:
        name: str
        secret: str

    # The mark that `Model` of vector2.db sets on each table class.
    Row.__vector_model__ = object()

    @dataclass
    class Shown:
        what: str
        rows: list

    for wrong in (Row("a", "s"), Shown("x", [Row("a", "s")]), Shown("x", [(1, Shown("y", [Row("a", "s")]))])):
        with pytest.raises(TypeError, match="would send all of its columns"):
            Conflict("no", details=wrong)
    assert Conflict("no", details=Shown("x", ["a", 1])).details.what == "x"


@service
class Net:
    @on_error(Exception)
    async def anything(self, error: Exception) -> VectorError:
        return Unavailable(f"caught {type(error).__name__}")


async def test_the_last_net_leaves_what_has_an_answer(serving):
    async with serving(app(provide=[Net])) as (client, _):
        assert (await client.call("GET", "/shop/pay")).json["error"]["message"] == "caught PaymentDown"
        assert (await client.call("GET", "/shop/missing")).status == 404


@dataclass
class Item:
    name: str
    count: int


@unit
class Forms:
    @command(public=True)
    def send(self, item: Item) -> str:
        return item.name

    @query(public=True, path="/{id}")
    def one(self, id: int) -> int:
        return id

    @query(public=True)
    def refuse(self) -> str:
        raise Invalid("taken", fields=[Problem("body", "name", "taken", "is taken")])


@dataclass
class Said:
    message: str
    fields: list[str]


@service
class Words:
    @on_error(Invalid, status=400)
    async def invalid(self, error: Invalid, call: Call) -> Said:
        return Said(f"{call.handler}: {error}", [f"{one.place}.{one.field}:{one.rule}" for one in error.fields])


async def test_invalid_also_for_what_the_engine_refuses(serving):
    async with serving(App(Forms, config=TCP, provide=[Words])) as (client, _):
        reply = await client.call("POST", "/forms/send", {"name": 1})
        assert reply.status == 400, reply.text
        assert reply.json == {"message": "Forms.send: the request is not valid", "fields": ["body.name:type", "body.count:required"]}
        reply = await client.call("GET", "/forms/abc")
        assert (reply.status, reply.json["fields"]) == (400, ["path.id:type"])
        reply = await client.call("GET", "/forms/refuse")
        assert reply.json["fields"] == ["body.name:taken"]
        # What cannot be read, and another media type, are not wrong values.
        assert (await client.call("POST", "/forms/send", b"{")).status == 400
        assert (await client.call("POST", "/forms/send", b"{}", {"content-type": "text/plain"})).status == 415


async def test_fields_of_a_handler_without_a_method(serving):
    async with serving(App(Forms, config=TCP)) as (client, _):
        reply = await client.call("GET", "/forms/refuse")
        assert reply.json["error"]["fields"] == [{"in": "body", "field": "name", "rule": "taken", "message": "is taken"}]


@unit
class Near:
    @query(public=True)
    def pay(self) -> str:
        raise PaymentDown("near")


@service
class NearFaults:
    @on_error(PaymentDown)
    def payment(self, error: PaymentDown) -> VectorError:
        return Forbidden("the feature answers")


async def test_a_feature_answers_for_its_routes_only(serving):
    # Two features of one file own only what they list, so `Faults` is for all.
    near, far = Feature(Near, NearFaults, name="near"), Feature(Shop, name="far")
    made = App(near, far, config=TCP, tokens=TOKENS, provide=[Faults])
    async with serving(made) as (client, _):
        assert (await client.call("GET", "/near/pay")).status == 403
        assert (await client.call("GET", "/shop/pay")).status == 503


INSIDE = """from vector2 import Conflict, Feature, VectorError, on_error, query, service, unit


@unit
class Inside:
    @query(public=True)
    def it(self) -> str:
        return "in"


@service
class Named:
    @on_error(LookupError)
    def lookup(self, error: LookupError) -> VectorError:
        return Conflict("named in the app")


feature = Feature(Inside, name="inside")
"""


@unit
class Outside:
    @query(public=True)
    def it(self) -> str:
        raise LookupError("outside")


async def test_named_in_the_app_counts_for_all_routes(serving, tmp_path, monkeypatch):
    # The package of the feature holds `Named`, but `App(...)` names it itself.
    (tmp_path / "inside_of_a_feature.py").write_text(INSIDE, encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    import inside_of_a_feature as inside

    async with serving(App(inside.feature, Outside, config=TCP, provide=[inside.Named])) as (client, _):
        reply = await client.call("GET", "/outside/it")
        assert reply.status == 409, reply.text


async def test_a_500_has_the_id_of_its_log_line(serving, caplog):
    async with serving(app(provide=[Faults])) as (client, _):
        with caplog.at_level(logging.ERROR, logger="vector2"):
            # A fault of the `@on_error` method itself.
            reply = await client.call("GET", "/shop/over")
            await asyncio.sleep(0.05)
        request = reply.headers["x-request-id"]
        assert reply.status == 500 and f"Faults.broken failed, request {request}" in caplog.text, caplog.text
    async with serving(app()) as (client, _):
        caplog.clear()
        with caplog.at_level(logging.ERROR, logger="vector2"):
            first = await client.call("GET", "/shop/over", headers={"X-Request-Id": "mine"})
            second = await client.call("GET", "/shop/over")
            await asyncio.sleep(0.05)
        ids = [first.headers["x-request-id"], second.headers["x-request-id"]]
        # The engine makes its own: what a client sends is not trusted into the log.
        assert ids[0] != ids[1] and "mine" not in caplog.text
        for request in ids:
            assert f"Shop.over failed, request {request}" in caplog.text, caplog.text
        assert first.json == {"error": {"code": "E_INTERNAL", "message": "internal error"}}
        assert "x-request-id" not in (await client.call("GET", "/shop/missing")).headers


@unit
class Slow:
    @query(public=True)
    def fail(self) -> str:
        raise PaymentDown("slow")


started = []


@service
class SlowFaults:
    @on_error(PaymentDown)
    async def payment(self, error: PaymentDown) -> VectorError:
        started.append(True)
        await asyncio.sleep(0.3)
        return Conflict("answered at the stop")


async def test_a_stop_waits_for_the_method(serving):
    started.clear()
    async with serving(App(Slow, config=TCP, provide=[SlowFaults])) as (client, _):
        asked = asyncio.create_task(client.call("GET", "/slow/fail"))
        while not started:
            await asyncio.sleep(0.01)
    reply = await asked
    assert (reply.status, reply.json["error"]["message"]) == (409, "answered at the stop")


def test_two_for_one_class_in_one_place_stop_the_start():
    @service
    class Twice:
        @on_error(PaymentDown)
        def other(self, error: PaymentDown) -> VectorError:
            return Conflict("no")

    with pytest.raises(StartupError, match="both take PaymentDown"):
        app(provide=[Faults, Twice])


@pytest.mark.parametrize(("classes", "status", "message"), [
    ((asyncio.CancelledError,), None, "classes of Exception"),
    ((int,), None, "classes of Exception"),
    ((KeyError,), 200, "400 to 599"),
])
def test_a_wrong_mark_stops_the_start(classes, status, message):
    @service
    class Wrong:
        @on_error(*classes, status=status)
        def it(self, error) -> VectorError:
            return Conflict("no")

    with pytest.raises(StartupError, match=message):
        app(provide=[Wrong])


def test_a_parameter_the_engine_cannot_give_stops_the_start():
    @service
    class Wrong:
        @on_error(KeyError)
        def it(self, error, caller: Caller) -> VectorError:
            return Conflict("no")

    with pytest.raises(StartupError, match="Caller \\| None"):
        app(provide=[Wrong])


@pytest.mark.parametrize(("body", "message"), [
    ({"status": 200}, "status is a number from 400 to 599"),
    ({"code": "nope"}, "code is E_"),
    ({"status": 410, "code": "E_NOT_FOUND"}, "goes with status 404"),
])
def test_a_wrong_error_class_stops_the_start(body, message):
    import gc

    wrong = type("Wrong", (VectorError,), body)
    try:
        with pytest.raises(StartupError, match=message):
            App(Forms, config=TCP)
    finally:
        del wrong
        gc.collect()


def test_an_own_class_of_an_own_code_is_fine():
    assert App(Forms, config=TCP) and Taken("x").status == 409


@service
class Forgotten:
    @on_error(PaymentDown)
    def payment(self, error: PaymentDown) -> VectorError:
        return Conflict("never")


def test_a_method_in_a_file_of_its_own_is_said_too(tmp_path, monkeypatch, caplog):
    # A `faults.py` that is imported and named nowhere: the usual way to forget.
    (tmp_path / "forgot_faults.py").write_text(
        "from vector2 import Conflict, VectorError, on_error, service\n\n\n"
        "@service\nclass Lost:\n    @on_error(KeyError)\n    def key(self, error: KeyError) -> VectorError:\n"
        "        return Conflict('never')\n", encoding="utf-8")
    (tmp_path / "forgot_app.py").write_text(
        "import forgot_faults\nfrom vector2 import App, query, unit\n\n\n"
        "@unit\nclass Only:\n    @query(public=True)\n    def it(self) -> str:\n        return 'x'\n\n\n"
        f"def make():\n    return App(Only, config={TCP!r})\n", encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    import forgot_app

    with caplog.at_level(logging.WARNING, logger="vector2"):
        forgot_app.make()
    assert "Lost.key is marked @on_error" in caplog.text, caplog.text


def test_a_header_put_in_later_is_still_not_sent():
    error = Conflict("no", headers={"X-A": "1"})
    error.headers["Set-Cookie"] = "a=b"

    @unit
    class Late:
        @query(public=True)
        def it(self) -> str:
            raise error

    async def ask():
        async with App(Late, config=TCP).serve(port=0) as server:
            reply = await Client(server.port).call("GET", "/late/it")
            assert (reply.status, "set-cookie" in reply.headers) == (500, False), reply.text

    asyncio.run(ask(), loop_factory=asyncio.SelectorEventLoop)


def test_a_method_that_is_not_part_of_the_app_is_said(caplog):
    with caplog.at_level(logging.WARNING, logger="vector2"):
        app(provide=[Faults])
    assert "Forgotten.payment is marked @on_error" in caplog.text and "provide=[Forgotten]" in caplog.text, caplog.text


seen = []


@provider(scope="request")
async def watched() -> AsyncIterator[list]:
    try:
        yield []
    except PaymentDown as error:
        seen.append(str(error))
        raise


class Quiet:
    pass


@provider(scope="request")
async def quiet() -> AsyncIterator[Quiet]:
    try:
        yield Quiet()
    except PaymentDown:
        pass


@unit
class Held:
    @query(public=True)
    async def watched(self, log: Inject[list]) -> str:
        raise PaymentDown("seen at the yield")

    @query(public=True)
    async def quiet(self, held: Inject[Quiet]) -> str:
        raise PaymentDown("kept")


async def test_a_provider_gets_the_error_and_cannot_make_it_a_200(serving):
    seen.clear()
    async with serving(App(Held, config=TCP, provide=[watched, quiet])) as (client, _):
        assert (await client.call("GET", "/held/watched")).status == 500
        assert seen == ["seen at the yield"]
        assert (await client.call("GET", "/held/quiet")).status == 500
