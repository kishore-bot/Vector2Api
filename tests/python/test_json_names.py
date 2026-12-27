"""`Json("...")` on a field and `json_names="camel"`: the names in bodies, answers,
problems, the query, events of a stream and OpenAPI, with and without Python.

Needs the modules `sqlite`, `testing` and `openapi`."""

import json
import subprocess
import sys
from collections.abc import AsyncIterator
from dataclasses import dataclass, field
from typing import Annotated

import pytest

from vector2 import App, Feature, Inject, Json, MinLen, Query, Wrapped, command, provider, query, settings, stream, unit
from vector2.errors import StartupError

from conftest import TCP, file_app, make_tables


@dataclass
class Part:
    part_name: str
    unit_count: int = 1


@dataclass
class NewThing:
    first_name: Annotated[str, MinLen(2)]
    mail: Annotated[str, Json("e-mail")]
    main_parts: list[Part] = field(default_factory=list)
    nick_name: str | None = None


@dataclass
class Thing:
    first_name: str
    mail: Annotated[str, Json("e-mail")]
    main_parts: list[Part]
    nick_name: str | None


@dataclass
class Filters:
    min_size: int = 0
    with_tags: list[str] = field(default_factory=list)


@dataclass
class Span:
    low_end: int
    high_end: int

    def __post_init__(self):
        if self.low_end > self.high_end:
            raise ValueError("low is above high")


@dataclass
class Spans:
    all_spans: list[Span]


@unit(path="/things")
class Things:
    @command(path="/", public=True)
    def add(self, new: NewThing) -> Thing:
        return Thing(new.first_name, new.mail, new.main_parts, new.nick_name)

    @query(public=True)
    def find(self, filters: Annotated[Filters, Query()], page_size: int = 5) -> Filters:
        return Filters(filters.min_size + page_size, filters.with_tags)

    @command(public=True)
    def check(self, spans: Spans) -> int:
        return len(spans.all_spans)

    @stream(public=True)
    async def watch(self) -> AsyncIterator[Part]:
        yield Part("a", 2)


@unit(path="/plain", json_names="python")
class Plainly:
    @command(path="/", public=True)
    def add(self, new: NewThing) -> Thing:
        return Thing(new.first_name, new.mail, new.main_parts, new.nick_name)


SENT = {"firstName": "Ann", "e-mail": "a@b", "mainParts": [{"partName": "x", "unitCount": 3}]}
GOT = {**SENT, "nickName": None}


async def test_names_of_bodies_answers_queries_and_streams(serving):
    async with serving(App(Things, Plainly, json_names="camel", config=TCP)) as (client, _):
        reply = await client.call("POST", "/things", SENT)
        assert (reply.status, reply.json) == (200, GOT), reply.text
        reply = await client.call("POST", "/things", {"first_name": "Ann", "e-mail": "a@b"})
        fields = [(one["field"], one["rule"]) for one in reply.json["error"]["fields"]]
        assert sorted(fields) == [("firstName", "required"), ("first_name", "unknown")], reply.text
        reply = await client.call("POST", "/things", {**SENT, "mainParts": [{"partName": 1}]})
        assert reply.json["error"]["fields"][0]["field"] == "mainParts[0].partName"
        reply = await client.call("GET", "/things/find?minSize=2&withTags=a&withTags=b&pageSize=1")
        assert reply.json == {"minSize": 3, "withTags": ["a", "b"]}, reply.text
        reply = await client.call("GET", "/things/find?min_size=2")
        assert reply.json["error"]["fields"][0]["rule"] == "unknown"
        reply = await client.call("POST", "/things/check", {"allSpans": [{"lowEnd": 2, "highEnd": 1}]})
        assert reply.json["error"]["fields"][0]["field"] == "allSpans[0]", reply.text
        reply = await client.call("GET", "/things/watch")
        assert reply.json == {"partName": "a", "unitCount": 2}, reply.text
        # The unit wins over the app; Json() still counts there.
        plain = {"first_name": "Ann", "e-mail": "a@b", "main_parts": [{"part_name": "x"}]}
        reply = await client.call("POST", "/plain", plain)
        assert reply.json == {**plain, "main_parts": [{"part_name": "x", "unit_count": 1}], "nick_name": None}


async def test_a_wrapper_and_a_feature(serving):
    config = TCP
    app = App(Feature(Things, name="shop", json_names="camel", answer=Wrapped), config=config)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/things", SENT)
        assert reply.json["data"] == GOT, reply.text


async def test_openapi_says_the_names(serving):
    app = App(Things, json_names="camel", config=TCP + '[modules]\nuse = ["openapi"]\n')
    async with serving(app) as (client, _):
        made = (await client.call("GET", "/openapi.json")).json
        query_names = sorted(one["name"] for one in made["paths"]["/things/find"]["get"]["parameters"])
        assert query_names == ["minSize", "pageSize", "withTags"]
        schemas = json.dumps(made["components"]["schemas"])
        assert all(name in schemas for name in ('"firstName"', '"e-mail"', '"partName"', '"nickName"'))
        assert '"first_name"' not in schemas


