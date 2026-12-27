"""`set_many`: many rows, each with its own values, all or none.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built; PostgreSQL also
needs VECTOR2_TEST_DB (the address for `psql`) and VECTOR2_TEST_DB_CONFIG (the
lines of `[db]` for the same database)."""

import asyncio
import importlib.util
import os
import re
import subprocess
import sys
import uuid
from dataclasses import dataclass
from typing import Annotated

import pytest

from conftest import make_tables
from vector2 import App, Caller, command, query, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import (  # noqa: E402
    Deleted, Encrypted, Model, Ref, add, cached, change, count, db, find, get, key, remove, save, set_many, version,
)
from vector2.roles import Access, Can, rule  # noqa: E402

ADDRESS = os.environ.get("VECTOR2_TEST_DB")
BACKENDS = ["sqlite", *(["postgres"] if ADDRESS else [])]
SECRET = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="
# Row security needs a role that is no superuser: the policies count for it.
ROLE = "v2_set_many_app"


class Board(Model, tenant=True, table="sm_board"):
    id: uuid.UUID = key()
    tenant_id: str
    name: str


class Card(Model, tenant=True, table="sm_card"):
    id: uuid.UUID = key()
    tenant_id: str
    owner_id: str
    position: int
    title: str
    tags: list[str]
    board_id: Annotated[uuid.UUID | None, Ref(Board)] = None
    secret: Annotated[str | None, Encrypted(search=True)] = None
    gone: Deleted = None
    rev: int = version()


class Odd(Model, table="sm_odd"):
    """Column names that a statement of `set_many` uses for itself."""

    id: int = key()
    k: str
    val: str
    v0: int
    v1: int


@dataclass
class Move:
    id: uuid.UUID
    position: int
    title: str


@dataclass
class TextMove:
    id: str
    position: int


@dataclass
class Place:
    id: uuid.UUID
    board_id: uuid.UUID | None
    tags: list[str]


@dataclass
class Sealed:
    id: str
    secret: str | None


@dataclass
class OddRow:
    id: int
    k: str
    val: str
    v0: int
    v1: int


@dataclass
class Moves:
    moves: list[Move]


@dataclass
class TextMoves:
    moves: list[TextMove]


@dataclass
class Places:
    places: list[Place]


@dataclass
class Secrets:
    rows: list[Sealed]


@dataclass
class OddRows:
    rows: list[OddRow]


class CardCan(Can):
    OWN = "cards:own"
    ALL = "cards:all"


@rule(CardCan.OWN)
class OwnCards:
    def only(self, card: Card, user: Caller) -> bool:
        return card.owner_id == user.user_id


