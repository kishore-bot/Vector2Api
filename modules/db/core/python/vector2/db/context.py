"""What a `@db` call joins: the tenant of the request and, for a `@command`, the
transaction of each database it writes to (stage3.md, corrections 4 and 5).

The engine enters `around(tenant, writes, rights)` around each handler that reaches
a module (its unit, or a service or repo behind it). Its first `@db` call of a database begins a transaction; later calls of
that database join it (one lock). A normal end commits, an error or a cancellation
rolls back, and a failed `@db` call makes the commit a fault. After the end the
scope is closed, so a task that the handler left behind gets a clear error.

`rights` are the rule sets of `only` and the caller (`vector2._rights`). A call
outside every scope, such as a provider of a command, reads the same from there.

A call of another feature enters `around` again, inside the caller's. It has its own
transaction, and its scope knows the caller's scope as its parent: a database with
one writer (SQLite) refuses a second transaction while the parent holds one, which
would else wait for ever. Inside a query a command is refused."""

from __future__ import annotations

import asyncio
import dataclasses
import inspect
import logging
from contextvars import ContextVar, Token
from typing import Any

from vector2._rights import Rights
from vector2.errors import VectorError

# Lazy: the engine module is loaded on the first call, not at import (PEP 810, Python 3.15).
lazy from vector2 import _engine

log = logging.getLogger("vector2.db")
SECOND_WRITER = (
    "this database has one writer, and the caller of this feature holds its write transaction: "
    "call the other feature before your first write, or send a durable event"
)
ONE_DATABASE = (
    "a command with once=True stores its key in one database, in its one transaction, and this call uses "
    "another: keep the writes of the command in that database"
)
ONCE_ALONE = (
    "a command with once=True called a @command of another feature, which commits on its own and would run "
    "again after a failure here: keep its writes in this command, or send a durable event"
)
QUERY_COMMANDS = (
    "a @query called a @command of another feature. A query only reads: "
    "make the route a @command, or call a @query of the feature"
)
AFTER_END = (
    "this @db call runs after its request has ended: a task that a handler left behind cannot use the database"
)

tenant: ContextVar[str | None] = ContextVar("vector2_db_tenant", default=None)
current: ContextVar[Scope | None] = ContextVar("vector2_db_scope", default=None)
NO_RIGHTS = (
    "this app has rules with only, and this @db call does not know for whom it runs. It comes from a task that "
    "outlived its request or its start hook, or from code that no request, work or hook runs: await the call "
    "inside one of them"
)
# A list, so that `require` changes it without `global`.
_required = [False]


def require(needed: bool) -> None:
    """Set when rule sets are loaded (`rules.use`)."""
    _required[0] = needed


def required() -> bool:
    return _required[0]


def sent(held: Rights | None) -> tuple[Any, ...]:
    """The end of the items of `db.run/1` for a call with these rights. NULL, which
    means no rule, goes out only where none can count. A call that has no caller
    leaves the item out: the database then refuses a ruled plan, and only that.
    Rights with sets are always sent, whatever another app of the process loaded."""
    if held is None:
        if _required[0]:
            raise VectorError(NO_RIGHTS)
        return (None,)
    if held.refuse is not None:
        return ()
    if not held.sets and not _required[0]:
        return (None,)
    return ((held.sets, held.user, held.permissions),)


async def ask(service: str, args: tuple[Any, ...], entry: str, returns: Any = None) -> Any:
    """Calls a service and waits for its answer (the engine may answer at once or later)."""
    reply = _engine.module_ask(service, args, returns, entry)
    if inspect.isawaitable(reply):
        reply = await reply
    return reply


