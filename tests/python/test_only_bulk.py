"""A `change` of rows that it does not name cannot be asked about afterwards, so it is
refused at the start. A file of its own: an app must have every rule of its files."""

import os

import pytest

from vector2 import App, Caller, command, unit
from vector2.errors import StartupError

DB = os.environ.get("VECTOR2_TEST_ONLY_DB")
if not DB:
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import change, db  # noqa: E402
from only_data import Task  # noqa: E402
from vector2.roles import Access, Can, rule  # noqa: E402

CONFIG = f'[server]\nhttp_tcp = true\n[shape]\nkind = "monolith"\n[modules]\nuse = ["db", "sqlite", "roles"]\n[db]\n{DB}\n'


class BulkCan(Can):
    OWN = "bulk:own"


@rule(BulkCan.OWN)
class OwnBulk:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id


@unit(path="/bulk")
class Bulk:
    @db
    @command(path="/{owner}", allow=BulkCan.OWN)
    def all_to(self, owner: str) -> None:
        change(Task, where=[Task.id > 0], owner_id=owner)


async def test_a_change_of_unnamed_rows_is_refused_at_the_start(serving, caplog):
    app = App(Bulk, provide=[Access(rules=[OwnBulk])], tokens={"ann": Caller("t", "ann", (str(BulkCan.OWN),))}, config=CONFIG)
    with pytest.raises(StartupError, match="Bulk.all_to"):
        async with serving(app):
            pass
    said = caplog.text
    assert "rows that it does not name" in said and "def after" in said, said
