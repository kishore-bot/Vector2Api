"""`answer=`: a wrapper around every answer and every error of a route, made once
at the start. Without it, and with `Plain`, the answer is as the method gives it.

Needs the modules db and sqlite; the database is a new file in the folder of the
test."""

import json
import os
from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Annotated

import pytest

from conftest import file_app, make_tables
from vector2 import (
    App, Caller, Created, Feature, IsSuccess, MaxLen, MessageText, NoContent, Ok, Plain, Wrapped, command, query,
    stream, unit,
)
from vector2 import Rate, on_error, service
from vector2.errors import Invalid, NotFound, StartupError, Unavailable, VectorError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, get, key  # noqa: E402


class WrappedTask(Model):
    id: int = key()
    title: str


@dataclass(frozen=True, slots=True)
class NewTask:
    title: Annotated[str, MaxLen(20)]


@dataclass(frozen=True, slots=True)
class TaskOut:
    id: int
    title: str


@dataclass
class House[T]:
    ok: Annotated[bool, IsSuccess()]
    result: T
    text: Annotated[str, MessageText()]


@unit(path="/tasks")
class Tasks:
    @db
    def put(self, title: str) -> WrappedTask:
        return add(WrappedTask(title=title))

    @db
    @query(path="/direct/{id}", public=True, etag=True)
    def direct(self, id: int) -> WrappedTask:
        return get(WrappedTask, id)

    @command(path="/", public=True, success=Created("/tasks/{id}", message='Task "added"'))
    async def add(self, new: NewTask) -> TaskOut:
        return await self.put(new.title)

    @command(path="/{id}", method="DELETE", public=True, success=NoContent())
    async def remove(self, id: int) -> None:
        if id == 9:
            raise NotFound("no task 9")

    @query(path="/{id}/plain", public=True, answer=Plain)
    async def plain(self, id: int) -> TaskOut:
        return TaskOut(id, "plain")

    @query(path="/own", public=True, answer=House, share=True, success=Ok(message="here"))
    async def own(self) -> TaskOut:
        return TaskOut(1, "y" * 4000)

    @query(path="/secret", allow="tasks:read")
    async def secret(self) -> TaskOut:
        return TaskOut(1, "s")

    @query(path="/kept", allow="tasks:read", answer=Plain)
    async def kept(self, id: int = 0) -> TaskOut:
        return TaskOut(id, "s")

    @stream(public=True)
    async def live(self) -> AsyncIterator[TaskOut]:
        yield TaskOut(1, "s")


@unit(answer=House)
class Houses:
    @db
    def put(self, title: str) -> WrappedTask:
        return add(WrappedTask(title=title))

    @command(path="/", once=True, allow="w")
    async def write(self, title: str) -> str:
        return (await self.put(title)).title


@unit
class Bare:
    @query(public=True)
    async def one(self) -> int:
        return 1


TOKENS = {"one": Caller("acme", "u1", ("w", "tasks:read")), "low": Caller("acme", "u2")}


def _config(folder, more: str = "", modules: tuple = ()) -> str:
    use = ", ".join(f'"{name}"' for name in ("db", "sqlite", *modules))
    return (
        f'[server]\nhttp_tcp = true\n[modules]\nuse = [{use}]\n'
        f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/wrapped_test.db"\n{more}'
    )


async def _app(folder, *units, more: str = "", modules: tuple = (), **options) -> App:
    config = _config(folder, more, modules)
    options.setdefault("tokens", TOKENS)
    await make_tables(App(*units, config=config, **options), folder)
    return App(*units, config=config, **options)


def _refused(reply, status, code):
    assert reply.status == status, reply.text
    body = reply.json
    assert body["success"] is False and body["error"]["code"] == code and body["message"], body
    assert "message" not in body["error"]
    return body


async def test_answers_of_all_kinds_are_wrapped_with_and_without_python(tmp_path, serving):
    app = await _app(tmp_path, Tasks, answer=Wrapped)
    async with serving(app) as (client, _):
        made = await client.call("POST", "/tasks", {"title": "a"})
        read = await client.call("GET", f"/tasks/direct/{made.json['data']['id']}")
        again = await client.call("GET", f"/tasks/direct/{made.json['data']['id']}",
                                  headers={"if-none-match": read.headers["etag"]})
        plain = await client.call("GET", "/tasks/3/plain")
        gone = await client.call("DELETE", "/tasks/3")
        stream_ = await client.call("GET", "/tasks/live")
    key_ = made.json["data"]["id"]
    assert made.text == f'{{"success":true,"message":"Task \\"added\\"","data":{{"id":{key_},"title":"a"}}}}'
    assert (made.status, made.headers["location"]) == (201, f"/tasks/{key_}")
    assert read.json == {"success": True, "message": "OK", "data": {"id": key_, "title": "a"}}
    assert again.status == 304
    assert plain.json == {"id": 3, "title": "plain"}
    assert (gone.status, gone.body) == (204, b"")
    assert json.loads(stream_.text) == {"id": 1, "title": "s"}