@unit(path="/cards")
class Cards:
    @db
    def put(self, title: str, position: int) -> Card:
        caller_board = add(Board(name=title))
        return add(Card(owner_id=title, position=position, title=title, tags=[], board_id=caller_board.id))

    @db
    def rows(self) -> list[Card]:
        return find(Card, order=Card.position, limit=2000)

    @cached(seconds=600)
    @db
    def titled(self, title: str) -> int:
        return count(Card, where=[Card.title == title])

    @db
    def move(self, moves: list[Move]) -> None:
        set_many(Card, moves)

    @db
    def move_text(self, moves: list[TextMove]) -> None:
        set_many(Card, moves)

    @db
    def put_places(self, places: list[Place]) -> None:
        set_many(Card, places)

    @db
    def seal(self, rows: list[Sealed]) -> None:
        set_many(Card, rows)

    @db
    def holding(self, secret: str) -> list[Card]:
        return find(Card, where=[Card.secret == secret], order=Card.position, limit=50)

    @db
    def drop(self, id: str) -> None:
        remove(Card, where=[Card.id == id])

    @db
    def board(self, id: str) -> Board:
        card = get(Card, id)
        return get(Board, card.board_id)

    @db
    def keep(self, id: str, secret: str) -> None:
        save(Card, id, secret=secret)

    @db
    def rewrite(self, id: str, secret: str) -> None:
        change(Card, where=[Card.id == id], secret=secret)

    @db
    def odd(self, k: str) -> Odd:
        return add(Odd(k=k, val=k, v0=0, v1=0))

    @db
    def odd_move(self, rows: list[OddRow]) -> None:
        set_many(Odd, rows)

    @db
    def odds(self) -> list[Odd]:
        return find(Odd, order=Odd.id, limit=50)

    @command(path="/make/{title}/{position}", allow=CardCan.ALL)
    async def make(self, title: str, position: int) -> str:
        return str((await self.put(title, position)).id)

    @query(path="/", allow=CardCan.ALL)
    async def every(self) -> list[Card]:
        return await self.rows()

    @query(path="/titled/{title}", allow=CardCan.ALL)
    async def kept(self, title: str) -> int:
        return await self.titled(title)

    @command(path="/move", allow=CardCan.ALL)
    async def do_move(self, new: Moves) -> None:
        await self.move(new.moves)

    @command(path="/own", allow=CardCan.OWN)
    async def own(self, new: Moves) -> None:
        await self.move(new.moves)

    @command(path="/text", allow=CardCan.ALL)
    async def text(self, new: TextMoves) -> None:
        await self.move_text(new.moves)

    @command(path="/places", allow=CardCan.ALL)
    async def places(self, new: Places) -> None:
        await self.put_places(new.places)

    @command(path="/seal", allow=CardCan.ALL)
    async def sealed(self, new: Secrets) -> None:
        await self.seal(new.rows)

    @query(path="/holding/{secret}", allow=CardCan.ALL)
    async def held(self, secret: str) -> list[str]:
        return [card.title for card in await self.holding(secret)]

    @command(path="/keep/{id}/{secret}", allow=CardCan.ALL)
    async def kept_secret(self, id: str, secret: str) -> None:
        await self.keep(id, secret)

    @command(path="/rewrite/{id}/{secret}", allow=CardCan.ALL)
    async def rewritten(self, id: str, secret: str) -> None:
        await self.rewrite(id, secret)

    @command(path="/drop/{id}", allow=CardCan.ALL)
    async def dropped(self, id: str) -> None:
        await self.drop(id)

    @query(path="/board/{id}", allow=CardCan.ALL)
    async def board_of(self, id: str) -> str:
        return str((await self.board(id)).id)

    @command(path="/odd/{k}", allow=CardCan.ALL)
    async def make_odd(self, k: str) -> int:
        return (await self.odd(k)).id

    @command(path="/odd-move", allow=CardCan.ALL)
    async def move_odd(self, new: OddRows) -> None:
        await self.odd_move(new.rows)

    @query(path="/odds", allow=CardCan.ALL)
    async def all_odds(self) -> list[Odd]:
        return await self.odds()


class _Migrate:
    """The job of `vector2 migrate`, as the engine gives it to `_command`."""

    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


async def migrate(app, folder):
    from vector2 import _loop

    await _loop._command(app, _Migrate(), str(folder), "dev")


class Shop:
    """The served app of one test, and its callers: two tenants, two users."""

    def __init__(self, client) -> None:
        self.client = client

    async def post(self, path: str, body=None, who: str | None = "ann"):
        return await self.client.call("POST", path, body, self.client.bearer(who) if who else {})

    async def get(self, path: str, who: str = "ann"):
        reply = await self.client.call("GET", path, headers=self.client.bearer(who))
        assert reply.status == 200, reply.text
        return reply.json

    async def make(self, title: str, position: int, who: str = "ann") -> str:
        reply = await self.post(f"/cards/make/{title}/{position}", who=who)
        assert reply.status == 200, reply.text
        return reply.json

    async def seen(self, who: str = "ann") -> dict[str, tuple[int, str, int]]:
        return {row["id"]: (row["position"], row["title"], row["rev"]) for row in await self.get("/cards", who)}


