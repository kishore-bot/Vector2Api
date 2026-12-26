"""Audit log: who did what and when, per tenant, hash-chained for tamper evidence.

    await audit.record(db, tenant="acme", actor="u-17", action="order.cancel",
                       target="order:42", detail={"reason": "duplicate"})
    rows = await audit.entries(db, caller, limit=50)   # needs the audit:read permission
    broken = await audit.verify(db, "acme")            # None when intact

Rows are never updated or removed by the engine. Each row holds the digest of
the row before it (SHA-256 over its fields), so a changed or removed row
breaks the chain from that point on. Someone who can rewrite the whole table
can also rebuild the chain, so keep the last digest (`head`) somewhere else
and pass it to `verify`. A recorded `seq` is counted per tenant, from 1.

`audited(...)` writes a row after each successful operation that you name. It
records only operations with a caller, because a public operation has no one
to name.
"""

import hashlib
import json
from collections.abc import Awaitable, Callable, Iterable, Mapping
from dataclasses import dataclass
from datetime import UTC, datetime
from typing import Annotated, Any

from vector2.core.errors import Conflict, DatabaseError, Forbidden, Invalid
from vector2.core.middleware import Call, Middleware, Outcome, after
from vector2.core.unit import Caller, MaxLen
from vector2.data.model import Model, key
from vector2.data.select import Select

GENESIS = "0" * 64
DETAIL_LIMIT = 8192
PAGE = 200
MAX_TRIES = 10
PERMISSION = "audit:read"


class AuditRow(Model, table="audit_rows", unique=[("tenant", "seq")]):
    """One stored row. Written only by `record`."""

    id: int = key()
    tenant: Annotated[str, MaxLen(256)]
    seq: int
    at: Annotated[str, MaxLen(40)]
    actor: Annotated[str, MaxLen(256)]
    action: Annotated[str, MaxLen(128)]
    target: Annotated[str, MaxLen(512)]
    detail: Annotated[str, MaxLen(DETAIL_LIMIT)]
    prev: Annotated[str, MaxLen(64)]
    digest: Annotated[str, MaxLen(64)]


MODELS = (AuditRow,)


@dataclass(frozen=True, slots=True)
class AuditEntry:
    tenant: str
    seq: int
    at: str
    actor: str
    action: str
    target: str
    detail: str
    digest: str


def digest_of(prev: str, seq: int, tenant: str, at: str, actor: str, action: str,
              target: str, detail: str) -> str:
    """The chain digest of one row. The fields are JSON in a fixed order, so the
    same row always gives the same digest."""
    body = json.dumps([prev, seq, tenant, at, actor, action, target, detail],
                      separators=(",", ":"), allow_nan=False)
    return hashlib.sha256(body.encode("utf-8")).hexdigest()


def _text(name: str, value: object, limit: int) -> str:
    if not isinstance(value, str) or not value.strip() or len(value.encode("utf-8")) > limit:
        raise Invalid(f"audit {name} needs 1 to {limit} bytes of text")
    return value


def _detail_text(detail: Mapping[str, Any] | None) -> str:
    try:
        text = json.dumps(dict(detail or {}), sort_keys=True, separators=(",", ":"), allow_nan=False)
    except (TypeError, ValueError) as error:
        raise Invalid("audit detail must be JSON values: text, numbers, lists and objects") from error
    if len(text.encode("utf-8")) > DETAIL_LIMIT:
        raise Invalid(f"audit detail is larger than {DETAIL_LIMIT} bytes")
    return text


def _entry(row: AuditRow) -> AuditEntry:
    return AuditEntry(row.tenant, row.seq, row.at, row.actor, row.action, row.target, row.detail, row.digest)


