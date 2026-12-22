"""Tenant boundaries shared by ORM operations and trusted maintenance code."""

import asyncio
import contextlib
import contextvars
import logging
import re

from vector2.core.errors import Forbidden, StartupError
from vector2.data import batch

_audit = logging.getLogger("vector2.audit")
_tables: dict[str, str] = {}
_access = contextvars.ContextVar("vector2_unscoped", default=None)


def protected_tables() -> tuple[str, ...]:
    """Names of the tables that have a tenant column. Used by the other database adapters."""
    return tuple(_tables)


def register(meta):
    """Remember protected table names even if a local model class is collected."""
    if len(_tables) >= 4096 and meta.table not in _tables:
        raise StartupError("At most 4096 tenant tables can be registered")
    if _tables.setdefault(meta.table, meta.tenant_name) != meta.tenant_name:
        raise StartupError(f"Conflicting tenant columns for {meta.table}")


def is_unscoped():
    """A child task cannot inherit its parent's maintenance privilege."""
    grant = _access.get()
    return grant is not None and grant[0] is asyncio.current_task() and grant[1]


@contextlib.contextmanager
def unscoped():
    """Allow trusted maintenance in the current task. Each entry is audited."""
    req = batch.request()
    caller = req.caller if req else None
    _audit.warning("unscoped access route=%r user=%r tenant=%r",
                   req.where if req else None, caller.user_id if caller else None,
                   caller.tenant if caller else None)
    batch.clear()
    grant = [asyncio.current_task(), True]
    token = _access.set(grant)
    try:
        yield
    finally:
        grant[1] = False
        _access.reset(token)
        batch.clear()


def check_mapping(meta):
    """Reject a second model that would bypass a table's tenant declaration."""
    if _tables.get(meta.table) != meta.tenant_name:
        raise StartupError(f"Conflicting tenant declarations for {meta.table}")


def scope(meta):
    """Return the required tenant, or None only for global or trusted access."""
    check_mapping(meta)
    if not meta.tenant_name or is_unscoped():
        return None
    req = batch.request()
    if req is None or req.public or req.caller is None or not req.caller.tenant:
        raise Forbidden("This model requires a tenant")
    return req.caller.tenant


async def check_sql(db, text):
    """Fail closed on tenant databases, including views and indirect SQL."""
    if not _tables or is_unscoped():
        return
    # A literal or interpolated protected name can be refused without a round trip.
    names = {name.lower() for name in _tables}
    if not any(word.lower() in names for word in re.findall(r"[A-Za-z_][A-Za-z0-9_]*", text)):
        # SQL can use views, functions and aliases. A text scan alone cannot prove
        # safety. Check the current database without caching a negative result.
        rows, _ = await db._run(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_class "
            "WHERE relname::text = ANY($1::text[])) AS protected", [tuple(_tables)],
            internal=True,
        )
        if not rows[0]["protected"]:
            return
    raise Forbidden("Use unscoped() for raw SQL in a tenant database")
