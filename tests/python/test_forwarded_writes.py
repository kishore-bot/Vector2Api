"""A command that only hands on to one `@db` function runs without Python. Each one
has a twin that Python must run. Both are sent the same requests, each against a
fresh database: status, headers, body, rows and audit log have to be equal.

Needs PostgreSQL: VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG."""

import asyncio
import datetime
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from typing import Annotated, Protocol

import pytest

from vector2 import App, Caller, _loop, command, contract, query, repo, service, unit

SHARED = os.environ.get("VECTOR2_TEST_DB")
if not SHARED:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)

from vector2.db import Model, Ref, Unique, add, cached, call, change, check, db, get, key, remove  # noqa: E402
from vector2.errors import Conflict, Invalid  # noqa: E402

OWN = "v2_forwarded_writes_test"
ADDRESS = re.sub(r"dbname=\S+", f"dbname={OWN}", SHARED)
LINES = re.sub(r'(?m)^name = "[^"]*"', f'name = "{OWN}"', os.environ["VECTOR2_TEST_DB_CONFIG"])
CONFIG = f"""[server]
http_tcp = true
[modules]
use = ["postgres"]
[db]
{LINES}
"""
TOKENS = {
    "ann": Caller("one", "ann", ("tasks:write",)),
    "bob": Caller("two", "bob", ("tasks:write",)),
    "cat": Caller("one", "cat"),
    "nobody": Caller("one", "", ("tasks:write",)),
}


class Project(Model, tenant=True, table="fw_project"):
    id: int = key()
    tenant_id: str
    archived: bool = False


class Task(Model, tenant=True, audit=True, table="fw_task"):
    id: int = key()
    tenant_id: str
    project: Annotated[int, Ref(Project)]
    title: Annotated[str, Unique()]
    owner: str
    status: str = "open"
    version: int = 1
    due_on: datetime.date | None = None


@dataclass
class When:
    repeat: str
    due_on: datetime.date | None = None


@dataclass
class Who:
    user_id: str


@repo
class Tasks:
    @db
    def new(self, project: int, title: str, owner: str) -> Task:
        return add(Task(project=project, title=title, owner=owner))

    @db
    def finish(self, id: int, version: int) -> Task:
        row = get(Task, id, lock=True)
        check(row.version == version, Conflict("the task has changed"))
        check(row.status != "done", Conflict("the task is done"))
        parent = get(Project, row.project)
        check(parent.archived == False, Conflict("the project is archived"))  # noqa: E712
        change(Task, where=[Task.id == id], status="done", version=version + 1)
        return get(Task, id)

    @db
    def schedule(self, id: int, repeat: str, due_on: datetime.date | None) -> None:
        check((repeat == "none") | (due_on != None), Invalid("a repeating task needs due_on"))  # noqa: E711
        change(Task, where=[Task.id == id], due_on=due_on)

    @db
    def when(self, id: int, when: When) -> None:
        check((when.repeat == "none") | (when.due_on != None), Invalid("a repeating task needs due_on"))  # noqa: E711
        change(Task, where=[Task.id == id], due_on=when.due_on)

    @db
    def drop(self, id: int) -> None:
        remove(Task, where=[Task.id == id])

    @cached(seconds=60)
    @db
    def one(self, id: int) -> Task:
        return get(Task, id)


@service
class Middle:
    tasks: Tasks

    async def new(self, project: int, title: str, caller: Caller) -> Task:
        return await self.tasks.new(project, title, caller.user_id)


@contract
class Reading(Protocol):
    @query
    async def drop(self, id: int) -> None: ...


@service
class ReadingService(Reading):
    tasks: Tasks

    async def drop(self, id: int) -> None:
        return await self.tasks.drop(id)


@unit(path="/f")
class Forwarded:
    tasks: Tasks
    middle: Middle
    reading: Reading

    @command(path="/new/{project}/{title}", allow="tasks:write")
    async def new(self, project: int, title: str, caller: Caller) -> Task:
        return await self.tasks.new(project, title, caller.user_id)

    @command(path="/layers/{project}/{title}", allow="tasks:write")
    async def layers(self, project: int, title: str, caller: Caller) -> Task:
        return await self.middle.new(project, title, caller)

    @command(path="/finish/{id}/{version}", allow="tasks:write")
    async def finish(self, id: int, version: int) -> Task:
        return await self.tasks.finish(id, version)

    @command(path="/schedule/{id}/{repeat}", allow="tasks:write")
    async def schedule(self, id: int, repeat: str, due_on: datetime.date | None = None) -> None:
        return await self.tasks.schedule(id, repeat, due_on)

    @command(path="/when/{id}", allow="tasks:write")
    async def when(self, id: int, data: When) -> None:
        return await self.tasks.when(id, data)

    @command(path="/drop/{id}", allow="tasks:write")
    async def drop(self, id: int) -> None:
        return await self.tasks.drop(id)

    @query(path="/one/{id}")
    async def one(self, id: int) -> Task:
        return await self.tasks.one(id)

    # Python has to refuse this: a contract's query only reads.
    @command(path="/behind/{id}", allow="tasks:write")
    async def behind(self, id: int) -> None:
        return await self.reading.drop(id)

    # A body may have a `user_id` too: it is not the caller's.
    @command(path="/for/{project}/{title}", allow="tasks:write")
    async def for_another(self, project: int, title: str, data: Who) -> Task:
        return await self.tasks.new(project, title, data.user_id)


