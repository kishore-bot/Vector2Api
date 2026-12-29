"""One statement of a command in the transaction of its database. The first one
begins the transaction in the same call (`db.first/1`), so that a command makes
one trip less to the database thread.

The number of a new transaction is chosen here, before anything is asked. So a
request that is cancelled at any point knows what to end, also when the answer of
the database never arrives."""

import itertools
from typing import Any

from vector2.db import context
from vector2.errors import VectorError

# Numbers from here on are chosen by the caller: the module counts its own from 1.
_numbers = itertools.count(1 << 62)


async def statement(scope: context.Scope, entry: str, plan: int, rest: tuple[Any, ...], made: Any) -> Any:
    """`db.run/1` with `(plan, number, *rest)`. The caller holds `scope.lock`."""
    number = scope.transactions.get(entry)
    if number is not None and entry not in scope.unproven:
        return await context.ask("db.run/1", (plan, number, *rest), entry, made)
    if scope.once is not None and entry != scope.once:
        raise VectorError(context.ONE_DATABASE)
    above = scope._held_above(entry)
    if number is None:
        number = scope.transactions[entry] = next(_numbers)
    # Until an answer says so, nothing proves that the transaction is open: the
    # next call asks for it again, which begins it only when it is not there.
    scope.unproven.add(entry)
    try:
        arguments = (entry, above, scope.lock_name, plan, number, *rest)
        reply = await context.ask("db.first/1", arguments, entry, made)
    finally:
        # The handler gave the transaction up while this task waited: the module may
        # have begun it after that, and nobody else would end it. A commit that waits
        # for `scope.lock` has not given it up, and takes this statement with it.
        if scope.transactions.get(entry) != number:
            context.tell("db.end/1", (number, False), entry)
    # Only a refusal to begin answers bytes: an answer of a run is cells.
    if type(reply) is bytes:
        scope.transactions.pop(entry, None)
        scope.unproven.discard(entry)
        raise VectorError(context.SECOND_WRITER)
    if scope.transactions.get(entry) != number:
        raise RuntimeError(context.AFTER_END)
    scope.unproven.discard(entry)
    return reply