async def test_errors_of_a_wrapped_route_have_the_same_form(tmp_path, serving):
    app = await _app(tmp_path, Tasks, answer=Wrapped, more="[limits]\nmax_body_bytes = 200\n")
    one = {"authorization": "Bearer one"}
    async with serving(app) as (client, _):
        raised = await client.call("DELETE", "/tasks/9")
        no_token = await client.call("GET", "/tasks/secret")
        wrong = await client.call("GET", "/tasks/secret", headers={"authorization": "Bearer no"})
        no_right = await client.call("GET", "/tasks/secret", headers={"authorization": "Bearer low"})
        rule = await client.call("POST", "/tasks", {"title": "x" * 30})
        unread = await client.call("POST", "/tasks", "{")
        large = await client.call("POST", "/tasks", {"title": "x" * 900})
        missing_row = await client.call("GET", "/tasks/direct/999")
        nowhere = await client.call("GET", "/nowhere")
        plain_token = await client.call("GET", "/tasks/kept")
        plain_value = await client.call("GET", "/tasks/kept?id=x", headers=one)
        plain_large = await client.call("POST", "/tasks/kept", "x" * 900)
    _refused(raised, 404, "E_NOT_FOUND")
    _refused(no_token, 401, "E_UNAUTHORIZED")
    _refused(wrong, 401, "E_UNAUTHORIZED")
    _refused(no_right, 403, "E_FORBIDDEN")
    assert _refused(rule, rule.status, "E_VALIDATION")["error"]["fields"]
    assert unread.json["success"] is False
    _refused(large, 413, "E_TOO_LARGE")
    _refused(missing_row, 404, "E_NOT_FOUND")
    _refused(nowhere, 404, "E_NOT_FOUND")
    for reply in (plain_token, plain_value):
        assert "success" not in reply.json and reply.json["error"]["code"], reply.text
    assert plain_large.status == 405


async def test_the_nearest_answer_wins_and_an_own_form_keeps_its_order(tmp_path, serving):
    pytest.importorskip("vector2.compression")
    app = await _app(tmp_path, Feature(Tasks, Houses, name="f", answer=Wrapped), Bare, modules=("compression",))
    sent = {"authorization": "Bearer one", "idempotency-key": "k"}
    async with serving(app) as (client, _):
        own = await client.call("GET", "/tasks/own")
        packed = await client.call("GET", "/tasks/own", headers={"accept-encoding": "gzip"})
        first = await client.call("POST", "/houses?title=t", headers=sent)
        again = await client.call("POST", "/houses?title=t", headers=sent)
        bare = await client.call("GET", "/bare/one")
        nowhere = await client.call("GET", "/nowhere")
    assert own.text.startswith('{"ok":true,"result":{"id":1,') and own.json["text"] == "here"
    assert packed.headers["content-encoding"] == "gzip"
    assert first.body == again.body and first.json == {"ok": True, "result": "t", "text": "OK"}
    # A feature takes the units of its package, so `Bare` is in it too.
    assert bare.json["data"] == 1
    assert "success" not in nowhere.json


