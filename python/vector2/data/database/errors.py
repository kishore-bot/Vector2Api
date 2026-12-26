"""The errors of a database, and what the engine and a broken rule of a table become."""

import logging

from vector2.core.errors import (
    Conflict,
    DatabaseError,
    DeadlineExceeded,
    Invalid,
    Unavailable,
    VectorError,
)
from vector2.data.model import Meta, constraint
from vector2.data.tx import Contended

log = logging.getLogger("vector2")


class KeyReused(VectorError):
    """The client sent an Idempotency-Key again, with another request."""

    status = 422
    code = "E_IDEMPOTENCY_KEY"


class PoolTimeout(Unavailable):
    """All database connections were in use for too long."""

    code = "E_POOL_TIMEOUT"


class DatabaseDown(Unavailable):
    """The database cannot be reached, or the connection broke."""

    code = "E_DATABASE_DOWN"


def _standby_failure(kind, code, message, constraint):
    # The monitor logs transitions, not a warning on every connection attempt.
    if kind in ("connect", "lost"):
        return DatabaseDown("standby unavailable, check replica health")
    return _failure(kind, code, message, constraint)


def _failure(kind: str, code: str | None, message: str, constraint: str | None) -> Exception:
    """Called by the engine. Clients see the text of a `VectorError`, so the
    reason only goes to the log."""
    match kind:
        case "pool_timeout":
            return PoolTimeout("the database is busy, try again")
        case "timeout":
            return DeadlineExceeded("the answer took too long")
        case "connect" | "lost":
            log.warning("%s", message)
            error = DatabaseDown("the database cannot be reached, try again")
            error.add_note(message)
            return error
        case "ended":
            return DatabaseError(
                "the transaction has ended. A task that outlives its command cannot use it"
            )
        case "refused" if code in ("40001", "40P01"):
            error = Contended("another request changed the same data at the same time, try again")
            error.sqlstate = code
            error.add_note(message)
            return error
        case "refused" if code == "55P03":
            return Conflict("another request holds a lock on this data, try again")
        case _:
            return DatabaseError(message, code, constraint)


def _explained(error: DatabaseError, meta: Meta) -> Exception | None:
    """What a broken rule of the table means for the client."""
    rules, taken = explanations(meta)
    unique = error.code == "23505"
    for name, status, message in rules:
        if (status == 409) == unique and error.constraint == name:
            return Conflict(message) if unique else Invalid(message)
    return Conflict(taken) if unique else None


def explanations(meta: Meta) -> tuple[list[tuple[str, int, str]], str]:
    """Each rule of the table that the client may break, as (constraint, status,
    message), and the answer to a duplicate of another rule. A 409 rule counts
    only for a duplicate (23505), the first that fits wins. The engine reads the
    same list for the rows it writes without Python (`Explain` in v2-db)."""
    rules: list[tuple[str, int, str]] = []
    for fields, columns in meta.unique_keys.items():
        rules.append((constraint(meta.table, fields, "key"), 409, f"this {' and '.join(columns)} is already taken"))
    for columns in (*((name,) for name in meta.columns), *meta.unique):
        rules.append((constraint(meta.table, columns, "key"), 409, f"this {' and '.join(columns)} is already taken"))
    for column in meta.columns.values():
        if column.ref:
            rules.append((constraint(meta.table, (column.name,), "fkey"), 400,
                          f"{column.name}: there is no such {meta.target(column).cls.__name__}"))
        rules.append((constraint(meta.table, (column.name,), "check"), 400, f"{column.name}: the value is not allowed"))
    return rules, f"this {meta.cls.__name__} exists already"
