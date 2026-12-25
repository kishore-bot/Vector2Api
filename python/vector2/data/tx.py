"""Transactions.

Every `@command` runs in one transaction. It starts with the first statement,
so a command that never uses the database costs nothing. All tasks of the
command share it, and their statements take turns. A nested
`db.transaction()` is a savepoint: only its part is undone when it fails.
"""

import asyncio
import contextlib
import contextvars
import logging
import random
import time
from collections.abc import AsyncIterator, Callable
from functools import partial
from typing import TYPE_CHECKING, Any, Literal, get_args
from weakref import ref

from vector2 import _native
from vector2.data import batch
from vector2.core.errors import Conflict, DatabaseError
from vector2.core.idempotency import route
from vector2.runtime import pulse

if TYPE_CHECKING:
    from vector2.data.db import Db

log = logging.getLogger("vector2")

Isolation = Literal["read committed", "repeatable read", "serializable"]
ISOLATIONS: tuple[str, ...] = get_args(Isolation)
# How often a command runs again after a deadlock or a serialization failure.
RETRIES = 3
_MAX_CACHE_INVALIDATIONS = 1024


class Contended(Conflict):
    """PostgreSQL stopped a transaction because another one needed the same
    rows at the same time: a deadlock, or a serialization failure. A command
    runs again, up to three times. Then the client sees this."""

    code = "E_CONFLICT"
    sqlstate: str | None = None


