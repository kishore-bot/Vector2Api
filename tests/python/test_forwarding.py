"""A route that only hands its parameters on to a `@db` method is answered without
Python. Each shape is served and compared with a twin that Python must run: status,
type and every byte. `call.run` counts which way a request went.

Needs PostgreSQL, as `test_direct_routes.py`."""

import datetime
import functools
import os
import subprocess
import sys
import uuid
from dataclasses import dataclass
from decimal import Decimal

import pytest

from vector2 import App, Call, Caller, Rate, command, contract, guard, on_start, query, repo, service, unit

ADDRESS = os.environ.get("VECTOR2_TEST_DB")
if not ADDRESS:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)

from typing import Annotated, Protocol  # noqa: E402

from vector2.db import CountRows, Model, Page, add, cached, call, count, db, find, get, group, key, page  # noqa: E402

LINES = os.environ["VECTOR2_TEST_DB_CONFIG"]
CONFIG = f"""[server]
http_tcp = true
[modules]
use = ["postgres"]
[db]
{LINES}
"""
TABLE = """
drop table if exists forward_item;
create table forward_item (id bigserial primary key, name text not null, price numeric not null, tenant_id text not null);
drop table if exists forward_row;
create table forward_row (
    id bigserial primary key, kind text not null, at timestamptz not null, day date, code uuid not null,
    weight double precision not null);
insert into forward_row (kind, at, day, code, weight) values
    ('red', '2026-12-26T10:00:00.120+05:30', '2024-02-29', '0f8fad5b-d9cb-469f-a165-70867728950e', 0.1),
    ('blue', '1969-12-31T23:59:59.999999Z', null, '0f8fad5b-d9cb-469f-a165-70867728950f', 1e300);
drop table if exists forward_word;
create table forward_word (id bigserial primary key, text text not null);
insert into forward_word (text) values ('hi');
insert into forward_item (name, price, tenant_id) values ('bolt', 1.50, 'one'), ('nut', 0.25, 'one'), ('gear', 9, 'two');
"""
TOKENS = {
    "a": Caller("one", "ann", ("items:read",)),
    "b": Caller("two", "bob", ("items:read",)),
    "c": Caller("one", "cat"),
}


class Item(Model, tenant=True, table="forward_item"):
    id: int = key()
    name: str
    price: Decimal
    tenant_id: str


@dataclass
class Shown:
    name: str

    def __post_init__(self):
        self.name = self.name.upper()


class Word(Model, table="forward_word"):
    id: int = key()
    text: str


class Row(Model, table="forward_row"):
    id: int = key()
    kind: str
    at: datetime.datetime
    day: datetime.date | None = None
    code: uuid.UUID
    weight: float


@dataclass
class ByKind:
    kind: str
    rows: Annotated[int, CountRows()]


@dataclass
class Both:
    total: int
    rows: list[Row]


@repo
class Rows:
    @db
    def every(self) -> list[Row]:
        return find(Row, order=Row.id, limit=10)

    @db
    def day(self, id: int) -> datetime.date | None:
        return get(Row, id).day

    @db
    def total(self) -> int:
        return count(Row)

    @db
    def paged(self, size: int) -> Page[Row]:
        return page(Row, order=Row.id, size=size)

    @db
    def kinds(self) -> list[ByKind]:
        return group(ByKind, of=Row)

    @db
    def both(self) -> Both:
        return Both(total=count(Row), rows=find(Row, order=Row.id, limit=10))

    @db
    def three(self, a: str, b: str, c: str) -> list[Row]:
        return find(Row, where=[Row.kind == a, Row.kind != b, Row.kind != c], limit=10)