@pytest.fixture(params=BACKENDS)
def shop(request, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    keys = tmp_path / ".vector" / "keys"
    keys.mkdir(parents=True)
    (keys / "dev.key").write_text(f"vector-key-1:{SECRET}\n", encoding="utf-8")
    (keys / "dev.key").chmod(0o600)
    subprocess.run([sys.executable, "-m", "vector2", "secrets", "set", "db.encryption_key"],
                   check=True, cwd=tmp_path, text=True, input=SECRET + "\n")
    if request.param == "sqlite":
        module, lines = "sqlite", f'kind = "sqlite"\nname = "{tmp_path.as_posix()}/set_many_test.db"'
    else:
        module, lines = "postgres", os.environ["VECTOR2_TEST_DB_CONFIG"] + "\nrow_security = true"
        sql("drop schema public cascade")
        sql("create schema public")
        sql(f"drop role if exists {ROLE}")
        sql(f"create role {ROLE} login")
    def configure(lines: str) -> None:
        (tmp_path / "vector.toml").write_text(
            f'[server]\nhttp_tcp = true\n[shape]\nkind = "monolith"\n[modules]\nuse = ["db", "{module}", "roles"]\n'
            f"[db]\n{lines}\n", encoding="utf-8",
        )

    configure(lines)
    both = (str(CardCan.OWN), str(CardCan.ALL))
    tenant, far = uuid.uuid4().hex, uuid.uuid4().hex
    tokens = {
        "ann": Caller(tenant, "ann", both), "bob": Caller(tenant, "bob", both),
        "far": Caller(far, "far", both), "none": Caller(tenant, "none"),
    }

    # The app is made from a file of the folder, so that it reads the secrets there.
    (tmp_path / "make_app.py").write_text(
        "from vector2 import App\n\n\ndef make(*units, **options):\n    return App(*units, **options)\n",
        encoding="utf-8",
    )
    spec = importlib.util.spec_from_file_location(f"make_app_{tmp_path.name}", tmp_path / "make_app.py")
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)

    def app() -> App:
        return loaded.make(Cards, provide=[Access(rules=[OwnCards])], tokens=tokens)

    class Opened:
        async def __aenter__(self) -> Shop:
            if request.param == "sqlite":
                await make_tables(app(), tmp_path)
            else:
                await migrate(app(), tmp_path)
                sql(f"grant usage on schema public to {ROLE}")
                sql(f"grant select, insert, update, delete on all tables in schema public to {ROLE}")
                sql(f"grant usage, select on all sequences in schema public to {ROLE}")
                configure(re.sub(r'(?m)^user = "[^"]*"', f'user = "{ROLE}"', lines))
            self.serving = serving(app())
            client, _ = await self.serving.__aenter__()
            made = Shop(client)
            made.backend = request.param
            return made

        async def __aexit__(self, *error):
            return await self.serving.__aexit__(*error)

    return Opened()


def sql(text: str) -> None:
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)


def moves(*rows):
    return {"moves": [{"id": id, "position": position, "title": title} for id, position, title in rows]}


async def test_each_row_takes_its_own_values_and_the_version_counts_up(shop):
    async with shop as app:
        a, b, c = [await app.make(name, n) for n, name in enumerate(("a", "b", "c"))]
        assert [await app.get(f"/cards/titled/{title}") for title in ("a", "A")] == [1, 0]
        reply = await app.post("/cards/move", moves((a, 10, "A"), (c, 30, "C")))
        assert reply.status in (200, 204), reply.text
        assert await app.seen() == {a: (10, "A", 2), b: (1, "b", 1), c: (30, "C", 2)}
        # The kept answer of `@cached` is gone.
        assert [await app.get(f"/cards/titled/{title}") for title in ("a", "A")] == [0, 1]
        # An empty list does nothing.
        assert (await app.post("/cards/move", moves())).status in (200, 204)
        assert await app.seen() == {a: (10, "A", 2), b: (1, "b", 1), c: (30, "C", 2)}