@unit(path="/p")
class Python:
    tasks: Tasks

    @command(path="/new/{project}/{title}", allow="tasks:write")
    async def new(self, project: int, title: str, caller: Caller) -> Task:
        made = await self.tasks.new(project, title, caller.user_id)
        return made

    @command(path="/layers/{project}/{title}", allow="tasks:write")
    async def layers(self, project: int, title: str, caller: Caller) -> Task:
        made = await self.tasks.new(project, title, caller.user_id)
        return made

    @command(path="/finish/{id}/{version}", allow="tasks:write")
    async def finish(self, id: int, version: int) -> Task:
        made = await self.tasks.finish(id, version)
        return made

    @command(path="/schedule/{id}/{repeat}", allow="tasks:write")
    async def schedule(self, id: int, repeat: str, due_on: datetime.date | None = None) -> None:
        made = await self.tasks.schedule(id, repeat, due_on)
        return made

    @command(path="/when/{id}", allow="tasks:write")
    async def when(self, id: int, data: When) -> None:
        made = await self.tasks.when(id, data)
        return made

    @command(path="/drop/{id}", allow="tasks:write")
    async def drop(self, id: int) -> None:
        made = await self.tasks.drop(id)
        return made

    @query(path="/one/{id}")
    async def one(self, id: int) -> Task:
        made = await self.tasks.one(id)
        return made


def app():
    return App(Forwarded, Python, tokens=TOKENS, config=CONFIG)


class _Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


def sql(text, address=ADDRESS):
    done = subprocess.run(["psql", address, "-v", "ON_ERROR_STOP=1", "-qtA", "-c", text],
                          check=True, capture_output=True, text=True)
    return done.stdout.strip()


async def fresh(folder):
    folder.mkdir()
    os.chdir(folder)
    sql(f"drop database if exists {OWN} with (force)", SHARED)
    sql(f"create database {OWN}", SHARED)
    await _loop._command(app(), _Migrate(), str(folder), "dev")
    sql("insert into fw_project (tenant_id, archived) values ('one', false), ('one', true), ('two', false)")


@pytest.fixture(autouse=True)
def here(monkeypatch, tmp_path):
    monkeypatch.chdir(tmp_path)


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


# (token, method, path, body)
STEPS = [
    ("ann", "POST", "new/1/a", None), ("ann", "POST", "layers/1/b", None), ("nobody", "POST", "new/1/n", None),
    ("ann", "POST", "new/1/a", None), ("ann", "POST", "new/9/z", None), ("bob", "POST", "new/1/other", None),
    ("cat", "POST", "new/1/c", None), (None, "POST", "new/1/c", None), ("wrong", "POST", "new/1/c", None),
    ("ann", "POST", "new/x/c", None), ("bob", "POST", "new/3/t", None), ("ann", "POST", "new/2/old", None),
    ("ann", "GET", "one/1", None),
    ("bob", "POST", "finish/1/1", None), ("ann", "POST", "finish/1/7", None), ("ann", "POST", "finish/1/1", None),
    ("ann", "GET", "one/1", None),
    ("ann", "POST", "finish/1/2", None), ("ann", "POST", "finish/999/1", None),
    ("ann", "POST", "schedule/2/none", None), ("ann", "POST", "schedule/2/daily", None),
    ("ann", "POST", "schedule/2/daily?due_on=2027-01-02", None),
    ("ann", "POST", "when/2", {"repeat": "daily"}), ("ann", "POST", "when/2", {"repeat": "none"}),
    ("ann", "POST", "when/2", {"repeat": "daily", "due_on": "2027-03-04"}),
    ("ann", "POST", "when/2", {}), ("cat", "POST", "drop/2", None), ("bob", "POST", "drop/2", None),
    ("ann", "POST", "drop/2", None), ("ann", "POST", "drop/2", None),
]


def state():
    rows = sql("select id, tenant_id, project, title, owner, status, version, due_on from fw_task order by id")
    log = sql("select tenant, seq, model, action, key, actor, changes from v2_audit order by tenant, seq")
    return rows, log


