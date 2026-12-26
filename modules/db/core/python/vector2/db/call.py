"""`await self.name(...)` on the Python side: one call of the engine that runs the
plan (`db.run/1`). Inside a `@command` the call joins the transaction of its database
under the lock of the handler (corrections 4 and 5). A route that the engine answers
without Python never comes here. The clock is read per call, never in a plan."""

import time
from typing import Any

from vector2.db import build, cells, context
from vector2.errors import Forbidden


async def run(
    entry: str, number: int, needs_tenant: bool, answer: Any, hint: Any, values: list[Any]
) -> Any:
    scope = context.current.get()
    if scope is not None and not scope.open:
        raise RuntimeError(context.AFTER_END)
    tenant = context.tenant.get()
    if needs_tenant and tenant is None:
        raise Forbidden("this request has no tenant, so the database cannot be used for it")
    arguments = tuple(cells.argument(value) for value in values)
    now = time.time_ns() // 1000
    if scope is None or not scope.writes:
        reply = await context.ask("db.run/1", (number, None, tenant, now, arguments, False), entry)
    else:
        async with scope.lock:
            # The handler may have ended while this task waited for the lock.
            if not scope.open:
                raise RuntimeError(context.AFTER_END)
            try:
                transaction = await scope.begin(entry)
                reply = await context.ask("db.run/1", (number, transaction, tenant, now, arguments, False), entry)
            except BaseException:
                scope.failed = True
                raise
    return build.result(answer, reply, hint)
