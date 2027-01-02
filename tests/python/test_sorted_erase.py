"""`erase="blank"` empties the hidden column of a `Sorted()` text with the text:
the sort key is nearly the text itself.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built."""

import asyncio
import json
import os
import subprocess
import sys
import uuid
from typing import Annotated

import pytest

from vector2 import App, Caller, Inject, _loop, command, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Person, Personal, Sorted, add, db, key  # noqa: E402

# `userdata` adds its start to a list of the process; only this file keeps it.
_before = list(_loop.on_open)
from vector2.userdata import Userdata, _databases  # noqa: E402

for _hook in [hook for hook in _loop.on_open if hook not in _before]:
    _loop.on_open.remove(_hook)

# In a process of its own: two copies of SQLite in one process break the locks of each other.
_RUN = """
import json, sqlite3, sys
db = sqlite3.connect(sys.argv[1], timeout=30)
with db:
    print(json.dumps(db.execute(sys.argv[2]).fetchall()))
"""


class Member(Model, tenant=True, table="se_member"):
    id: uuid.UUID = key()
    tenant_id: str
    user_id: Annotated[str | None, Person(erase="blank")] = None
    nickname: Annotated[str | None, Personal(), Sorted()] = None


@unit(path="/members")
class Members:
    @db
    def put(self, user: str, nickname: str) -> uuid.UUID:
        return add(Member(user_id=user, nickname=nickname)).id

    @command(path="/add/{user}/{nickname}", allow="open")
    async def make(self, user: str, nickname: str) -> uuid.UUID:
        return await self.put(user, nickname)


@unit(path="/person")
class Me:
    @command(path="/erase/{user}")
    async def erase(self, user: str, data: Inject[Userdata]) -> str:
        plan = await data.plan(user)
        return await data.erase(user, plan.digest)


class _Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


async def test_an_erase_empties_the_sort_key_too(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(_loop, "on_open", [*_loop.on_open, _databases])
    file = (tmp_path / "erase_test.db").as_posix()
    config = (f'[server]\nhttp_tcp = true\n[db]\nkind = "sqlite"\nname = "{file}"\n'
              f'[modules]\nuse = ["db", "sqlite", "jobs", "userdata"]\n[jobs]\npoll = "100ms"\n')

    def app():
        return App(Members, Me, config=config, tokens={"ana": Caller("one", "ana", ("userdata:others", "open"))})

    def rows():
        done = subprocess.run([sys.executable, "-c", _RUN, file, "select user_id, nickname, nickname_sorted1 from se_member"],
                              capture_output=True, text=True, check=True)
        return json.loads(done.stdout)

    await _loop._command(app(), _Migrate(), str(tmp_path), "dev")
    async with serving(app()) as (client, _):
        headers = client.bearer("ana")
        for user, nickname in (("cat", "Kitty"), ("dog", "Rex")):
            reply = await client.call("POST", f"/members/add/{user}/{nickname}", headers=headers)
            assert reply.status == 200, reply.text
        assert all(row[2] for row in rows()), rows()
        started = await client.call("POST", "/person/erase/cat", headers=headers)
        assert started.status == 200, started.text
        async with asyncio.timeout(60):
            while any(row[1] == "Kitty" for row in rows()):
                await asyncio.sleep(0.05)
    kept, erased = sorted(rows(), key=lambda row: row[1] is None)
    assert erased == [None, None, None] and kept[1] == "Rex" and kept[2], rows()
