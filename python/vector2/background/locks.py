"""Leases on PostgreSQL rows: distributed locks and leader election.

A lease is one row with a holder, an expiry on the database clock and a
fencing token. Each new acquire raises the token. One upsert takes the row
lock, so two workers cannot both win. Session-level advisory locks are not used,
because a pooled connection can keep or lose them unpredictably.

Leader election is `acquire` again on a timer: the leader calls `renew` before
the lease expires, and another worker takes over only after expiry.
"""

import uuid
from dataclasses import dataclass

from vector2.background.schema import LEASES
from vector2.core.errors import Conflict, Invalid

_SECOND = "interval '1 second'"
_MAX_SECONDS = 3600.0


class LeaseLost(Conflict):
    """The lease expired or was taken over before the work finished."""

    code = "E_LEASE_LOST"


@dataclass(frozen=True, slots=True)
class Lease:
    tenant: str
    name: str
    holder: str
    token: int


def _check(tenant: str, name: str, holder: str, seconds: float) -> None:
    if type(tenant) is not str or not 1 <= len(tenant) <= 1024:
        raise Invalid("tenant must be text of 1 to 1024 characters")
    if type(name) is not str or not 1 <= len(name) <= 256:
        raise Invalid("lease name must be text of 1 to 256 characters")
    if type(holder) is not str or not 1 <= len(holder) <= 256:
        raise Invalid("lease holder must be text of 1 to 256 characters")
    if not 0.1 <= seconds <= _MAX_SECONDS:
        raise Invalid("lease seconds must be between 0.1 and 3600")


class LeaseStore:
    """Acquire, renew and release leases. Every call is one statement."""

    def __init__(self, db):
        self.db = db

    async def acquire(self, tenant: str, name: str, *, holder: str | None = None,
                      seconds: float = 30.0) -> Lease | None:
        """Return the lease, or None while another holder's lease is still live."""
        holder = holder or str(uuid.uuid4())
        _check(tenant, name, holder, seconds)
        rows, _ = await self.db._run(
            f"""INSERT INTO {LEASES} AS l (tenant, name, holder, token, lease_until)
            VALUES ($1, $2, $3, 1, clock_timestamp() + $4::float8 * {_SECOND})
            ON CONFLICT (tenant, name) DO UPDATE SET holder = excluded.holder, token = l.token + 1,
                lease_until = excluded.lease_until
            WHERE l.lease_until <= clock_timestamp()
            RETURNING token""",
            [tenant, name, holder, seconds], internal=True,
        )
        return Lease(tenant, name, holder, rows[0]["token"]) if rows else None

    async def renew(self, lease: Lease, *, seconds: float = 30.0) -> bool:
        """Extend a live lease of this holder and token. False if it was lost."""
        _check(lease.tenant, lease.name, lease.holder, seconds)
        rows, _ = await self.db._run(
            f"UPDATE {LEASES} SET lease_until = clock_timestamp() + $5::float8 * {_SECOND} "
            "WHERE tenant = $1 AND name = $2 AND holder = $3 AND token = $4 "
            "AND lease_until > clock_timestamp() RETURNING token",
            [lease.tenant, lease.name, lease.holder, lease.token, seconds], internal=True,
        )
        return bool(rows)

    async def release(self, lease: Lease) -> bool:
        """Expire the lease now so another worker can take it at once."""
        rows, _ = await self.db._run(
            f"UPDATE {LEASES} SET lease_until = clock_timestamp() "
            "WHERE tenant = $1 AND name = $2 AND holder = $3 AND token = $4 RETURNING token",
            [lease.tenant, lease.name, lease.holder, lease.token], internal=True,
        )
        return bool(rows)

    async def holder(self, tenant: str, name: str) -> dict | None:
        """Return the current holder, its token and whether the lease is still live."""
        rows, _ = await self.db._run(
            f"SELECT holder, token, lease_until > clock_timestamp() AS live FROM {LEASES} "
            "WHERE tenant = $1 AND name = $2",
            [tenant, name], internal=True,
        )
        return rows[0] if rows else None