async def record(db: Any, *, tenant: str, actor: str, action: str, target: str = "",
                 detail: Mapping[str, Any] | None = None, now: datetime | None = None) -> AuditEntry:
    """Appends one row to the tenant's chain. The newest row is locked; a writer that
    loses the race gets a unique-key error and tries again with the new head, up to
    MAX_TRIES times, then `Conflict`. The chain has no gaps and no forks either way.
    Call it outside another transaction: inside one, a failed insert ends that
    transaction, so the retry cannot work."""
    tenant = _text("tenant", tenant, 256)
    actor = _text("actor", actor, 256)
    action = _text("action", action, 128)
    target = _text("target", target, 512) if target else ""
    text = _detail_text(detail)
    at = (now or datetime.now(UTC)).astimezone(UTC).isoformat(timespec="microseconds")
    for _ in range(MAX_TRIES):
        try:
            async with db.transaction():
                # Lock the newest row of the tenant. Raw SQL is not used: a tenant database refuses it.
                # Under READ COMMITTED a waiter gets the old head back, so it can hit the unique key.
                # Then the transaction ends and the next try reads the new head.
                last = await db.first(
                    Select(AuditRow).where(AuditRow.tenant == tenant).order(AuditRow.seq.desc()).lock()
                )
                seq = 1 if last is None else last.seq + 1
                prev = GENESIS if last is None else last.digest
                digest = digest_of(prev, seq, tenant, at, actor, action, target, text)
                row = await db.add(AuditRow(tenant=tenant, seq=seq, at=at, actor=actor, action=action,
                                            target=target, detail=text, prev=prev, digest=digest))
        except Conflict:
            continue  # Db reports the unique key as Conflict: another writer took this seq
        except DatabaseError as error:
            if error.code != "23505":
                raise
            continue  # another writer took this seq; the unique key kept the chain whole
        return _entry(row)
    raise Conflict("the audit log is busy. Try again")


async def entries(db: Any, caller: Caller | None, *, after_seq: int = 0, limit: int = 50,
                  action: str | None = None) -> list[AuditEntry]:
    """Rows of the caller's tenant, oldest first, after `after_seq`. Needs `audit:read`."""
    if caller is None or PERMISSION not in caller.permissions:
        raise Forbidden("reading the audit log needs the audit:read permission")
    if not 1 <= limit <= PAGE:
        raise Invalid(f"limit is from 1 to {PAGE}")
    conditions = [AuditRow.tenant == caller.tenant, AuditRow.seq > after_seq]
    if action is not None:
        conditions.append(AuditRow.action == action)
    rows = await db.all(Select(AuditRow).where(*conditions).order(AuditRow.seq.asc()).limit(limit))
    return [_entry(row) for row in rows]


async def verify(db: Any, tenant: str, *, head: str | None = None) -> int | None:
    """Walks the whole chain of a tenant. Returns None when every row matches its
    digest and the chain links up. Otherwise returns the `seq` of the first bad
    row. With `head`, a chain that ends on a different digest also fails, which
    catches removed rows at the end. Then it returns the last `seq` present."""
    prev, expected, after = GENESIS, 1, 0
    while True:
        rows = await db.all(
            Select(AuditRow).where(AuditRow.tenant == tenant, AuditRow.seq > after)
            .order(AuditRow.seq.asc()).limit(PAGE)
        )
        for row in rows:
            fine = (
                row.seq == expected
                and row.prev == prev
                and row.digest == digest_of(row.prev, row.seq, row.tenant, row.at, row.actor,
                                            row.action, row.target, row.detail)
            )
            if not fine:
                return row.seq
            prev, expected, after = row.digest, expected + 1, row.seq
        if len(rows) < PAGE:
            break
    if head is not None and head != prev:
        return after
    return None


def audited(sink: Callable[[AuditEntry | Mapping[str, Any]], Awaitable[None]],
            operations: Iterable[str]) -> Middleware:
    """An `after` hook for the named operations, such as `"Orders.cancel"`. After a
    success it calls `sink` with the actor, tenant, operation and time. Put it on
    the app or on a unit with `@after(...)`. Use `record` in the sink to store it."""
    names = frozenset(operations)
    if not names or not all(isinstance(name, str) and name for name in names):
        raise Invalid("audited(...) needs the names of the operations to record")

    async def hook(call: Call, outcome: Outcome) -> None:
        if call.operation not in names or outcome.error is not None or call.caller is None:
            return
        await sink({"tenant": call.caller.tenant, "actor": call.caller.user_id or "unknown",
                    "action": call.operation, "at": datetime.now(UTC).isoformat(timespec="microseconds")})

    return after(hook)


__all__ = ["AuditEntry", "AuditRow", "GENESIS", "audited", "digest_of", "entries", "record", "verify"]
