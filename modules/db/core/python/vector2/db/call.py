"""`await self.name(...)` on the Python side: one call of the engine that runs the
plan (`db.run/1`). Inside a `@command` the call joins the transaction of its database
under the lock of the handler (corrections 4 and 5). A route that the engine answers
without Python never comes here. The clock is read per call, never in a plan.

A query only reads: a `@db` function that writes is refused in it before anything
is sent. Without a transaction it would else write in one of its own."""

import inspect
from typing import Any

from vector2 import _engine, _rights
from vector2._engine import ModuleError
from vector2._scopes import gathering
from vector2.db import cells, context, first
from vector2.errors import Forbidden, VectorError


async def run(
    entry: str, number: int, needs_tenant: bool, made: Any, values: list[Any], writer: str | None = None,
    audited: bool = False, replica: bool = False,
) -> Any:
    """`writer` is the name of the `@db` function when its plan writes, else None."""
    scope = context.current.get()
    if scope is not None and not scope.open:
        raise RuntimeError(context.AFTER_END)
    # `is False`: a stream has None, and a start hook or a script has no scope.
    if writer is not None and scope is not None and scope.writes is False:
        # A mistake in the app: for its log, and a client hears only of an error.
        raise RuntimeError(f"{writer} writes, and it was called by a @query, which only reads: use @command")
    if writer is not None and gathering.get():
        raise RuntimeError(f"{writer} writes, and together() and scope() take only reads: await it alone")
    tenant = context.tenant.get()
    if needs_tenant and tenant is None:
        raise Forbidden("this request has no tenant, so the database cannot be used for it")
    arguments = _engine.handed(values, cells.argument)
    held = scope.rights if scope is not None else _rights.held()
    # The rule sets and the caller: the database never runs a ruled plan without them.
    ruled = context.sent(held)
    if audited and held is not None and held.refuse is None:
        ruled = ((held.sets, held.user, held.permissions),)
    now = _engine.time_micros()
    if scope is None or not scope.writes:
        if replica and ruled and context.read_only_chain(scope):
            ruled = (*ruled, True)
        try:
            # `context.ask` written out: one coroutine less for each read.
            reply = _engine.module_ask("db.run/1", (number, None, tenant, now, arguments, False, False, *ruled), made, entry)
            if inspect.isawaitable(reply):
                reply = await reply
        except ModuleError as error:
            # The database refuses a ruled plan without the item as an internal
            # failure; every other refusal stays what it is.
            if held is None or held.refuse is None or not context.required():
                raise
            raise VectorError(held.refuse) from error
    else:
        async with scope.lock:
            # The handler may have ended while this task waited for the lock.
            if not scope.open:
                raise RuntimeError(context.AFTER_END)
            try:
                rest = (tenant, now, arguments, False, False, *ruled)
                reply = await first.statement(scope, entry, number, rest, made)
            except BaseException:
                scope.failed = True
                raise
    # Made here, in the task of the caller, so that `__post_init__` sees its context.
    return made.make(reply)