class Transaction:
    """One database transaction, shared by all tasks of one command."""

    _cache_staged = False

    def __init__(self, where: str, isolation: Isolation = "read committed", read_only: bool = False):
        self.where = where
        self.isolation = isolation
        self.read_only = read_only
        self.db: Db | None = None
        # The number that the engine gave it, once it has been started.
        self.id: int | None = None
        self.ended = False
        # A statement failed, so PostgreSQL refuses the rest.
        self.failed = False
        # What was called outside the database. Then nothing runs again.
        self.outside: str | None = None
        self.started = 0.0
        self.savepoints = 0
        self.changes: set[str | None] = set()
        # Open savepoints, the innermost last. Only it may run statements.
        self.stack: list[Savepoint] = []
        self._begun: asyncio.Future | None = None
        self._changed: asyncio.Event | None = None

    @property
    def tx(self) -> "Transaction":
        return self

    async def enter(self, handle: "Transaction | Savepoint", db: "Db") -> int:
        """Waits until `handle` may send a statement, and starts the
        transaction first. Returns its number."""
        if self.db is None:
            self.db = db
        elif self.db is not db:
            raise TypeError(f"{self.where}: one transaction cannot use two databases")
        # Nothing waits between the last check and the return, so a caller
        # that opens a savepoint next has the turn when it does.
        while True:
            self._check(handle)
            if not (self.stack[-1:] == [handle] or (not self.stack and handle is self)):
                if self._changed is None:
                    self._changed = asyncio.Event()
                await self._changed.wait()
                continue
            if self._begun is None:
                future = asyncio.get_running_loop().create_future()
                limit = db.transaction_timeout
                self.id = db._native.begin(self.isolation, self.read_only, limit, future)
                self.started = time.monotonic()
                self._begun = future
            if not self._begun.done():
                await asyncio.shield(self._begun)
                continue
            # A begin that failed fails every statement in the same way.
            self._begun.result()
            assert self.id is not None
            return self.id

    def starts_here(self, handle: "Transaction | Savepoint", db: "Db") -> bool:
        """Whether the next statement of `handle` is the first one."""
        if self._begun is not None or handle is not self:
            return False
        self._check(handle)
        if self.db is None:
            self.db = db
        elif self.db is not db:
            raise TypeError(f"{self.where}: one transaction cannot use two databases")
        return True

    def start_with(self, sql: str, values: list[Any], reader: Any, future: asyncio.Future) -> int:
        """Starts the transaction together with its first statement, in one
        round trip. Only for a SELECT that the ORM wrote: when the start fails,
        the statement runs alone, and that must change nothing. Returns its ticket."""
        assert self.db is not None
        begun = asyncio.get_running_loop().create_future()
        self.id, ticket = self.db._native.begin_and_read(
            self.isolation, self.read_only, self.db.transaction_timeout, begun, sql, values, future, reader
        )
        self.started = time.monotonic()
        self._begun = begun
        return ticket

    def give_up(self) -> None:
        """A statement was cancelled, maybe the one that starts the transaction."""
        self.failed = True
        if self._begun is not None and not self._begun.done():
            assert self.db is not None and self.id is not None
            self.db._native.cancel(self.id)
            # `finish` ends it, when it did start.
            self._begun.set_result(None)

    def _check(self, handle: "Transaction | Savepoint") -> None:
        if self.ended:
            raise DatabaseError(
                f"the transaction of {self.where} has ended. A task that outlives its command "
                "cannot use it"
            )
        if isinstance(handle, Savepoint) and handle.closed:
            raise DatabaseError(
                "this savepoint has ended. A task that outlives `async with db.transaction()` "
                "cannot use it"
            )
        if self.failed:
            raise DatabaseError(
                "an earlier statement of this transaction failed, so the database refuses the "
                "rest. Put a statement that may fail in `async with db.transaction():`, which "
                "undoes only that part",
                "25P02",
            )

    def changed(self) -> None:
        if self._changed is not None:
            self._changed.set()
            self._changed = None

    async def commit(self) -> None:
        """Before the answer goes out. A failure here is the answer."""
        if self._begun is None:
            if self.failed:
                self._check(self)
            self.ended = True
            if self._cache_staged:
                self._invalidate_cache()
            return
        await asyncio.shield(self._begun)
        self._check(self)
        self.ended = True
        await self._finish(commit=True)
        if self.changes or self._cache_staged:
            self._invalidate_cache()

    def _invalidate_cache(self) -> None:
        by_cache = self.__dict__.get("_cache_invalidations", {})
        if self.changes and self.db is not None and self.db._cache is not None:
            cache = self.db._cache
            if cache in by_cache:
                cache.invalidate(self.changes | by_cache[cache])
            else:
                cache.invalidate(self.changes)
        for cache, tags in by_cache.items():
            if not self.changes or self.db is None or cache is not self.db._cache:
                cache.invalidate(tags)

    async def rollback(self, *, wait: bool = True) -> None:
        """Undoes everything. Without `wait` it happens in the background, as
        after a cancel."""
        if self.ended:
            return
        self.ended = True
        self.changed()
        if self._begun is None:
            return
        if not self._begun.done():
            # Rolled back as soon as it has started.
            self._begun.add_done_callback(lambda _: self._finish_later())
            return
        if self._begun.exception() is not None:
            return
        if wait:
            with contextlib.suppress(Exception):
                await self._finish(commit=False)
        else:
            self._finish_later()

    async def _finish(self, *, commit: bool) -> None:
        assert self.db is not None and self.id is not None
        future = asyncio.get_running_loop().create_future()
        self.db._native.finish(self.id, commit, future)
        try:
            if commit and (self.changes or self._cache_staged):
                try:
                    await asyncio.shield(future)
                except asyncio.CancelledError:
                    self._invalidate_cache()
                    # Cancellation of the command does not cancel an issued COMMIT.
                    # Invalidate again when the native operation actually completes.
                    future.add_done_callback(self._invalidate_after_cancel, context=contextvars.Context())
                    raise
                except Exception as error:
                    if not _known_rollback(error):
                        self._invalidate_cache()
                    raise
            else:
                await future
        finally:
            self._warn_if_long()

    def _invalidate_after_cancel(self, future) -> None:
        if not future.cancelled():
            error = future.exception()
            if error is not None and _known_rollback(error):
                return
        self._invalidate_cache()

    def _finish_later(self) -> None:
        assert self.db is not None and self.id is not None
        if self._begun is not None and self._begun.exception() is None:
            future = asyncio.get_running_loop().create_future()
            # Read, so that asyncio does not report it as never retrieved.
            future.add_done_callback(lambda f: f.exception())
            self.db._native.finish(self.id, False, future)
        self._warn_if_long()

    def _warn_if_long(self) -> None:
        if self.db is None:
            return
        took = time.monotonic() - self.started
        if took > self.db.long_transaction:
            log.warning(
                "%s: the transaction took %.2f s. It held its locks that long", self.where, took
            )