@unit(path="/rows")
class Table:
    rows: Rows

    @query(path="/f/every", public=True)
    async def every(self) -> list[Row]:
        return await self.rows.every()

    @query(path="/p/every", public=True)
    async def every_too(self) -> list[Row]:
        found = await self.rows.every()
        return found

    @query(path="/f/day", public=True)
    async def day(self, id: int) -> datetime.date | None:
        return await self.rows.day(id)

    @query(path="/p/day", public=True)
    async def day_too(self, id: int) -> datetime.date | None:
        found = await self.rows.day(id)
        return found

    @query(path="/f/total", public=True)
    async def total(self) -> int:
        return await self.rows.total()

    @query(path="/p/total", public=True)
    async def total_too(self) -> int:
        found = await self.rows.total()
        return found

    @query(path="/f/paged", public=True)
    async def paged(self, size: int) -> Page[Row]:
        return await self.rows.paged(size)

    @query(path="/p/paged", public=True)
    async def paged_too(self, size: int) -> Page[Row]:
        found = await self.rows.paged(size)
        return found

    @query(path="/f/kinds", public=True)
    async def kinds(self) -> list[ByKind]:
        return await self.rows.kinds()

    @query(path="/p/kinds", public=True)
    async def kinds_too(self) -> list[ByKind]:
        found = await self.rows.kinds()
        return found

    @query(path="/f/both", public=True)
    async def both(self) -> Both:
        return await self.rows.both()

    @query(path="/p/both", public=True)
    async def both_too(self) -> Both:
        found = await self.rows.both()
        return found

    # Turned round, so that a wrong order of the arguments shows. Over several lines.
    @query(path="/f/three", public=True)
    async def three(self, a: str, b: str, c: str) -> list[Row]:
        return await self.rows.three(
            c, a,
            b,
        )

    @query(path="/p/three", public=True)
    async def three_too(self, a: str, b: str, c: str) -> list[Row]:
        found = await self.rows.three(c, a, b)
        return found


@repo
class Words:
    @db
    def one(self, id: int) -> Word:
        return get(Word, id)

    @db
    def new(self, text: str) -> Word:
        return add(Word(text=text))


@contract
class Dictionary(Protocol):
    @query
    async def one(self, id: int) -> Word: ...

    # A query that writes: Python refuses it, so a command cannot go around it.
    @query
    async def make(self, text: str) -> Word: ...


@service
class DictionaryService(Dictionary):
    words: Words

    async def one(self, id: int) -> Word:
        return await self.words.one(id)

    async def make(self, text: str) -> Word:
        return await self.words.new(text)


@unit(path="/words")
class Shelf:
    dictionary: Dictionary

    @query(path="/{id}", public=True)
    async def one(self, id: int) -> Word:
        return await self.dictionary.one(id)

    @command(path="/{text}", public=True)
    async def make(self, text: str) -> Word:
        return await self.dictionary.make(text)


def logged(function):
    @functools.wraps(function)
    async def around(*args, **kwargs):
        return await function(*args, **kwargs)

    return around


@repo
class Repo:
    @db
    def one(self, id: int) -> Item:
        return get(Item, id)

    @db
    def named(self, name: str, limit: int) -> list[Item]:
        return find(Item, where=[Item.name == name], order=Item.id, limit=limit)

    @db
    def some(self, limit: int = 2) -> list[Item]:
        return find(Item, order=Item.id, limit=limit)

    @db
    def make(self, name: str) -> Item:
        return add(Item(name=name, price=1))


@service
class Middle:
    repo: Repo

    async def one(self, id: int) -> Item:
        """A docstring may stand before."""
        return await self.repo.one(id)

    async def named(self, limit: int, name: str) -> list[Item]:
        return await self.repo.named(limit=limit, name=name)

    @logged
    async def decorated(self, id: int) -> Item:
        return await self.repo.one(id)


@contract
class Catalog(Protocol):
    @query
    async def one(self, id: int) -> Item: ...


@service
class CatalogService(Catalog):
    repo: Repo

    async def one(self, id: int) -> Item:
        return await self.repo.one(id)


