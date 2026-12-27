"""The row rule `only` through every way into an app: two users of one tenant see
their own rows, and only there where `allow=` names the permission.

Needs SQLite: VECTOR2_TEST_ONLY_DB are the `[db]` lines of a database whose tables
are made (`vector2 migrate`). Each test has a tenant of its own."""

import asyncio
import contextlib
import json
import os
import uuid
from dataclasses import dataclass

import pytest

from vector2 import App, Call, Caller, Send, Session, command, event, guard, query, session, state, unit
from vector2.errors import NotFound

DB = os.environ.get("VECTOR2_TEST_ONLY_DB")
if not DB:
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import call, db, find  # noqa: E402
import only_data  # noqa: E402
from only_data import Board, Task, Tasks  # noqa: E402
from vector2.jobs import job  # noqa: E402
from vector2.roles import Access, Can, rule  # noqa: E402

CONFIG = f'[server]\nhttp_tcp = true\n[shape]\nkind = "monolith"\n[modules]\nuse = ["db", "sqlite", "roles", "jobs"]\n[jobs]\npoll = "100ms"\n[db]\n{DB}\n'
SEEN: dict[str, list[str]] = {}


class TaskCan(Can):
    MINE = "tasks:mine"
    ALL = "tasks:all"
    EDIT = "tasks:edit"


@rule(TaskCan.MINE)
class OwnTasks:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id


@rule(TaskCan.EDIT)
class EditTasks:
    """A class may have both: the row that `allow` gets is filtered by `only` first."""

    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id

    def allow(self, user: Caller, task: Task) -> bool:
        return task.title != "locked"


@guard
class HasSome:
    """A guard reads with the rule of the route."""

    tasks: Tasks

    async def allow(self, call: Call) -> bool:
        return await self.tasks.counted() > 0


@unit(path="/guarded", guards=(HasSome,))
class Guarded:
    @query(path="/", allow=TaskCan.MINE)
    async def count(self) -> int:
        return 1


@event
@dataclass
class Changed:
    id: int