class Savepoint:
    """A part of a transaction that can be undone alone."""

    def __init__(self, tx: Transaction, number: int):
        self.tx = tx
        self.number = number
        self.changes: set[str | None] = set()
        self.closed = False


_current: contextvars.ContextVar[Transaction | Savepoint | None] = contextvars.ContextVar(
    "vector2_transaction", default=None
)


def current() -> Transaction | Savepoint | None:
    return _current.get()


@contextlib.contextmanager
def apart():
    """Database steps in this block run in their own transactions, not in the
    command's. Use it for a record that must stay even when the command fails,
    such as a payment claim."""
    token = _current.set(None)
    try:
        yield
    finally:
        _current.reset(token)


def _known_rollback(error: Exception) -> bool:
    if isinstance(error, Conflict):
        return True
    return (isinstance(error, DatabaseError) and error.code is not None
            and not error.code.startswith("08") and error.code != "40003")


def _merge_cache_invalidations(handle: Transaction | Savepoint, cache, tags: set) -> None:
    pending = handle.__dict__.setdefault("_cache_invalidations", {}).setdefault(cache, set())
    if None in pending:
        return
    pending.update(tags)
    if None in pending or len(pending) > _MAX_CACHE_INVALIDATIONS:
        pending.clear()
        pending.add(None)


def stage_cache_invalidation(cache, tags: set) -> None:
    """Queue cache invalidations on the current commit or dispatch immediately."""
    handle = current()
    if handle is None:
        cache.invalidate(tags)
        return
    handle.tx._check(handle)
    handle.tx._cache_staged = True
    _merge_cache_invalidations(handle, cache, tags)


def _notify_committed(callback: Callable[[], None]) -> None:
    try:
        callback()
    except Exception:
        log.warning("A post-commit notification failed")


async def _commit_and_notify(transaction_ref) -> None:
    tx = transaction_ref()
    assert tx is not None
    await Transaction.commit(tx)
    for callback in tx.__dict__.pop("_commit_callbacks", ()):
        _notify_committed(callback)


def register_after_commit(callback: Callable[[], None]) -> None:
    """Register a bounded best-effort notification on the current transaction."""
    handle = current()
    if handle is None:
        _notify_committed(callback)
        return
    tx = handle.tx
    tx._check(handle)
    count = getattr(tx, "_commit_callback_count", 0)
    if count < 1024:
        if count == 0:
            # Only a transaction with observers pays to deliver notifications.
            tx.commit = partial(_commit_and_notify, ref(tx))  # type: ignore[method-assign]
        tx._commit_callback_count = count + 1
        handle.__dict__.setdefault("_commit_callbacks", []).append(callback)


@contextlib.asynccontextmanager
async def transaction(
    db: "Db", isolation: Isolation | None, read_only: bool
) -> AsyncIterator[None]:
    """`db.transaction()`: a savepoint inside a transaction, else a transaction."""
    handle = _current.get()
    if handle is None:
        tx = Transaction("db.transaction()", isolation or "read committed", read_only)
        token = _current.set(tx)
        try:
            yield
            await tx.commit()
        except BaseException as e:
            # Also when the commit fails: it must never stay open.
            await tx.rollback(wait=not isinstance(e, asyncio.CancelledError))
            raise
        finally:
            batch.clear()
            _current.reset(token)
        return
    if isolation is not None or read_only:
        raise TypeError("a savepoint has the isolation of its transaction. Leave the arguments out")
    tx = handle.tx
    point = await _savepoint(tx, handle, db)
    token = _current.set(point)
    try:
        yield
    except BaseException as e:
        batch.clear()
        if isinstance(e, asyncio.CancelledError) or tx.ended:
            tx.failed = True
            raise
        # Undoes this part only. The transaction can go on.
        tx.failed = False
        try:
            await _step(tx, point, db, "rollback")
            await _step(tx, point, db, "release")
        except BaseException:
            tx.failed = True
            raise
        raise
    else:
        await _step(tx, point, db, "release")
        handle.changes.update(point.changes)
        if tx._cache_staged:
            for cache, tags in point.__dict__.pop("_cache_invalidations", {}).items():
                _merge_cache_invalidations(handle, cache, tags)
        if callbacks := point.__dict__.pop("_commit_callbacks", ()):
            handle.__dict__.setdefault("_commit_callbacks", []).extend(callbacks)
    finally:
        if callbacks := point.__dict__.pop("_commit_callbacks", ()):
            tx._commit_callback_count -= len(callbacks)
        _current.reset(token)
        point.closed = True
        tx.stack.remove(point)
        tx.changed()