async def test_both_ways_answer_the_same_and_store_the_same(serving, ran, tmp_path):
    seen = {}
    for side in ("f", "p"):
        await fresh(tmp_path / side)
        async with serving(app()) as (client, _):
            answers = []
            for token, method, path, body in STEPS:
                ran.clear()
                headers = client.bearer(token) if token else {}
                got = await client.call(method, f"/{side}/{path}", body, headers)
                if side == "f":
                    assert not ran, (path, ran)
                elif got.status == 200:
                    assert len(ran) == 1, path
                names = ("content-type", "www-authenticate", "cache-control", "etag")
                answers.append((path, token, got.status, got.body, [got.headers.get(one) for one in names]))
        seen[side] = (answers, state())
    for one, two in zip(seen["f"][0], seen["p"][0]):
        assert one == two
    assert seen["f"][1] == seen["p"][1]
    statuses = {answer[2] for answer in seen["f"][0]}
    assert {200, 401, 403, 404, 409, 422} <= statuses, statuses
    rows, log = seen["f"][1]
    assert "|ann|" in rows and "|ann|" in log and log, (rows, log)
    # bob is of another tenant: what belongs to the first one does not exist for him. The
    # same answer on both ways would not show a leak on both.
    foreign = {answer[0]: answer[2] for answer in seen["f"][0] if answer[1] == "bob"}
    # A `remove` that matches no row is no error, so the log must say that it was not his.
    assert foreign == {"new/1/other": 404, "new/3/t": 200, "finish/1/1": 404, "drop/2": 200}, foreign
    removed = [line.split("|") for line in log.splitlines() if "|remove|" in line]
    assert [(tenant, actor) for tenant, _, _, _, _, actor, *_ in removed] == [("one", "ann")], log
    tasks = [line.split("|") for line in rows.splitlines()]
    assert {(tenant, project) for _, tenant, project, *_ in tasks} <= {("one", "1"), ("one", "2"), ("two", "3")}, rows


async def test_two_writers_at_once_and_one_wins(serving, ran, tmp_path):
    for side in ("f", "p"):
        await fresh(tmp_path / side)
        async with serving(app()) as (client, _):
            ann = client.bearer("ann")
            for number in range(8):
                await client.call("POST", f"/{side}/new/1/t{number}", None, ann)
            for number in range(1, 9):
                both = await asyncio.gather(*(client.call("POST", f"/{side}/finish/{number}/1", None, ann)
                                              for _ in range(2)))
                codes = sorted(one.status for one in both)
                # Contention: without Python the run starts again and finds the new
                # version. Python's open transaction may answer 503 instead.
                assert codes == [200, 409] or side == "p" and codes == [200, 503], (side, codes)
        assert sql("select count(*), min(version), max(version) from fw_task") == "8|2|2"
        assert sql("select count(*) from v2_audit where action='change'") == "8"


async def test_what_is_not_the_same_stays_in_python(serving, ran, tmp_path):
    await fresh(tmp_path / "run")
    async with serving(app()) as (client, _):
        ann = client.bearer("ann")
        assert (await client.call("POST", "/f/new/1/a", None, ann)).status == 200
        refused = await client.call("POST", "/f/behind/1", None, ann)
        assert (refused.status, len(ran)) == (500, 1), refused.text
        assert sql("select count(*) from fw_task") == "1"
        ran.clear()
        other = await client.call("POST", "/f/for/1/b", {"user_id": "eve"}, ann)
        assert (other.status, other.json["owner"], len(ran)) == (200, "eve", 1), other.text


def test_explain_says_which_command_needs_python(tmp_path):
    source = (
        "from dataclasses import dataclass\n"
        "from vector2 import App, Caller, command, repo, unit\n"
        "from vector2.db import Model, add, db, key\n\n"
        "class Word(Model, table='fw_word'):\n    id: int = key()\n    text: str\n\n"
        "@dataclass\nclass Who:\n    user_id: str\n\n"
        "@repo\nclass Words:\n    @db\n    def new(self, text: str) -> Word:\n        return add(Word(text=text))\n\n"
        "@unit(path='/w')\nclass Show:\n    words: Words\n\n"
        "    @command(path='/a')\n    async def a(self, caller: Caller) -> Word:\n"
        "        return await self.words.new(caller.user_id)\n\n"
        "    @command(path='/b')\n    async def b(self, data: Who) -> Word:\n"
        "        return await self.words.new(data.user_id)\n\n"
        "    @command(path='/c')\n    async def c(self, caller: Caller) -> Word:\n"
        "        return await self.words.new(caller.tenant)\n\n"
        "    @command(path='/d', once=True)\n    async def d(self, text: str) -> Word:\n"
        "        return await self.words.new(text)\n\n"
        "    @command(path='/e')\n    async def e(self, text: str) -> Word:\n"
        "        made = await self.words.new(text)\n        return made\n\n"
        f"app = App(Show, tokens={{'t': Caller('one', 'ann')}}, config={CONFIG!r})\n"
    )
    (tmp_path / "shown.py").write_text(source, encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", "shown.py:app"], cwd=tmp_path, capture_output=True, text=True
    )
    lines = {line.split(":")[0].split()[-1]: line for line in done.stdout.splitlines() if "POST /w/" in line}
    assert lines.get("/w/a", "").endswith("without Python"), done.stdout + done.stderr
    for path, why in (("b", "user_id of a Caller"), ("c", "not only"), ("d", "once=True"), ("e", "not only")):
        assert why in lines[f"/w/{path}"], done.stdout