@unit(path="/items")
class Items:
    repo: Repo
    middle: Middle
    catalog: Catalog

    # Forwarded.
    @query(path="/f/one/{id}", allow="items:read")
    async def one(self, id: int) -> Item:
        return await self.repo.one(id)

    @query(path="/f/layers/{id}", allow="items:read")
    async def layers(self, id: int) -> Item:
        return await self.middle.one(id)

    @query(path="/f/named", allow="items:read")
    async def named(self, name: str, limit: int = 5) -> list[Item]:
        return await self.middle.named(limit, name=name)

    @query(path="/f/contract/{id}", allow="items:read")
    async def by_contract(self, id: int) -> Item:
        return await self.catalog.one(id)

    # The same, in Python.
    @query(path="/p/one/{id}", allow="items:read")
    async def one_too(self, id: int) -> Item:
        found = await self.repo.one(id)
        return found

    @query(path="/p/named", allow="items:read")
    async def named_too(self, name: str, limit: int = 5) -> list[Item]:
        found = await self.repo.named(name, limit)
        return found

    # Shapes that are not only handed on.
    @query(path="/n/constant/{id}")
    async def constant(self, id: int) -> list[Item]:
        return await self.repo.some(1)

    @query(path="/n/expression/{id}")
    async def expression(self, id: int) -> Item:
        return await self.repo.one(id + 0)

    @query(path="/n/unused/{id}")
    async def unused(self, id: int, name: str = "") -> Item:
        return await self.repo.one(id)

    @query(path="/n/default")
    async def default(self) -> list[Item]:
        return await self.repo.some()

    @query(path="/n/caller/{id}")
    async def who(self, id: int, caller: Caller) -> Item:
        return await self.repo.one(id)

    @query(path="/n/decorated/{id}")
    async def decorated(self, id: int) -> Item:
        return await self.middle.decorated(id)

    @command(path="/n/write/{name}")
    async def write(self, name: str) -> Item:
        return await self.repo.make(name)

    @query(path="/n/reads-a-write/{name}")
    async def reads_a_write(self, name: str) -> Item:
        return await self.repo.make(name)


@pytest.fixture(autouse=True)
def table():
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-q", "-c", TABLE], check=True)


@pytest.fixture
def ran(monkeypatch):
    """The `@db` calls that Python made."""
    calls = []
    run = call.run

    async def counted(*args, **kwargs):
        calls.append(args)
        return await run(*args, **kwargs)

    monkeypatch.setattr(call, "run", counted)
    return calls


def app():
    return App(Items, tokens=TOKENS, config=CONFIG)


PAIRS = [
    ("one/1", "one/1"), ("one/999", "one/999"), ("one/3", "one/3"), ("one/x", "one/x"),
    ("layers/2", "one/2"), ("layers/999", "one/999"),
    ("named?name=bolt", "named?name=bolt"), ("named?name=none", "named?name=none"),
    ("named?name=nut&limit=0", "named?name=nut&limit=0"), ("named", "named"),
]


@pytest.mark.parametrize("token", ["a", "b", "c", "wrong", None])
async def test_both_ways_answer_the_same(serving, ran, token):
    async with serving(app()) as (client, _):
        headers = client.bearer(token) if token else {}
        for forwarded, python in PAIRS:
            ran.clear()
            one = await client.call("GET", f"/items/f/{forwarded}", None, headers)
            assert not ran, forwarded
            two = await client.call("GET", f"/items/p/{python}", None, headers)
            assert (one.status, one.body) == (two.status, two.body), forwarded
            same = ("content-type", "www-authenticate", "cache-control", "etag")
            assert [one.headers.get(name) for name in same] == [two.headers.get(name) for name in same]
            if one.status == 200:
                assert len(ran) == 1, python


async def test_what_is_not_only_handed_on_runs_in_python(serving, ran):
    async with serving(app()) as (client, _):
        ann = client.bearer("a")
        for path in ("constant/1", "expression/1", "unused/1", "default", "caller/1", "decorated/1"):
            ran.clear()
            answer = await client.call("GET", f"/items/n/{path}", None, ann)
            assert (answer.status, len(ran)) == (200, 1), (path, answer.text)
        ran.clear()
        answer = await client.call("POST", "/items/n/write/pin", None, ann)
        assert (answer.status, len(ran)) == (200, 0), answer.text
        answer = await client.call("GET", "/items/n/reads-a-write/pin", None, ann)
        assert (answer.status, len(ran)) == (500, 1), answer.text


async def test_an_object_that_was_changed_runs_in_python(serving, ran):
    class Fake(Repo):
        async def one(self, id: int) -> Item:
            return Item(id=id, name="fake", price=Decimal(0), tenant_id="one")

    def make(*more):
        return App(Items, tokens=TOKENS, config=CONFIG, replace=list(more))

    async with serving(make(Fake)) as (client, _):
        answer = await client.call("GET", "/items/f/one/1", None, client.bearer("a"))
        assert answer.json["name"] == "fake"