async def test_one_bad_row_changes_nothing(shop):
    async with shop as app:
        mine, other = await app.make("ann", 1), await app.make("bob", 2)
        far = await app.make("far", 3, who="far")
        gone = await app.make("gone", 4)
        assert (await app.post(f"/cards/drop/{gone}")).status in (200, 204)
        before = await app.seen()
        for bad in (str(uuid.uuid4()), far, gone):
            reply = await app.post("/cards/move", moves((mine, 100, "no"), (bad, 101, "no")))
            assert (reply.status, reply.error) == (404, "E_NOT_FOUND"), reply.text
        # A row that the rule of `only` hides is as missing as one that is not there.
        reply = await app.post("/cards/own", moves((mine, 100, "no"), (other, 101, "no")))
        assert reply.status == 404, reply.text
        assert await app.seen() == before
        assert await app.seen("far") == {far: (3, "far", 1)}
        assert (await app.post("/cards/own", moves((mine, 100, "yes")))).status in (200, 204)
        assert (await app.seen())[mine] == (100, "yes", 2)


async def test_who_may_call_it(shop):
    async with shop as app:
        a = await app.make("a", 1)
        body = moves((a, 9, "z"))
        for who, status in ((None, 401), ("wrong", 401), ("none", 403)):
            assert (await app.post("/cards/move", body, who=who)).status == status, who
        assert (await app.post("/cards/move", body, who="far")).status == 404
        assert (await app.seen())[a] == (1, "a", 1)


async def test_the_same_key_twice_and_too_many_rows_are_refused(shop):
    async with shop as app:
        a = await app.make("a", 1)
        for second in (a, a.upper(), a.replace("-", "")):
            reply = await app.post("/cards/text", {"moves": [{"id": a, "position": 5}, {"id": second, "position": 6}]})
            assert reply.status != 200 and reply.status != 204 and reply.status < 500, reply.text
        # A UUID key without hyphens would seal an encrypted value for another key.
        for path, row in (("text", {"id": a.replace("-", ""), "position": 5}),
                          ("seal", {"id": a.replace("-", ""), "secret": "lost"})):
            reply = await app.post(f"/cards/{path}", {"moves" if path == "text" else "rows": [row]})
            assert reply.error == "E_VALIDATION" and "hyphens" in reply.text, reply.text
        reply = await app.post("/cards/move", moves((a, 5, "x"), (a, 6, "y")))
        assert reply.error == "E_VALIDATION" and "same key twice" in reply.text, reply.text
        reply = await app.post("/cards/move", moves(*[(str(uuid.uuid4()), 1, "x") for _ in range(1001)]))
        assert reply.error == "E_VALIDATION" and "at most 1000" in reply.text, reply.text
        assert (await app.seen())[a] == (1, "a", 1)


async def test_a_thousand_rows_in_one_call(shop):
    async with shop as app:
        ids = [await app.make(f"c{n:04}", n) for n in range(1000)]
        reply = await app.post("/cards/move", moves(*[(id, 5000 - n, f"m{n}") for n, id in enumerate(ids)]))
        assert reply.status in (200, 204), reply.text
        seen = await app.seen()
        assert [seen[id] for id in ids] == [(5000 - n, f"m{n}", 2) for n in range(1000)]


async def test_keys_given_as_text(shop):
    async with shop as app:
        a, b = await app.make("a", 1), await app.make("b", 2)
        reply = await app.post("/cards/text", {"moves": [{"id": a, "position": 7}, {"id": b, "position": 8}]})
        assert reply.status in (200, 204), reply.text
        assert await app.seen() == {a: (7, "a", 2), b: (8, "b", 2)}