async def _savepoint(tx: Transaction, handle: Transaction | Savepoint, db: "Db") -> Savepoint:
    tx_id = await tx.enter(handle, db)
    # Never used twice in one transaction, so no release can hit another.
    tx.savepoints += 1
    point = Savepoint(tx, tx.savepoints)
    # On the stack before anything waits: from now on the others wait.
    tx.stack.append(point)
    try:
        await _control(db, tx, lambda f: db._native.savepoint(tx_id, point.number, "make", f))
    except BaseException:
        point.closed = True
        tx.stack.remove(point)
        tx.changed()
        raise
    return point


async def _step(tx: Transaction, point: Savepoint, db: "Db", step: str) -> None:
    assert tx.id is not None
    await _control(db, tx, lambda f: db._native.savepoint(tx.id, point.number, step, f))


async def _control(db: "Db", tx: Transaction, start: Callable[[asyncio.Future], int]) -> None:
    future = asyncio.get_running_loop().create_future()
    ticket = start(future)
    try:
        await future
    except asyncio.CancelledError:
        db._native.cancel(ticket)
        tx.failed = True
        raise
    except BaseException:
        tx.failed = True
        raise


def outside(what: str) -> None:
    """Say it before a call to something outside the database, such as mail or
    a payment: `outside("mail")`. Such a call cannot be undone, so the
    command does not run again after a deadlock. Inside a transaction that
    holds locks it is logged, because the locks are held during the call."""
    handle = _current.get()
    if handle is None:
        return
    tx = handle.tx
    if tx.outside is None and tx._begun is not None and not tx.ended:
        log.warning("%s: %s is called inside a transaction, which holds its locks meanwhile", tx.where, what)
    tx.outside = tx.outside or what


def transactional(
    call: Callable[..., Any],
    where: str,
    isolation: Isolation,
    keys: Callable[[], "Db"] | None,
) -> Callable[[Any], Any]:
    """The handler of a command. It gets an `Again`, which makes the
    arguments as the client sent them, for every try."""

    async def command(again: Any) -> Any:
        tries = 0
        while True:
            tx = Transaction(where, isolation)
            token = _current.set(tx)
            try:
                key = again.key if keys is not None else None
                if key is None:
                    result = await call(*again())
                else:
                    result = await _keyed(keys(), call, again, where, *key)
                await tx.commit()
                return result
            except BaseException as e:
                await tx.rollback(wait=not isinstance(e, asyncio.CancelledError))
                if not isinstance(e, Contended) or tries == RETRIES or tx.outside:
                    raise
            finally:
                _current.reset(token)
            tries += 1
            pulse._event("retry")
            log.info("%s: runs again after a conflict (%d of %d)", where, tries, RETRIES)
            await asyncio.sleep(random.uniform(0.5, 1.5) * 0.01 * 2**tries)

    command.__wrapped__ = call  # type: ignore[attr-defined]
    return command


async def _keyed(db: "Db", call: Callable[..., Any], again: Any, where: str, key: str, digest: str,
                 legacy: str) -> Any:
    caller = again.caller
    tenant = "" if caller is None else caller.tenant
    if caller is not None and caller.user_id:
        # Route names are dotted Python identifiers. A colon keeps this
        # subject's saved replies separate from legacy tenant-only replies.
        where = f"{where}:{caller.user_id}"
    stored = await db._claim(tenant, where, key, digest, legacy)
    if stored is not None:
        return stored
    with route((key, digest, legacy)):  # so that `client_key()` works here too
        answer = _native.encode(await call(*again()))
    await db._remember(tenant, where, key, str(answer))
    return answer