def test_why_python_runs():
    from vector2 import _forward

    async def shown(self, id: int) -> Shown:
        return await self.repo.one(id)

    async def one(self, id: int) -> Shown: ...

    assert _forward.layer(shown) == ("repo", "one", ("id",), ())
    assert "code of its own" in _forward.passes(shown, one, ("id",), ())
    assert "decorator" in _forward.layer(Middle.decorated)
    for function in (Items.constant, Items.expression, Items.default, Items.one_too, Items.unused):
        assert isinstance(_forward.layer(function), str) or function is Items.default, function


def test_explain_says_how_each_route_is_answered(tmp_path):
    source = (
        "from vector2 import App, command, query, repo, unit\n"
        "from vector2.db import Model, add, db, get, key\n\n"
        "class Word(Model, table='forward_word'):\n    id: int = key()\n    text: str\n\n"
        "@repo\nclass Words:\n    @db\n    def one(self, id: int) -> Word:\n        return get(Word, id)\n\n"
        "    @db\n    def new(self, text: str) -> Word:\n        return add(Word(text=text))\n\n"
        "@unit(path='/w')\nclass Show:\n    words: Words\n\n"
        "    @query(path='/a/{id}', public=True)\n    async def a(self, id: int) -> Word:\n"
        "        return await self.words.one(id)\n\n"
        "    @query(path='/b/{id}', public=True)\n    async def b(self, id: int) -> Word:\n"
        "        return await self.words.one(id + 0)\n\n"
        "    @command(path='/c', public=True)\n    async def c(self, text: str) -> Word:\n"
        "        return await self.words.new(text)\n\n"
        f"app = App(Show, config={CONFIG!r})\n"
    )
    (tmp_path / "shown.py").write_text(source, encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", "shown.py:app"], cwd=tmp_path, capture_output=True, text=True
    )
    assert "GET /w/a/{id}: without Python" in done.stdout, done.stdout + done.stderr
    assert "GET /w/b/{id}: through Python: " in done.stdout, done.stdout
    assert "POST /w/c: without Python" in done.stdout, done.stdout


@pytest.mark.parametrize("flavor", ["dev", "uat"])
async def test_a_contract_is_followed_only_where_it_checks_nothing(serving, ran, monkeypatch, tmp_path, flavor):
    cert, secret = tmp_path / "c.crt", tmp_path / "c.key"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
         "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
         "-keyout", str(secret), "-out", str(cert)],
        check=True, capture_output=True,
    )
    monkeypatch.setenv("VECTOR_FLAVOR", flavor)
    files = "" if flavor == "dev" else f'cert = "{cert}"\nkey = "{secret}"\n'
    config = CONFIG.replace("http_tcp = true\n", "http_tcp = true\n" + files)
    async with serving(App(Shelf, config=config)) as (client, _):
        ran.clear()
        found = await client.call("GET", "/words/1")
        assert (found.status, found.json) == (200, {"id": 1, "text": "hi"}), found.text
        assert len(ran) == (1 if flavor == "dev" else 0)
        missing = await client.call("GET", "/words/9")
        assert missing.status == 404
        ran.clear()
        written = await client.call("POST", "/words/no")
        assert (written.status, len(ran)) == (500, 1), written.text
        assert (await client.call("GET", "/words/2")).status == 404


ROWS = [
    "every", "day?id=1", "day?id=2", "total", "paged?size=1", "paged?size=5", "kinds", "both",
    "three?a=blue&b=blue&c=red", "three?a=red&b=red&c=blue", "three?a=x&b=red&c=red",
]


async def test_each_shape_of_answer_is_the_same(serving, ran):
    async with serving(App(Table, config=CONFIG)) as (client, _):
        for path in ROWS:
            ran.clear()
            one = await client.call("GET", f"/rows/f/{path}")
            assert not ran, path
            two = await client.call("GET", f"/rows/p/{path}")
            assert (one.status, one.body) == (two.status, two.body), path
            assert one.status == 200 and len(ran) == 1, (path, one.text)
            assert one.headers["content-type"] == two.headers["content-type"]