@unit(path="/tasks")
class Api:
    tasks: Tasks
    board: Board
    changed: Send[Changed]

    @command(path="/make/{owner}/{title}", allow=TaskCan.ALL)
    async def make(self, owner: str, title: str) -> int:
        return (await self.tasks.create(owner, title)).id

    # Answered without Python: the same rows as through it.
    @db
    @query(path="/direct", allow=TaskCan.MINE)
    def direct(self) -> list[Task]:
        return find(Task, order=Task.id, limit=50)

    # A command answered without Python, and its twin that Python runs.
    @command(path="/renamed/{id}/{title}", allow=TaskCan.MINE)
    async def renamed(self, id: int, title: str) -> None:
        return await self.tasks.rename(id, title)

    @command(path="/python/{id}/{title}", allow=TaskCan.MINE)
    async def renamed_too(self, id: int, title: str) -> None:
        done = await self.tasks.rename(id, title)
        return done

    # A write and an event: more than handing on, so Python.
    @command(path="/told/{id}/{title}", allow=TaskCan.MINE)
    async def told(self, id: int, title: str) -> None:
        await self.tasks.rename(id, title)
        await self.changed(Changed(id))

    @query(path="/mine", allow=TaskCan.MINE)
    async def mine(self) -> list[str]:
        return [task.title for task in await self.tasks.titles()]

    @query(path="/handed", allow=TaskCan.MINE)
    async def handed(self) -> list[Task]:
        return await self.tasks.titles()

    @query(path="/all", allow=TaskCan.ALL)
    async def every(self) -> list[str]:
        return [task.title for task in await self.tasks.titles()]

    @query(path="/numbers", allow=TaskCan.MINE)
    async def numbers(self) -> list[int]:
        owners = await self.tasks.owners()
        rows = await self.tasks.paged()
        return [await self.tasks.counted(), len(owners), len(rows.items)]

    @query(path="/one/{id}", allow=TaskCan.MINE)
    async def one(self, id: int) -> str:
        return (await self.tasks.one(id)).title

    @command(path="/{what}/{id}", allow=TaskCan.MINE)
    async def touch(self, what: str, id: int) -> str:
        if what == "save":
            await self.tasks.rename(id, "saved")
        elif what == "change":
            await self.tasks.rename_all("changed")
        elif what == "remove":
            await self.tasks.drop(id)
        elif what == "note":
            await self.tasks.noted(id, "x")
        return what

    @query(path="/contract", allow=TaskCan.MINE)
    async def through(self) -> list[str]:
        return await self.board.mine()

    @query(path="/shared", allow=TaskCan.MINE, share=True)
    async def shared(self) -> list[str]:
        return [task.title for task in await self.tasks.titles()]

    @command(path="/edit/{task_id}", allow=TaskCan.EDIT)
    async def edit(self, task_id: int, task: str) -> str:
        await self.tasks.rename(task_id, task)
        return task

    @query(path="/public", public=True)
    async def public(self) -> int:
        return await self.tasks.words()

    @job(allow=TaskCan.MINE)
    async def mine_later(self, mark: str) -> None:
        SEEN[mark] = [task.title for task in await self.tasks.titles()]

    @job
    async def own_later(self, mark: str) -> None:
        SEEN[mark] = [task.title for task in await self.tasks.titles()]

    @command(path="/later/{mark}", allow=TaskCan.MINE)
    async def later(self, mark: str) -> str:
        await self.mine_later.later(mark + "-mine")
        await self.own_later.later(mark + "-own")
        return mark

    @state(on=Changed, at_most=0.01)
    async def live(self) -> list[str]:
        return [task.title for task in await self.tasks.titles()]

    @state(on=Changed, at_most=0.01)
    async def lost(self) -> str:
        try:
            return (await self.tasks.word(-1)).text
        except NotFound:
            return "not found"

    @query(path="/lost", allow=TaskCan.MINE)
    async def missing(self) -> str:
        async for value in self.lost.flow():
            return value
        return "nothing"

    @query(path="/state", allow=TaskCan.MINE)
    async def stated(self) -> str:
        try:
            async for _ in self.live.flow():
                return "rows"
        except Exception as error:
            return str(error)
        return "nothing"

    @session(path="/room", allow=TaskCan.MINE)
    async def room(self, session: Session[str, str]) -> None:
        async for _ in session:
            await session.send(json.dumps([task.title for task in await self.tasks.titles()]))


@contextlib.asynccontextmanager
async def shop(serving):
    tenant = uuid.uuid4().hex
    both = (str(TaskCan.MINE), str(TaskCan.ALL), str(TaskCan.EDIT))
    tokens = {name: Caller(tenant, name, both) for name in ("ann", "bob")}
    tokens["none"] = Caller(tenant, "none", both)
    app = App(Api, Guarded, only_data.made, provide=[Access(rules=[OwnTasks, EditTasks])], tokens=tokens, config=CONFIG)
    async with serving(app) as (client, _):
        async def ask(method, path, who="ann"):
            reply = await client.call(method, path, headers=client.bearer(who) if who else {})
            return reply.json if reply.status == 200 else reply.status

        ids = {name: await ask("POST", f"/tasks/make/{name}/of-{name}") for name in ("ann", "bob")}
        yield client, ask, ids


async def test_each_user_reads_their_own_rows(serving):
    async with shop(serving) as (_, ask, ids):
        assert await ask("GET", "/tasks/mine") == ["of-ann"]
        assert await ask("GET", "/tasks/mine", "bob") == ["of-bob"]
        assert await ask("GET", "/tasks/all") == ["of-ann", "of-bob"]
        assert await ask("GET", "/tasks/mine", "none") == []
        assert await ask("GET", "/tasks/numbers") == [1, 1, 1]
        assert await ask("GET", f"/tasks/one/{ids['ann']}") == "of-ann"
        assert await ask("GET", f"/tasks/one/{ids['bob']}") == 404
        assert await ask("GET", "/tasks/mine", None) == 401
        assert await ask("GET", "/tasks/public", None) == 0


