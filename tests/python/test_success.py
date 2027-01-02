"""`success=` and `errors=`: the status, the headers and the `Location` of an
answer, and the error classes of a route. Routes that the engine answers without
Python and routes that Python answers must give the same.

Needs the modules db and sqlite; the database is a new file in the folder of the
test."""

import json
import os
import subprocess
import sys
from dataclasses import dataclass

import pytest

from conftest import TCP, file_app, make_tables
from vector2 import Accepted, App, Caller, Created, Header, NoContent, Ok, command, query, unit
from vector2.errors import NotFound, StartupError, VectorError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key  # noqa: E402


class SuccessTask(Model):
    id: int = key()
    title: str


@dataclass(frozen=True, slots=True)
class NewTask:
    title: str


@dataclass(frozen=True, slots=True)
class Named:
    name: str


class TitleTaken(VectorError):
    """The title is in use already.

    Only the first line is told."""

    status = 409
    code = "E_TITLE_TAKEN"


class Unnamed(VectorError):
    status = 418
    code = "E_UNNAMED"


@unit(path="/tasks")
class Tasks:
    @db
    def put(self, title: str) -> SuccessTask:
        return add(SuccessTask(title=title))

    @db
    @command(path="/direct", public=True, success=Created("/tasks/{id}", headers=[Header("Cache-Control", "no-store")]))
    def direct(self, new: NewTask) -> SuccessTask:
        return add(SuccessTask(title=new.title))

    @command(path="/", public=True, success=Created("/tasks/{id}"), errors=[TitleTaken, NotFound])
    async def add(self, new: NewTask) -> SuccessTask:
        if new.title == "taken":
            raise TitleTaken("choose another title")
        if new.title == "unnamed":
            raise Unnamed("not listed")
        return await self.put(new.title)

    @command(path="/lists/{box}", public=True, success=Created("/lists/{box}/tasks/{name}"))
    async def named(self, box: str, new: Named) -> Named:
        return new

    @command(path="/pairs/{first}/{second}", public=True, success=Created("/x/{second}/{first}"))
    async def pair(self, second: str, first: str) -> None:
        pass

    @command(path="/later", public=True, success=Accepted())
    async def later(self) -> Named:
        return Named("queued")

    @command(path="/{id}", method="DELETE", public=True, success=NoContent())
    async def remove(self, id: int) -> None:
        pass

    @query(path="/fixed", public=True, etag=True, share=True, success=Ok(headers=[Header("X-Kind", "fixed")]))
    async def fixed(self) -> Named:
        return Named("x" * 4000)


@unit
class Writes:
    @db
    def put(self, title: str) -> SuccessTask:
        return add(SuccessTask(title=title))

    @command(path="/", once=True, allow="w", success=Created("/writes/{id}"))
    async def write(self, new: NewTask) -> SuccessTask:
        return await self.put(new.title)


def _config(folder, more: str = "", modules: tuple = ()) -> str:
    use = ", ".join(f'"{name}"' for name in ("db", "sqlite", *modules))
    return (
        f'[server]\nhttp_tcp = true\n[modules]\nuse = [{use}]\n'
        f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/success_test.db"\n{more}'
    )


async def _app(folder, *units, more: str = "", modules: tuple = (), **options) -> App:
    config = _config(folder, more, modules)
    await make_tables(App(*units, config=config, **options), folder)
    return App(*units, config=config, **options)


async def test_created_has_its_status_location_and_headers_with_and_without_python(tmp_path, serving):
    app = await _app(tmp_path, Tasks)
    async with serving(app) as (client, _):
        direct = await client.call("POST", "/tasks/direct", {"title": "a"})
        python = await client.call("POST", "/tasks", {"title": "b"})
    assert (direct.status, python.status) == (201, 201)
    assert direct.headers["location"] == f"/tasks/{direct.json['id']}"
    assert python.headers["location"] == f"/tasks/{python.json['id']}"
    assert direct.headers["cache-control"] == "no-store"
    assert python.json == {"id": python.json["id"], "title": "b"}


async def test_location_takes_path_values_and_fields_encoded(tmp_path, serving):
    app = await _app(tmp_path, Tasks)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/tasks/lists/a%20b", {"name": "x/y ?"})
    assert reply.headers["location"] == "/lists/a%20b/tasks/x%2Fy%20%3F"
    async with serving(app) as (client, _):
        pair = await client.call("POST", "/tasks/pairs/1/2")
    assert (pair.status, pair.headers["location"]) == (201, "/x/2/1")


async def test_accepted_no_content_and_a_refusal_keeps_its_status(tmp_path, serving):
    app = await _app(tmp_path, Tasks)
    async with serving(app) as (client, _):
        later = await client.call("POST", "/tasks/later")
        gone = await client.call("DELETE", "/tasks/3")
        taken = await client.call("POST", "/tasks", {"title": "taken"})
    assert (later.status, later.json) == (202, {"name": "queued"})
    assert (gone.status, gone.body) == (204, b"")
    assert "content-type" not in gone.headers and gone.headers.get("content-length", "0") == "0"
    assert (taken.status, taken.error) == (409, "E_TITLE_TAKEN")
    assert "location" not in taken.headers


async def test_head_etag_share_and_compression_keep_the_headers(tmp_path, serving):
    pytest.importorskip("vector2.compression")
    app = await _app(tmp_path, Tasks, modules=("compression",))
    async with serving(app) as (client, _):
        first = await client.call("GET", "/tasks/fixed")
        head = await client.call("HEAD", "/tasks/fixed")
        again = await client.call("GET", "/tasks/fixed", headers={"if-none-match": first.headers["etag"]})
        small = await client.call("GET", "/tasks/fixed", headers={"accept-encoding": "gzip"})
    assert first.headers["x-kind"] == head.headers["x-kind"] == "fixed"
    assert (head.status, head.body, again.status) == (200, b"", 304)
    assert small.headers["x-kind"] == "fixed" and small.headers["content-encoding"] == "gzip"


