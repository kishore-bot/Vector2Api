"""`@command(once=True)`: a request with an `Idempotency-Key` runs once.

The claim is a row in the database of the command, written by the command's own
transaction, before anything else runs. The key of that row is unique, so a second
request with the same key waits for the first one: it then finds the row (and
answers what is stored in it) or, after a rollback, claims the key itself. The
answer is stored before the commit, so claim, writes and answer are saved
together or not at all. That also covers a client that leaves and a commit whose
answer was lost."""

import asyncio
import functools
import logging
import time
from collections.abc import Awaitable, Callable, Iterable
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from typing import Annotated, Any

from vector2 import _rights
from vector2.db import context, load
from vector2.db.decorator import db
from vector2.db.markers import Index, Person, key, now
from vector2.db.model import Model
from vector2.db.results import Max
from vector2.db.words_read import asc, get, group
from vector2.db.words_write import change, put_new, remove
from vector2.errors import Invalid, KeyReused, StartupError, Unavailable
from vector2.fields import MaxLen

log = logging.getLogger("vector2.db")

TABLE = "vector2_idempotency_keys"
# The most bytes of the column. `[limits] once_answer_bytes` is below it.
_MOST = 8 * 1024 * 1024
# Old rows are removed this often for each tenant, this many at once.
_SWEEP_SECONDS = 60.0
_SWEEP_ROWS = 50
_SWEEP_PARTS = 20
_TENANTS = 4096
_TRIES = 3


class IdempotencyKey(Model, tenant=True, table=TABLE):
    """One key of one caller on one route. `id` is a digest of tenant, user, route
    and key, so no column compares them without case."""

    id: str = key()
    tenant_id: str
    user_id: Annotated[str, Person(erase="delete")]
    route: str
    digest: str
    token: str
    answer: Annotated[bytes, MaxLen(_MOST)]
    made: Annotated[datetime, Index()] = now()


@dataclass(frozen=True, slots=True)
class Old:
    """A row that the sweep removes."""

    id: str
    made: Annotated[datetime, Max(IdempotencyKey.made)]


@functools.cache
def _rows(entry: str) -> type:
    """The `@db` functions of the table in one database."""
    mark = db(entry) if entry else db

    class IdempotencyRows:
        @mark
        def claim(self, id: str, user: str, route: str, digest: str, token: str) -> IdempotencyKey:
            put_new(IdempotencyKey(id=id, user_id=user, route=route, digest=digest, token=token, answer=b""))
            return get(IdempotencyKey, id)

        @mark
        def renew(self, id: str, digest: str, token: str) -> None:
            change(IdempotencyKey, where=[IdempotencyKey.id == id], digest=digest, token=token, answer=b"", made=now())

        @mark
        def keep(self, id: str, answer: Annotated[bytes, MaxLen(_MOST)]) -> None:
            change(IdempotencyKey, where=[IdempotencyKey.id == id], answer=answer)

        @mark
        def old(self, before: datetime) -> list[Old]:
            # The ids only: an answer may be large.
            return group(Old, where=[IdempotencyKey.made < before], order=asc("made"), limit=_SWEEP_ROWS)

        @mark
        def drop(self, ids: list[str], before: datetime) -> None:
            # The age again: a row may have been claimed anew since it was read.
            remove(IdempotencyKey, where=[IdempotencyKey.id.in_(ids), IdempotencyKey.made < before])

    return IdempotencyRows


# The database of each command with once=True, by the number of its route.
_entries: dict[int, str] = {}
# When each (database, tenant) was last swept.
_swept: dict[tuple[str, str | None], float] = {}
_sweeps: set[asyncio.Task[None]] = set()


def prepare(commands: Iterable[tuple[int, str, tuple[type, ...]]]) -> None:
    """Finds the one database of each command, before the plans are loaded.
    `commands`: `(route, name, classes that the command reaches)`."""
    _entries.clear()
    for number, name, classes in commands:
        entries = load.databases(classes)
        if len(entries) != 1:
            found = ", ".join(f"[db.{entry}]" if entry else "[db]" for entry in entries) or "none"
            raise StartupError(
                f"vector2: {name} has once=True, which stores the key in the transaction of the command, so the "
                f"command needs exactly one database. It reaches {found}. Keep its @db functions in one database, "
                "or remove once=True."
            )
        _entries[number] = entries[0]


def classes() -> tuple[type, ...]:
    """The classes whose `@db` functions the start loads for `once`."""
    return tuple(_rows(entry) for entry in dict.fromkeys(_entries.values()))


type Keep = Callable[[bytes], Awaitable[None]]


async def claim(once: tuple[Any, ...]) -> tuple[bytes | None, Keep]:
    """Claims the key inside the running command. Gives the stored answer, when the
    command has run before, else None and the way to store the answer."""
    number, row_id, user, route, digest, token, hours = once
    if not user:
        raise Invalid("an Idempotency-Key needs a caller with a user id, and this caller has none")
    entry = _entries[number]
    rows = _rows(entry)()
    scope = context.current.get()
    scope.once = entry
    for attempt in range(_TRIES):
        try:
            row = await rows.claim(row_id, user, route, digest, token)
            break
        except Unavailable:
            # Nothing but the claim is in the transaction, so it can start again.
            if attempt == _TRIES - 1:
                raise
            scope.retry()
            await asyncio.sleep(0.02 * (attempt + 1))

    async def keep(answer: bytes) -> None:
        await rows.keep(row_id, answer)
        _sweep_later(entry, hours)

    if row.token == token:
        return None, keep
    if row.made < datetime.now(UTC) - timedelta(hours=hours):
        await rows.renew(row_id, digest, token)
        return None, keep
    if row.digest != digest:
        raise KeyReused("this Idempotency-Key was used for another request. Send a new key for a new request")
    return row.answer, keep


def _sweep_later(entry: str, hours: int) -> None:
    """Removes old rows of this tenant now and then, outside the command's transaction."""
    place = (entry, context.tenant.get())
    at = time.monotonic()
    if at - _swept.get(place, -_SWEEP_SECONDS) < _SWEEP_SECONDS:
        return
    if len(_swept) >= _TENANTS:
        _swept.clear()
    _swept[place] = at
    task = asyncio.create_task(_sweep(entry, place[1], hours))
    _sweeps.add(task)
    task.add_done_callback(_sweeps.discard)


async def _sweep(entry: str, tenant: str | None, hours: int) -> None:
    context.current.set(None)
    context.tenant.set(tenant)
    before = datetime.now(UTC) - timedelta(hours=hours)
    rows = _rows(entry)()
    try:
        with _rights.owned():
            for _ in range(_SWEEP_PARTS):
                old = await rows.old(before)
                if old:
                    await rows.drop([row.id for row in old], before)
                if len(old) < _SWEEP_ROWS:
                    return
    except Exception:
        log.warning("old idempotency keys could not be removed; the next sweep tries again", exc_info=True)