async def test_each_write_touches_only_own_rows(serving):
    async with shop(serving) as (_, ask, ids):
        other = ids["bob"]
        assert await ask("POST", f"/tasks/save/{other}") == 404
        assert await ask("POST", f"/tasks/note/{other}") == 404
        await ask("POST", f"/tasks/change/{other}")
        await ask("POST", f"/tasks/remove/{other}")
        assert await ask("GET", "/tasks/all") == ["changed", "of-bob"]
        assert await ask("POST", f"/tasks/note/{ids['ann']}") == "note"
        assert await ask("POST", f"/tasks/edit/{other}?task=mine") == 404
        assert await ask("POST", f"/tasks/edit/{ids['ann']}?task=locked") == "locked"
        assert await ask("POST", f"/tasks/edit/{ids['ann']}?task=again") == 403


async def test_a_forwarded_route_keeps_the_rule(serving, monkeypatch):
    calls = []
    async with shop(serving) as (_, ask, _ids):
        monkeypatch.setattr(call, "run", lambda *args: calls.append(args))
        for who in ("ann", "bob"):
            assert [task["title"] for task in await ask("GET", "/tasks/handed", who)] == [f"of-{who}"]
        assert await ask("GET", "/tasks/handed", "none") == []
    assert calls == []


async def test_a_forwarded_write_keeps_the_rule(serving, monkeypatch):
    calls = []
    run = call.run

    async def counted(*args, **kwargs):
        calls.append(args)
        return await run(*args, **kwargs)

    async with shop(serving) as (_, ask, ids):
        monkeypatch.setattr(call, "run", counted)
        for path, ran in (("renamed", 0), ("python", 1), ("told", 1)):
            calls.clear()
            assert await ask("POST", f"/tasks/{path}/{ids['bob']}/taken") == 404, path
            assert len(calls) == ran, path
            assert await ask("GET", "/tasks/mine", "bob") == ["of-bob"], path
            calls.clear()
            assert await ask("POST", f"/tasks/{path}/{ids['bob']}/{path}", "bob") is None, path
            assert len(calls) == ran, path
            assert await ask("GET", "/tasks/mine", "bob") == [path]
            assert await ask("POST", f"/tasks/{path}/{ids['bob']}/of-bob", "bob") is None


async def test_a_direct_route_answers_as_python_does(serving):
    async with shop(serving) as (_, ask, _ids):
        for who in ("ann", "bob"):
            python = await ask("GET", "/tasks/mine", who)
            direct = await ask("GET", "/tasks/direct", who)
            assert [task["title"] for task in direct] == python


async def test_contracts_guards_and_shared_reads_keep_the_caller(serving):
    async with shop(serving) as (_, ask, _ids):
        assert await ask("GET", "/tasks/contract") == ["of-ann"]
        assert await ask("GET", "/guarded") == 1
        assert await ask("GET", "/guarded", "none") == 403
        answers = await asyncio.gather(*(ask("GET", "/tasks/shared", who) for who in ("ann", "bob") * 8))
        assert answers == [["of-ann"], ["of-bob"]] * 8


async def test_work_with_allow_reads_for_its_user_and_without_for_the_app(serving):
    async with shop(serving) as (_, ask, _ids):
        mark = uuid.uuid4().hex
        assert await ask("POST", f"/tasks/later/{mark}") == mark
        async with asyncio.timeout(10):
            while not {f"{mark}-mine", f"{mark}-own"} <= SEEN.keys():
                await asyncio.sleep(0.05)
        assert SEEN[f"{mark}-mine"] == ["of-ann"]
        assert sorted(SEEN[f"{mark}-own"]) == ["of-ann", "of-bob"]


async def test_a_state_refuses_a_ruled_model_and_names_the_method(serving):
    async with shop(serving) as (_, ask, _ids):
        told = await ask("GET", "/tasks/state")
        assert "@state Api.live" in told and "of-bob" not in told
        # A model without a rule works there, and its own refusals stay what they are.
        assert await ask("GET", "/tasks/lost") == "not found"


async def test_a_session_reads_for_the_one_who_opened_it(serving):
    from test_session import open_socket

    async with shop(serving) as (client, _, _ids):
        async with open_socket(client, "/tasks/room", client.bearer("bob")) as socket:
            socket.send(json.dumps("read"))
            assert json.loads(await asyncio.to_thread(socket.message)) == ["of-bob"]
