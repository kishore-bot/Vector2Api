"""What a rule with `only` or `after` says about the rows that a call writes: a row
that it does not hold for undoes the whole call. The database of `test_only.py`."""

import os
import uuid
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, command, query, unit
from vector2.errors import StartupError

DB = os.environ.get("VECTOR2_TEST_ONLY_DB")
if not DB:
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import add, change, db, find, remove, save, set_many  # noqa: E402
from only_data import Task  # noqa: E402
from vector2.roles import Access, Can, rule  # noqa: E402

CONFIG = f'[server]\nhttp_tcp = true\n[shape]\nkind = "monolith"\n[modules]\nuse = ["db", "sqlite", "roles"]\n[db]\n{DB}\n'


class PadCan(Can):
    OWN = "pads:own"
    GIVE = "pads:give"
    ALL = "pads:all"


@rule(PadCan.OWN)
class OwnPads:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id


@rule(PadCan.GIVE)
class GivePads:
    """The owner may hand a row over, but not under the title "secret"."""

    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id

    def after(self, task: Task, user: Caller) -> bool:
        return task.title != "secret"


@dataclass
class Line:
    id: int
    owner_id: str


@dataclass
class New:
    owner_id: str
    title: str


@dataclass
class Lines:
    lines: list[Line]


@dataclass
class News:
    rows: list[New]


@unit(path="/pads")
class Pads:
    @db
    def one(self, owner: str, title: str) -> int:
        return add(Task(owner_id=owner, title=title)).id

    @db
    def many(self, rows: list[New]) -> None:
        add([Task(owner_id=row.owner_id, title=row.title) for row in rows])

    @db
    def give(self, id: int, owner: str, title: str) -> None:
        save(Task, id, owner_id=owner, title=title)

    @db
    def move(self, id: int, owner: str) -> None:
        change(Task, where=[Task.id == id], owner_id=owner)

    @db
    def gone(self, owner: str) -> None:
        made = add(Task(owner_id=owner, title="short"))
        remove(Task, where=[Task.id == made.id])

    @db
    def lines(self, lines: list[Line]) -> None:
        set_many(Task, lines)

    @db
    def rows(self) -> list[Task]:
        return find(Task, order=Task.id, limit=50)

    @command(path="/one/{owner}/{title}", allow=PadCan.OWN)
    async def add_one(self, owner: str, title: str) -> int:
        return await self.one(owner, title)

    @command(path="/many", allow=PadCan.OWN)
    async def add_many(self, body: News) -> None:
        await self.many(body.rows)

    @command(path="/save/{id}/{owner}/{title}", allow=PadCan.OWN)
    async def save_one(self, id: int, owner: str, title: str) -> None:
        await self.give(id, owner, title)

    @command(path="/move/{id}/{owner}", allow=PadCan.OWN)
    async def move_one(self, id: int, owner: str) -> None:
        await self.move(id, owner)

    @command(path="/gone/{owner}", allow=PadCan.OWN)
    async def add_and_remove(self, owner: str) -> None:
        await self.gone(owner)

    @command(path="/lines", allow=PadCan.OWN)
    async def set_lines(self, body: Lines) -> None:
        await self.lines(body.lines)

    # The first write is good, the second is not: neither may stay.
    @command(path="/both/{owner}", allow=PadCan.OWN)
    async def both(self, owner: str) -> None:
        await self.one("ann", "first")
        await self.one(owner, "second")

    @command(path="/give/{id}/{owner}/{title}", allow=PadCan.GIVE)
    async def hand_over(self, id: int, owner: str, title: str) -> None:
        await self.give(id, owner, title)

    @query(path="/", allow=PadCan.ALL)
    async def every(self) -> list[str]:
        return [f"{row.owner_id}:{row.title}" for row in await self.rows()]


async def test_a_written_row_must_fit_the_rule(serving):
    may = tuple(str(one) for one in (PadCan.OWN, PadCan.GIVE, PadCan.ALL))
    tenant = uuid.uuid4().hex
    tokens = {"ann": Caller(tenant, "ann", may), "nobody": Caller(tenant, "", may)}
    app = App(Pads, provide=[Access(rules=[OwnPads, GivePads])], tokens=tokens, config=CONFIG)
    async with serving(app) as (client, _):
        async def ask(path, body=None, who="ann", method="POST"):
            more = {"body": body} if body is not None else {}
            reply = await client.call(method, f"/pads{path}", headers=client.bearer(who), **more)
            return reply.json if reply.status == 200 else reply.status

        async def every():
            return await ask("", method="GET")

        id = await ask("/one/ann/a")
        assert isinstance(id, int)
        assert await ask("/one/bob/b") == 403
        assert await ask("/one/ann/b", who="nobody") == 403
        assert await ask("/many", {"rows": [{"owner_id": "ann", "title": "c"}, {"owner_id": "ann", "title": "d"}]}) is None
        assert await ask("/many", {"rows": [{"owner_id": "ann", "title": "e"}, {"owner_id": "bob", "title": "f"}]}) == 403
        assert await ask("/many", {"rows": []}) is None
        assert await every() == ["ann:a", "ann:c", "ann:d"]
        assert await ask(f"/save/{id}/ann/a2") is None
        assert await ask(f"/save/{id}/bob/a3") == 403
        assert await ask(f"/move/{id}/bob") == 403
        assert await ask(f"/move/{id}/ann") is None
        assert await ask("/lines", {"lines": [{"id": id, "owner_id": "ann"}]}) is None
        assert await ask("/lines", {"lines": [{"id": id, "owner_id": "ann"}, {"id": id + 1, "owner_id": "bob"}]}) == 403
        assert await ask("/both/bob") == 403
        # The remove sees only rows of the caller, so the row of bob would stay.
        assert await ask("/gone/bob") == 403
        assert await ask("/gone/ann") is None
        assert await every() == ["ann:a2", "ann:c", "ann:d"]
        # `after` takes the place of `only` for what is written.
        assert await ask(f"/give/{id}/bob/secret") == 403
        assert await ask(f"/give/{id}/bob/open") is None
        assert await ask(f"/give/{id}/ann/back") == 404
        # A hidden row answers as one that is not there, else its number could be found out.
        for owner in ("ann", "bob"):
            assert await ask(f"/move/{id}/{owner}") is None
            assert await ask(f"/move/999999999/{owner}") is None
        for number in (id, 999999999):
            assert await ask("/lines", {"lines": [{"id": number, "owner_id": "ann"}]}) == 404
        assert await every() == ["bob:open", "ann:c", "ann:d"]


def test_after_needs_only_beside_it():
    with pytest.raises(StartupError, match="needs a method only"):
        @rule(PadCan.OWN)
        class Lonely:
            def after(self, task: Task, user: Caller) -> bool:
                return task.owner_id == user.user_id

            def allow(self, user: Caller) -> bool:
                return True