def chain(layers):
    """A unit whose route passes through `layers` services to the repo."""
    made = [Repo]
    for number in range(layers):
        async def one(self, id: int) -> Item:
            return await self.below.one(id)

        made.append(service(type(f"Layer{number}", (), {"__annotations__": {"below": made[-1]}, "one": one})))

    async def route(self, id: int) -> Item:
        return await self.below.one(id)

    route = query(path="/{id}", allow="items:read")(route)
    top = unit(path="/chain")(type("Chain", (), {"__annotations__": {"below": made[-1]}, "one": route}))
    return App(top, provide=made, tokens=TOKENS, config=CONFIG)


# The route and 7 services are 8 layers; one more is too many.
@pytest.mark.parametrize("services, python", [(7, 0), (8, 1)])
async def test_at_most_8_layers_are_followed(serving, ran, services, python):
    async with serving(chain(services)) as (client, _):
        answer = await client.call("GET", "/chain/1", None, client.bearer("a"))
        assert (answer.status, len(ran)) == (200, python), answer.text


class Loud(Model, table="forward_word"):
    id: int = key()
    text: str

    def __post_init__(self):
        object.__setattr__(self, "text", self.text.upper())


@repo
class Kept:
    @cached(seconds=60)
    @db
    def word(self, id: int) -> Word:
        return get(Word, id)


@guard
class Shut:
    async def allow(self, call: Call) -> bool:
        return False


@unit(path="/kept")
class Held:
    words: Kept

    @query(path="/f/{id}", public=True)
    async def word(self, id: int) -> Word:
        return await self.words.word(id)


@unit(path="/shut", guards=(Shut,))
class Guarded:
    words: Kept

    @query(path="/{id}", public=True)
    async def word(self, id: int) -> Word:
        return await self.words.word(id)


async def test_a_cached_read_is_forwarded_and_a_guard_is_asked(serving, ran):
    async with serving(App(Held, Guarded, config=CONFIG)) as (client, _):
        first, second = [await client.call("GET", "/kept/f/1") for _ in range(2)]
        assert (first.status, first.body, len(ran)) == (200, second.body, 0), first.text
        refused = await client.call("GET", "/shut/1")
        assert (refused.status, len(ran)) == (403, 0), refused.text


@repo
class Changing:
    @db
    def loud(self, id: int) -> Loud:
        return get(Loud, id)

    @db
    def word(self, id: int) -> Word:
        return get(Word, id)

    @db
    def item(self, id: int) -> Item:
        return get(Item, id)


@unit(path="/changed")
class Changed:
    words: Changing

    @on_start
    async def swap(self):
        self.words.word = self.other

    async def other(self, id: int) -> Word:
        return Word(id=id, text="swapped")

    @query(path="/hook/{id}", public=True)
    async def hook(self, id: int) -> Word:
        return await self.words.word(id)

    @query(path="/loud/{id}", public=True)
    async def loud(self, id: int) -> Loud:
        return await self.words.loud(id)

    @query(path="/other-type/{id}", public=True)
    async def other_type(self, id: str) -> Loud:
        return await self.words.loud(id)

    @query(path="/tenant/{id}", public=True)
    async def tenant(self, id: int) -> Item:
        return await self.words.item(id)

    @query(path="/limited/{id}", public=True, rate=Rate(1, per="minute"))
    async def limited(self, id: int) -> Loud:
        return await self.words.loud(id)


async def test_what_changes_the_answer_runs_in_python(serving, ran):
    async with serving(App(Changed, config=CONFIG)) as (client, _):
        swapped = await client.call("GET", "/changed/hook/1")
        assert (swapped.status, swapped.json["text"], len(ran)) == (200, "swapped", 0), swapped.text
        loud = await client.call("GET", "/changed/loud/1")
        assert (loud.status, loud.json["text"], len(ran)) == (200, "HI", 1), loud.text
        ran.clear()
        other = await client.call("GET", "/changed/other-type/1")
        assert len(ran) == 1, other.text
        ran.clear()
        tenant = await client.call("GET", "/changed/tenant/1")
        assert (tenant.status, tenant.error, len(ran)) == (403, "E_FORBIDDEN", 1), tenant.text
        statuses = [(await client.call("GET", "/changed/limited/1")).status for _ in range(2)]
        assert statuses == [200, 429]
