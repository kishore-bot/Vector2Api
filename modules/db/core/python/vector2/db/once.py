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
import random
from collections.abc import Awaitable, Callable, Iterable
from datetime import datetime, timedelta
from typing import Annotated, Any

from vector2.clock import Clock
from vector2.db import context
from vector2.db.decorator import db
from vector2.db.load import databases
from vector2.db.markers import Index, Person, key, now
from vector2.db.model import Model
from vector2.db.words_read import get
from vector2.db.words_write import change, put_new
from vector2.errors import Invalid, KeyReused, StartupError, Unavailable
from vector2.fields import MaxLen

log = logging.getLogger("vector2.db")

TABLE = "vector2_idempotency_keys"
# The most bytes of the column. `[limits] once_answer_bytes` is below it.
_MOST = 8 * 1024 * 1024
# As `SWEEP_PERIOD` of the module, and the wait before the first round.
_SWEEP_SECONDS = 600.0
_FIRST_SWEEP = 60.0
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

    return IdempotencyRows


# The database of each command with once=True, by the number of its route.
_entries: dict[int, str] = {}
# `[limits] once_hours`, and the task of the sweep while an app is served.
_hours = [24]
_sweeper: list[asyncio.Task[None]] = []


def prepare(commands: Iterable[tuple[int, str, tuple[type, ...]]], hours: int = 24) -> None:
    """Finds the one database of each command, before the plans are loaded.
    `commands`: `(route, name, classes that the command reaches)`."""
    _entries.clear()
    _hours[0] = hours
    for number, name, classes in commands:
        entries = databases(classes)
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


async def claim(once: tuple[Any, ...]) -> tuple[bytes | None, Keep, str]:
    """Claims the key inside the running command. Gives the stored answer, when the
    command has run before, else None, the way to store the answer and the
    database entry."""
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

    if row.token == token:
        return None, keep, entry
    if row.made < Clock().now() - timedelta(hours=hours):
        await rows.renew(row_id, digest, token)
        return None, keep, entry
    if row.digest != digest:
        raise KeyReused("this Idempotency-Key was used for another request. Send a new key for a new request")
    return row.answer, keep, entry


def start_sweeping() -> None:
    """At every start of a served app: the old rows of every tenant are removed now
    and then. The database lets one worker do it in each period."""
    stop_sweeping()
    if _entries:
        _sweeper.append(asyncio.get_running_loop().create_task(_sweep_for_ever()))


def stop_sweeping() -> None:
    while _sweeper:
        _sweeper.pop().cancel()


async def _sweep_for_ever() -> None:
    # Not at once, and not in every worker at the same moment.
    await asyncio.sleep(random.uniform(_FIRST_SWEEP, 2 * _FIRST_SWEEP))
    while True:
        await sweep()
        await asyncio.sleep(_SWEEP_SECONDS)


async def sweep() -> None:
    """One round over every database that holds keys."""
    for entry in dict.fromkeys(_entries.values()):
        try:
            await context.ask("db.command/1", (entry, "", ("sweep-once", str(_hours[0])), ""), entry)
        except Exception:
            log.warning("old idempotency keys could not be removed; the next round tries again", exc_info=True)