async def test_the_test_client_speaks_python(tmp_path):
    from vector2.testing import Client

    (tmp_path / "vector.toml").write_text('[server]\n[modules]\nuse = ["testing"]\n', encoding="utf-8")
    (tmp_path / "make_app.py").write_text(
        "from vector2 import App\n\n\ndef make(*units):\n    return App(*units, json_names='camel')\n",
        encoding="utf-8",
    )
    sys.path.insert(0, str(tmp_path))
    try:
        from make_app import make
    finally:
        sys.path.remove(str(tmp_path))
    async with Client(make(Things)) as client:
        made = await client.call(Things.add, NewThing("Ann", "a@b", [Part("x", 3)]))
        assert made == Thing("Ann", "a@b", [Part("x", 3)], None)
        found = await client.call(Things.find, Filters(2, ["a"]), page_size=1)
        assert found == Filters(3, ["a"])
        reply = await client.post("/things", json=SENT)
        assert reply.json == GOT, reply.body


@settings("shop")
class Shop:
    page_size: int = 3


@provider
class Pager:
    shop: Shop


@unit(path="/paged")
class Paged:
    @query(public=True)
    def size(self, pager: Inject[Pager]) -> int:
        return pager.shop.page_size


async def test_settings_keep_their_names(serving):
    app = App(Paged, provide=[Pager], json_names="camel", config=TCP + "[shop]\npage_size = 7\n")
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/paged/size")).json == 7


@dataclass
class Twice:
    a_b: int
    aB: int


@pytest.mark.parametrize(
    ("hint", "names", "said"),
    [(Twice, "camel", "two fields"), (Part, "snake", "json_names")],
    ids=["twice", "word"],
)
async def test_refused_at_the_start(hint, names, said):
    @unit
    class Bad:
        pass

    async def add(self, new: hint) -> str:
        return ""

    Bad.add = command(public=True)(add)
    with pytest.raises(StartupError, match=said):
        async with App(Bad, json_names=names, config=TCP).serve(port=0):
            pass


DIRECT = '''from dataclasses import dataclass

from vector2 import App, command, query, unit
from vector2.db import Model, Page, add, db, find, key, page


@dataclass
class Short:
    first_name: str


class Row(Model, table="names_row"):
    id: int = key()
    first_name: str
    unit_count: int


@unit(path="/rows")
class Rows:
    @db
    @command(path="/add")
    def add_one(self, first_name: str, unit_count: int) -> Row:
        return add(Row(first_name=first_name, unit_count=unit_count))

    @db
    @query(path="/direct")
    def direct(self, min_count: int = 0) -> list[Row]:
        return find(Row, where=[Row.unit_count >= min_count], order=Row.id)

    @query(path="/python")
    async def python(self, min_count: int = 0) -> list[Row]:
        found = await self.direct(min_count)
        return [*found]

    @db
    @query(path="/short")
    def short(self) -> list[Short]:
        return find(Row, order=Row.id, into=Short)

    @query(path="/short-python")
    async def short_python(self) -> list[Short]:
        found = await self.short()
        return [*found]

    @db
    @query(path="/paged")
    def paged(self, cursor: str | None = None) -> Page[Row]:
        return page(Row, order=Row.id, size=1, cursor=cursor)

    @query(path="/paged-python")
    async def paged_python(self, cursor: str | None = None) -> Page[Row]:
        found = await self.paged(cursor)
        return Page(items=found.items, next=found.next)


app = App(Rows, json_names="camel", config="""[server]
http_tcp = true
[modules]
use = ["db", "sqlite"]
[db]
kind = "sqlite"
name = "DATABASE"
""", tokens={})
'''


async def test_without_python_the_same_names(tmp_path, serving):
    database = (tmp_path / "names_test.db").as_posix()
    source = DIRECT.replace("DATABASE", database).replace('@command(path="/add")', '@command(path="/add", public=True)')
    source = source.replace('@query(path="/direct")', '@query(path="/direct", public=True)')
    for path in ("python", "short", "short-python", "paged", "paged-python"):
        source = source.replace(f'@query(path="/{path}")', f'@query(path="/{path}", public=True)')
    (tmp_path / "named.py").write_text(source, encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", "named.py:app"], cwd=tmp_path, capture_output=True, text=True
    )
    assert "GET /rows/direct: without Python" in done.stdout, done.stdout + done.stderr
    assert "GET /rows/python: through Python" in done.stdout, done.stdout
    sys.path.insert(0, str(tmp_path))
    try:
        import named
    finally:
        sys.path.remove(str(tmp_path))
    await make_tables(named.app, tmp_path)
    async with serving(named.app) as (client, _):
        made = await client.call("POST", "/rows/add?firstName=Ann&unitCount=2")
        assert made.json == {"id": 1, "firstName": "Ann", "unitCount": 2}, made.text
        one = await client.call("GET", "/rows/direct?minCount=1")
        two = await client.call("GET", "/rows/python?minCount=1")
        assert one.status == 200 and one.body == two.body, (one.text, two.text)
        assert one.json == [made.json]
        for path, wanted in (("short", [{"firstName": "Ann"}]), ("paged", {"items": [made.json], "next": None})):
            one = await client.call("GET", f"/rows/{path}")
            two = await client.call("GET", f"/rows/{path}-python")
            assert one.status == 200 and one.body == two.body, (path, one.text, two.text)
            assert one.json == wanted, one.text