async def _begin(service: str, arguments: tuple[Any, ...], entry: str) -> int | None:
    """The number of a new transaction, or None when the database has one writer and
    a caller holds its transaction. When the handler is cancelled while it waits,
    the number may still come: then the transaction is ended, not forgotten. With
    `lock=` that is at the turn of the one who left, before anything is sent."""
    reply = asyncio.ensure_future(ask(service, arguments, entry))
    try:
        return await asyncio.shield(reply)
    except asyncio.CancelledError:
        _told.add(reply)

        def end(done: asyncio.Future[Any]) -> None:
            _told.discard(done)
            if not done.cancelled() and done.exception() is None and done.result() is not None:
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

    # True: a command, in one transaction. False: a query, which only reads.
    # None: a stream, where each call stands alone and may write.
    writes: bool | None
    parent: Scope | None = None
    rights: Rights | None = None
    lock: asyncio.Lock = dataclasses.field(default_factory=asyncio.Lock)
    open: bool = True
    failed: bool = False
    transactions: dict[str, int] = dataclasses.field(default_factory=dict)
    unproven: set[str] = dataclasses.field(default_factory=set)
    # The database that holds the claim of a command with once=True.
    once: str | None = None
    # The name of `lock=` of the command that runs here.
    lock_name: str | None = None

    async def begin(self, entry: str) -> int:
        """The transaction of `entry` for a module that stores a row. The caller holds `lock`."""
        if self.once is not None and entry != self.once:
            raise VectorError(ONE_DATABASE)
        if entry not in self.transactions:
            above = self._held_above(entry)
            if self.lock_name is None:
                arguments = (entry, True) if above is None else (entry, True, above)
                transaction = await _begin("db.begin/1", arguments, entry)
            else:
                arguments = (entry, above, self.lock_name, tenant.get())
                transaction = await _begin("db.begin_locked/1", arguments, entry)
            if transaction is None:
                raise VectorError(SECOND_WRITER)
            if not self.open:
                # The handler ended while this task waited: nobody would end it.
                tell("db.end/1", (transaction, False), entry)
                raise RuntimeError(AFTER_END)
            self.transactions[entry] = transaction
        return self.transactions[entry]

    def _held_above(self, entry: str) -> int | None:
        """The open transaction of `entry` of the nearest caller that has one."""
        scope = self.parent
        while scope is not None:
            if scope.open and entry in scope.transactions:
                return scope.transactions[entry]
            scope = scope.parent
        return None

    async def finish(self, commit: bool, answers: bool = False) -> None:
        """Ends every transaction of the handler. A commit after a failed call is a fault.
        `answers`: the handler raised, and the client hears its error."""
        self.open = False
        # A query or a stream never began a transaction: there is nothing to end or to wait for.
        if not self.writes:
            return
        if not commit:
            if answers and self.lock_name is not None:
                try:
                    async with self.lock:
                        await self._rollback_heard()
                except BaseException:
                    # Cancelled while it waited: the rollback is sent all the same.
                    self._rollback_all()
                    raise
            else:
                self._rollback_all()
            return
        try:
            # A task of the handler may still run a call; its statement ends before the commit.
            async with self.lock:
                if self.failed:
                    if self.lock_name is not None:
                        await self._rollback_heard()
                    raise VectorError("a @db call of this request failed, so its writes cannot be committed")
                for entry, transaction in list(self.transactions.items()):
                    await self._end_heard(entry, transaction, True)
        except BaseException:
            self._rollback_all()
            raise

    def retry(self) -> None:
        """Forgets what failed, so that the handler starts its transaction again.
        Only for the claim of `once`, when nothing else is in it."""
        self._rollback_all()
        self.failed = False

    async def _end_heard(self, entry: str, transaction: int, commit: bool) -> None:
        """Forgets the transaction only when the module has answered, also with an
        error: a cancel may stop the end before the module runs it."""
        try:
            await ask("db.end/1", (transaction, commit), entry)
        except Exception:
            del self.transactions[entry]
            raise
        del self.transactions[entry]

    async def _rollback_heard(self) -> None:
        """For a command with `lock=` that answers an error: the error may rest on a row
        that is not on the disk yet, so the database module answers after the disk."""
        for entry, transaction in list(self.transactions.items()):
            await self._end_heard(entry, transaction, False)

    def _rollback_all(self) -> None:
        for entry, transaction in list(self.transactions.items()):
            self.transactions.pop(entry)
            tell("db.end/1", (transaction, False), entry)


def read_only_chain(scope: Scope | None) -> bool:
    """Replicas are for read-only requests, including all enclosing handlers."""
    if scope is None:
        return False
    while scope is not None:
        if not scope.open or scope.writes is not False or scope.transactions:
            return False
        scope = scope.parent
    return True


async def transaction(entry: str = "") -> int | None:
    """The open transaction of this handler on a database entry, for a module that
    stores a row with the data of the app (a job, an event, a mail). In a `@command`
    it begins one, as a `@db` call does. None outside a `@command`: the call of the
    module then stands alone. Await the module's call before the next `@db` call of
    the same database: one transaction runs one statement at a time."""
    scope = current.get()
    if scope is None or not scope.writes:
        return None
    if not scope.open:
        raise RuntimeError(AFTER_END)
    async with scope.lock:
        # The handler may have ended while this task waited for the lock.
        if not scope.open:
            raise RuntimeError(AFTER_END)
        try:
            return await scope.begin(entry)
        except BaseException:
            scope.failed = True
            raise


class around:
    """The scope of one handler. A class: a generator for each request costs more."""

    __slots__ = ("_rights", "_scope", "_scope_token", "_tenant", "_tenant_token", "_writes")

    def __init__(self, tenant_value: str | None, writes: bool | None, rights: Rights | None) -> None:
        self._tenant, self._writes, self._rights = tenant_value, writes, rights

    async def __aenter__(self) -> None:
        parent = current.get()
        # Refused before the call begins. Without this the command would write and commit
        # in a transaction of its own, although the caller only reads.
        if self._writes is not False and parent is not None and parent.writes is False:
            raise VectorError(QUERY_COMMANDS)
        if self._writes is not False and parent is not None and parent.once is not None:
            raise VectorError(ONCE_ALONE)
        self._scope = Scope(writes=self._writes, parent=parent, rights=self._rights)
        self._tenant_token = tenant.set(self._tenant)
        self._scope_token = current.set(self._scope)

    async def __aexit__(self, kind: type[BaseException] | None, error: BaseException | None, trace: object) -> None:
        try:
            # A client that left hears nothing: CancelledError is no Exception.
            await self._scope.finish(commit=kind is None, answers=kind is not None and issubclass(kind, Exception))
        finally:
            current.reset(self._scope_token)
            tenant.reset(self._tenant_token)