async def test_a_module_and_the_test_client(tmp_path, serving):
    from vector2.testing import Client

    config = _config(tmp_path).replace('"sqlite"]', '"sqlite", "testing", "openapi"]')
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    (tmp_path / "make_app.py").write_text(
        "from vector2 import App, Caller, Wrapped\n\n\ndef make(*units):\n"
        '    return App(*units, answer=Wrapped, tokens={"one": Caller("acme", "u1")})\n',
        encoding="utf-8",
    )
    import importlib.util

    spec = importlib.util.spec_from_file_location(f"make_wrapped_{tmp_path.name}", tmp_path / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    await make_tables(module.make(Tasks), tmp_path)
    async with Client(lambda: module.make(Tasks)) as client:
        data = await client.call(Tasks.add, new=NewTask("a"))
        seen = await client.post("/tasks", json={"title": "b"})
        refused = await client.delete("/tasks/9")
        with pytest.raises(NotFound, match="no task 9"):
            await client.call(Tasks.remove, id=9)
    assert data.title == "a"
    assert (seen.status, seen.json["success"], seen.json["data"]["title"]) == (201, True, "b")
    assert (refused.status, refused.json["success"], refused.json["error"]["code"]) == (404, False, "E_NOT_FOUND")
    async with serving(module.make(Tasks)) as (client, _):
        document = (await client.call("GET", "/openapi.json")).json
    schemas = document["components"]["schemas"]
    made = document["paths"]["/tasks"]["post"]["responses"]["201"]["content"]["application/json"]["schema"]["$ref"]
    assert set(schemas[made.rsplit("/", 1)[1]]["properties"]) == {"success", "message", "data"}
    refusal = document["paths"]["/tasks/{id}"]["delete"]["responses"]["404"]["content"]["application/json"]
    assert refusal["schema"]["$ref"] == "#/components/schemas/Wrapped.Error"


@unit
class Trouble:
    @query(public=True, rate=Rate(1, per="minute"))
    async def limited(self) -> int:
        return 1

    @query(public=True)
    async def broken(self) -> int:
        raise ValueError("secret inside")


async def test_429_500_422_and_the_routes_of_modules(tmp_path, serving):
    modules = ("openapi", "graphql", "pulse")
    app = await _app(tmp_path, Tasks, Trouble, modules=modules, more="[pulse]\nenabled = true\nhealth = true\n", answer=Wrapped)
    async with serving(app) as (client, _):
        await client.call("GET", "/trouble/limited")
        limited = await client.call("GET", "/trouble/limited")
        broken = await client.call("GET", "/trouble/broken")
        rule = await client.call("POST", "/tasks", {"title": "x" * 30})
        health = await client.call("GET", "/healthz")
        document = await client.call("GET", "/openapi.json")
        graphql = await client.call("POST", "/graphql", {"query": "{ trouble_broken }"})
        graphql_get = await client.call("POST", "/graphql", {"query": "{ tasks_plain(id: 1) { title } }"})
    _refused(limited, 429, "E_RATE_LIMIT")
    assert "retry-after" in limited.headers
    _refused(broken, 500, "E_INTERNAL")
    assert "secret inside" not in broken.text
    fields = _refused(rule, 422, "E_VALIDATION")["error"]["fields"]
    assert fields[0]["rule"] == "max_length" and fields[0]["limit"] == 20
    assert health.text == "ok\n"
    assert "openapi" in document.json and "success" not in document.json
    # A module keeps the form that its clients know.
    assert "success" not in graphql.json and "errors" in graphql.json, graphql.text
    assert "success" not in graphql_get.text, graphql_get.text


class Jammed(Exception):
    pass


@unit
class Mended:
    @query(public=True)
    async def jam(self) -> int:
        raise Jammed

    @command(path="/", public=True)
    async def add(self, new: NewTask) -> str:
        return new.title


@service
class Mending:
    @on_error(Jammed)
    async def jammed(self, error: Jammed) -> VectorError:
        return Unavailable("Try later.", headers={"Retry-After": "30"})

    @on_error(Invalid)
    async def invalid(self, error: Invalid) -> VectorError:
        return Invalid("Look at your input.", fields=error.fields)


async def test_the_answers_of_on_error_are_wrapped_too(tmp_path, serving, caplog):
    app = await _app(tmp_path, Mended, provide=[Mending], answer=Wrapped)
    async with serving(app) as (client, _):
        jammed = await client.call("GET", "/mended/jam")
        rule = await client.call("POST", "/mended", {"title": "x" * 30})
    assert _refused(jammed, 503, "E_UNAVAILABLE")["message"] == "Try later."
    assert jammed.headers["retry-after"] == "30"
    body = _refused(rule, 422, "E_VALIDATION")
    assert body["message"] == "Look at your input." and body["error"]["fields"][0]["rule"] == "max_length"
    assert not [record for record in caplog.records if "errors=" in record.message]


@dataclass
class NoData[T]:
    ok: Annotated[bool, IsSuccess()]


@dataclass
class Extra[T]:
    result: T
    other: int


@pytest.mark.parametrize(
    "answer, words", [(NoData, "no field of its type T"), (Extra, "not known"), (TaskOut, "one type parameter")]
)
def test_a_wrong_wrapper_stops_the_start(answer, words):
    with pytest.raises(StartupError, match=words):
        App(Bare, answer=answer, config="[server]\nhttp_tcp = true\n")


def test_problem_details_and_a_wrapper_are_refused():
    with pytest.raises(StartupError, match="two forms"):
        App(Bare, answer=Wrapped, config='[server]\nhttp_tcp = true\nerrors = "problem"\n')