async def test_save_and_change_seal_for_every_spelling_of_the_key(shop):
    async with shop as app:
        a = await app.make("a", 1)
        spellings = {"capitals": a.upper(), "bare": a.replace("-", ""), "braces": "{%s}" % a}
        kept, written = None, 0
        for name, spelled in spellings.items():
            for path in ("keep", "rewrite"):
                secret = f"{path}-{name}"
                reply = await app.post(f"/cards/{path}/{spelled}/{secret}")
                assert reply.status in (200, 204, 404), (spelled, reply.text)
                # It opens again, and its search finds it.
                (row,) = await app.get("/cards")
                # A database that keeps a UUID as text does not know the other spelling.
                if row["secret"] == kept:
                    continue
                assert row["secret"] == secret, (spelled, path)
                assert await app.get(f"/cards/holding/{secret}") == ["a"]
                kept, written = secret, written + 1
        # PostgreSQL finds the row by every spelling, SQLite by none of these.
        assert written in (0, 2 * len(spellings)), written


async def test_two_requests_with_the_same_rows_in_opposite_order_both_pass(shop):
    async with shop as app:
        ids = [await app.make(f"c{n}", n) for n in range(20)]
        one = moves(*[(id, n, "one") for n, id in enumerate(ids)])
        two = moves(*[(id, n, "two") for n, id in reversed(list(enumerate(ids)))])
        replies = await asyncio.gather(*(app.post("/cards/move", body) for _ in range(10) for body in (one, two)))
        assert {reply.status for reply in replies} <= {200, 204}, [reply.text for reply in replies]
        seen = await app.seen()
        assert len({title for _, title, _ in seen.values()}) == 1
        assert {rev for _, _, rev in seen.values()} == {21}


async def test_links_lists_and_empty_values(shop):
    async with shop as app:
        a, b = await app.make("a", 1), await app.make("b", 2)
        far = await app.make("far", 3, who="far")
        board_b = (await app.get(f"/cards/board/{b}"))
        foreign = (await app.get(f"/cards/board/{far}", who="far"))
        before = await app.get("/cards")
        for bad in (foreign, str(uuid.uuid4())):
            reply = await app.post("/cards/places", {"places": [
                {"id": a, "board_id": board_b, "tags": ["x"]}, {"id": b, "board_id": bad, "tags": []}]})
            assert reply.status == 404, reply.text
            assert await app.get("/cards") == before
        reply = await app.post("/cards/places", {"places": [
            {"id": a, "board_id": board_b, "tags": ["x", "y"]}, {"id": b, "board_id": None, "tags": []}]})
        assert reply.status in (200, 204), reply.text
        rows = {row["id"]: (row["board_id"], row["tags"]) for row in await app.get("/cards")}
        assert rows == {a: (board_b, ["x", "y"]), b: (None, [])}


async def test_an_encrypted_and_searchable_field(shop):
    async with shop as app:
        a, b = await app.make("a", 1), await app.make("b", 2)
        reply = await app.post("/cards/seal", {"rows": [{"id": a, "secret": "red"}, {"id": b, "secret": None}]})
        assert reply.status in (200, 204), reply.text
        assert {row["id"]: row["secret"] for row in await app.get("/cards")} == {a: "red", b: None}
        assert await app.get("/cards/holding/red") == ["a"]
        # A key in capital letters must not seal a value that never opens again.
        reply = await app.post("/cards/seal", {"rows": [{"id": a.upper(), "secret": "blue"}]})
        assert reply.status in (200, 204, 404), reply.text
        rows = {row["id"]: row["secret"] for row in await app.get("/cards")}
        # PostgreSQL reads a UUID in any spelling; SQLite has the text as it is.
        assert (reply.status == 404) == (app.backend == "sqlite"), reply.text
        assert rows[a] == ("red" if app.backend == "sqlite" else "blue")


async def test_columns_named_like_the_parts_of_the_statement(shop):
    async with shop as app:
        ids = [(await app.post(f"/cards/odd/{name}")).json for name in ("p", "q")]
        rows = [{"id": id, "k": f"k{id}", "val": f"val{id}", "v0": id * 10, "v1": id * 100} for id in ids]
        reply = await app.post("/cards/odd-move", {"rows": rows[::-1]})
        assert reply.status in (200, 204), reply.text
        assert await app.get("/cards/odds") == rows