async def test_a_stored_answer_of_once_keeps_status_and_location(tmp_path, serving):
    app = await _app(tmp_path, Writes, tokens={"one": Caller("acme", "u1", ("w",))})
    sent = {"authorization": "Bearer one", "idempotency-key": "k1"}
    async with serving(app) as (client, _):
        first = await client.call("POST", "/writes", {"title": "a"}, headers=sent)
        again = await client.call("POST", "/writes", {"title": "a"}, headers=sent)
    assert (first.status, again.status) == (201, 201)
    assert first.headers["location"] == again.headers["location"] == f"/writes/{first.json['id']}"
    assert first.body == again.body


async def test_the_test_client_gives_the_data_and_shows_the_status(tmp_path):
    from vector2.testing import Client

    config = _config(tmp_path).replace('"sqlite"]', '"sqlite", "testing"]')
    await make_tables(file_app(tmp_path, config, Tasks), tmp_path)
    async with Client(file_app(tmp_path, config, Tasks)) as client:
        made = await client.call(Tasks.add, new=NewTask("a"))
        reply = await client.post("/tasks", json={"title": "b"})
        gone = await client.delete("/tasks/1")
    assert made.title == "a"
    assert (reply.status, reply.json["title"]) == (201, "b")
    assert (gone.status, gone.body) == (204, b"")


async def test_errors_are_in_openapi_and_an_unnamed_one_is_said_once(tmp_path, serving, caplog):
    config = _config(tmp_path).replace('"sqlite"]', '"sqlite", "openapi"]')
    await make_tables(App(Tasks, config=config), tmp_path)
    async with serving(App(Tasks, config=config)) as (client, _):
        for _ in range(2):
            assert (await client.call("POST", "/tasks", {"title": "unnamed"})).status == 418
        await client.call("POST", "/tasks", {"title": "taken"})
        document = (await client.call("GET", "/openapi.json")).json
    said = [record.message for record in caplog.records if "errors=" in record.message]
    assert len(said) == 1 and "Unnamed" in said[0] and "Tasks.add" in said[0]
    add = document["paths"]["/tasks"]["post"]["responses"]
    assert "201" in add and "200" not in add and "Location" in add["201"]["headers"]
    assert "E_TITLE_TAKEN: The title is in use already." in add["409"]["description"]
    assert "E_NOT_FOUND" in add["404"]["description"]
    removed = document["paths"]["/tasks/{id}"]["delete"]["responses"]["204"]
    assert "content" not in removed
    fixed = document["paths"]["/tasks/fixed"]["get"]["responses"]["200"]
    assert fixed["headers"]["x-kind"]["schema"]["const"] == "fixed"


def test_explain_lists_status_and_errors_and_the_direct_route(tmp_path):
    (tmp_path / "vector.toml").write_text(_config(tmp_path), encoding="utf-8")
    (tmp_path / "app.py").write_text(
        f"import sys\nsys.path.insert(0, {os.path.dirname(__file__)!r})\n"
        "from vector2 import App\nfrom test_success import Tasks\napp = App(Tasks)\n",
        encoding="utf-8",
    )
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", "--json"], cwd=tmp_path, capture_output=True, text=True, timeout=60
    )
    assert done.returncode == 0, done.stderr
    routes = {route["handler"].rsplit(".", 2)[-2] + "." + route["handler"].rsplit(".", 1)[-1]: route
              for route in json.loads(done.stdout)["routes"]}
    assert routes["Tasks.add"]["status"] == 201
    assert [one["code"] for one in routes["Tasks.add"]["errors"]] == ["E_TITLE_TAKEN", "E_NOT_FOUND"]
    assert any("without Python" in note for note in routes["Tasks.direct"]["notes"]), routes["Tasks.direct"]["notes"]


@pytest.mark.parametrize(
    "success, returns, words",
    [
        (NoContent(), Named, "-> None"),
        (Created("/t/{nothing}"), Named, "{nothing}"),
        (Created("/t/{name}"), None, "{name}"),
        (Ok(headers=[Header("Content-Type", "text/plain")]), Named, "engine writes"),
        (Ok(headers=[Header("X", "a\nb")]), Named, "line break"),
        (Created, Named, "parentheses"),
    ],
)
def test_a_wrong_success_stops_the_start(success, returns, words):
    @unit
    class Wrong:
        @command(public=True, success=success)
        async def go(self) -> returns:
            raise AssertionError

    with pytest.raises(StartupError, match=words.replace("{", r"\{").replace("}", r"\}")):
        App(Wrong, config="[server]\nhttp_tcp = true\n")


def test_errors_takes_only_error_classes():
    @unit
    class Wrong:
        @command(public=True, errors=[ValueError])
        async def go(self) -> None: ...

    with pytest.raises(StartupError, match="VectorError"):
        App(Wrong, config="[server]\nhttp_tcp = true\n")


@dataclass
class Made:
    task_id: int


@unit(path="/renamed")
class Renamed:
    @command(public=True, success=Created("/renamed/{task_id}"))
    def make(self) -> Made:
        return Made(7)


async def test_a_location_finds_a_field_that_is_renamed_outside(serving):
    async with serving(App(Renamed, config=TCP, json_names="camel")) as (client, _):
        reply = await client.call("POST", "/renamed/make")
        assert (reply.status, reply.json, reply.headers["location"]) == (201, {"taskId": 7}, "/renamed/7")
