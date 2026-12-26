"""What a `@db` call joins: the tenant of the request and, for a `@command`, the
transaction of each database it writes to (stage3.md, corrections 4 and 5).

The engine enters `around(tenant, writes)` around each handler of a unit that calls
a module. Its first `@db` call of a database begins a transaction; later calls of
that database join it (one lock). A normal end commits, an error or a cancellation
rolls back, and a failed `@db` call makes the commit a fault. After the end the
scope is closed, so a task that the handler left behind gets a clear error."""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import inspect
import logging
from collections.abc import AsyncIterator
from contextvars import ContextVar
from typing import Any

from vector2.errors import VectorError

# Lazy: the engine module is loaded on the first call, not at import (PEP 810, Python 3.15).
lazy from vector2 import _engine

log = logging.getLogger("vector2.db")
AFTER_END = (
    "this @db call runs after its request has ended: a task that a handler left behind cannot use the database"
)

tenant: ContextVar[str | None] = ContextVar("vector2_db_tenant", default=None)
current: ContextVar[Scope | None] = ContextVar("vector2_db_scope", default=None)


async def ask(service: str, args: tuple[Any, ...], entry: str) -> Any:
    """Calls a service and waits for its answer (the engine may answer at once or later)."""
    reply = _engine.module_ask(service, args, None, entry)
    if inspect.isawaitable(reply):
        reply = await reply
    return reply


async def _begin(entry: str) -> int:
    """The number of a new transaction. When the handler is cancelled while it waits,
    the number may still come: then the transaction is ended, not forgotten."""
    reply = asyncio.ensure_future(ask("db.begin/1", (entry, True), entry))
    try:
        return await asyncio.shield(reply)
    except asyncio.CancelledError:
        _told.add(reply)

        def end(done: asyncio.Future[Any]) -> None:
            _told.discard(done)
            if not done.cancelled() and done.exception() is None:
                tell("db.end/1", (done.result(), False), entry)

        reply.add_done_callback(end)
        raise


def tell(service: str, args: tuple[Any, ...], entry: str) -> None:
    """Starts a service and does not wait. Used for a rollback, which must also work
    while the handler is being cancelled. It never raises: the first error counts."""
    try:
        reply = _engine.module_ask(service, args, None, entry)
    except Exception:
        log.exception("a rollback could not be sent; the database ends the transaction by itself")
        return
    if isinstance(reply, asyncio.Future):
        _told.add(reply)
        reply.add_done_callback(_heard)


# Futures that nobody waits for: kept here, else they could be collected early.
_told: set[asyncio.Future[Any]] = set()


def _heard(reply: asyncio.Future[Any]) -> None:
    _told.discard(reply)
    if not reply.cancelled() and (error := reply.exception()) is not None:
        log.warning("a rollback failed; the database ends the transaction by itself: %s", error)


@dataclasses.dataclass(eq=False, slots=True)
class Scope:
    """The transactions of one handler: one per database, begun by its first call."""

    writes: bool
    lock: asyncio.Lock = dataclasses.field(default_factory=asyncio.Lock)
    open: bool = True
    failed: bool = False
    transactions: dict[str, int] = dataclasses.field(default_factory=dict)

    async def begin(self, entry: str) -> int:
        """The transaction of `entry` for this handler. The caller holds `lock`."""
        if entry not in self.transactions:
            transaction = await _begin(entry)
            if not self.open:
                # The handler ended while this task waited: nobody would end it.
                tell("db.end/1", (transaction, False), entry)
                raise RuntimeError(AFTER_END)
            self.transactions[entry] = transaction
        return self.transactions[entry]

    async def finish(self, commit: bool) -> None:
        """Ends every transaction of the handler. A commit after a failed call is a fault."""
        self.open = False
        if not commit:
            self._rollback_all()
            return
        try:
            # A task of the handler may still run a call; its statement ends before the commit.
            async with self.lock:
                if self.failed:
                    raise VectorError("a @db call of this request failed, so its writes cannot be committed")
                for entry in list(self.transactions):
                    await ask("db.end/1", (self.transactions.pop(entry), True), entry)
        except BaseException:
            self._rollback_all()
            raise

    def _rollback_all(self) -> None:
        for entry, transaction in list(self.transactions.items()):
            self.transactions.pop(entry)
            tell("db.end/1", (transaction, False), entry)


@contextlib.asynccontextmanager
async def around(tenant_value: str | None, writes: bool) -> AsyncIterator[None]:
    scope = Scope(writes=writes)
    tenant_token = tenant.set(tenant_value)
    scope_token = current.set(scope)
    try:
        yield
    except BaseException:
        await scope.finish(commit=False)
        raise
    else:
        await scope.finish(commit=True)
    finally:
        current.reset(scope_token)
        tenant.reset(tenant_token)
