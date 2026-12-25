"""`UserData`: export and erase what belongs to one person, in the caller's tenant."""

import json
from collections.abc import AsyncIterator, Callable
from dataclasses import dataclass
from typing import Any

from vector2 import _native
from vector2.authz.roles import Can
from vector2.core.errors import Forbidden, Invalid
from vector2.core.reply import Reply
from vector2.data import batch
from vector2.data.db import Db
from vector2.data.model import meta_of
from vector2.data.soft import purge, with_deleted
from vector2.userdata.plan import Table
from vector2.userdata.rows import rows_of


class UserDataCan(Can):
    """What the calls of `UserData` need. Both ask the database about the caller."""

    EXPORT = Can("userdata:export", fresh=True)
    ERASE = Can("userdata:erase", fresh=True)


@dataclass(frozen=True, slots=True)
class TableCount:
    table: str
    deleted: int = 0
    blanked: int = 0
    # Rows of the person that stay.
    kept: int = 0


@dataclass(frozen=True, slots=True)
class ErasedReport:
    user_id: str
    dry_run: bool
    tables: list[TableCount]


class UserData:
    """Inject it with `data: UserData`. The models say what is personal; see `PersonalKey`."""

    def __init__(self, db: Callable[[], Db], tables: tuple[Table, ...], access: Callable[[], Any]):
        self._db, self._tables, self._access = db, tables, access

    async def export(self, user_id: str) -> Reply:
        """All rows of the person as a streamed JSON download:
        `{"user_id": ..., "tables": [{"table": "orders", "rows": [...]}]}`."""
        await self._allow(UserDataCan.EXPORT, user_id)
        headers = (("content-type", "application/json"), ("cache-control", "no-store"),
                   ("content-disposition", 'attachment; filename="user-data.json"'))
        return Reply(200, headers, self._json(user_id, batch.later()))

    async def erase(self, user_id: str, *, dry_run: bool = False) -> ErasedReport:
        """Deletes or blanks the person's rows, as the models say, all or nothing.
        `dry_run=True` only counts them."""
        await self._allow(UserDataCan.ERASE, user_id)
        db = self._db()
        async with db.transaction():
            found: dict[type, list] = {}
            mine = []
            # All rows first: after a delete, a child could not be found through its parent.
            for table in self._tables:
                rows = [row async for part in rows_of(db, table, user_id, found) for row in part]
                mine.append((table, rows))
            if not dry_run:
                for table, rows in reversed(mine):
                    await _erase(db, table, rows)
        return ErasedReport(user_id, dry_run, [_count(table, len(rows)) for table, rows in mine])

    async def _allow(self, needed: Can, user_id: str) -> None:
        request = batch.request()
        caller = None if request is None or request.public else request.caller
        if caller is None or not caller.tenant:
            raise Forbidden(f"a caller with {str(needed)!r} is needed")
        access = self._access()
        stored = None if access is None else access._stored
        have = caller.permissions if stored is None else await stored._now(caller)
        if needed not in have:
            raise Forbidden("request the permission required for this operation")
        if not isinstance(user_id, str) or not 0 < len(user_id) <= 256:
            raise Invalid("a user id is a text of up to 256 characters")

    async def _json(self, user_id: str, resume: Any) -> AsyncIterator[bytes]:
        yield f'{{"user_id":{json.dumps(user_id)},"tables":['.encode()
        found: dict[type, list] = {}
        for at, table in enumerate(self._tables):
            name = json.dumps(meta_of(table.model).table)
            yield f'{"," if at else ""}{{"table":{name},"rows":['.encode()
            parts = rows_of(self._db(), table, user_id, found)
            comma = b""
            while True:
                with resume():
                    part = await anext(parts, None)
                if part is None:
                    break
                yield comma + b",".join(bytes(_native.encode(row)) for row in part)
                comma = b","
            yield b"]}"
        yield b"]}"


async def _erase(db: Db, table: Table, rows: list[Any]) -> None:
    if table.erase == "delete":
        for row in rows:
            await purge(db, row)
    elif table.erase == "blank":
        with with_deleted():
            for row in rows:
                await db.update(row, **dict(table.blanks))


def _count(table: Table, rows: int) -> TableCount:
    what = {"delete": "deleted", "blank": "blanked", "keep": "kept"}[table.erase]
    return TableCount(meta_of(table.model).table, **{what: rows})
