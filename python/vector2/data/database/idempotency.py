"""The stored answers of requests with an Idempotency-Key, in PostgreSQL."""

import json
from typing import TYPE_CHECKING, Any

from vector2 import _native
from vector2.core.errors import Conflict
from vector2.data.database.errors import KeyReused

if TYPE_CHECKING:
    from vector2.data.db import Db


KEYS = "vector2_idempotency"

# How long a stored answer is given again.
KEY_HOURS = 24


async def claim(db: Db, tenant: str, route: str, key: str, digest: str, legacy: str) -> Any:
    """The stored answer of a request with this key, or None when this
    request is the first. Then the transaction holds the key. A key stored
    before the canonical digest has the `legacy` digest, and still matches it."""
    whole = "\x1f".join((tenant, route, key))
    rows, _ = await db._run("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 2020))", [whole])
    if not rows[0]["pg_try_advisory_xact_lock"]:
        raise Conflict("a request with this Idempotency-Key is still running")
    # The key is claimed first. A row that this transaction cannot see yet,
    # under repeatable read or serializable, is a serialization failure:
    # the command runs again with a new snapshot and finds the answer.
    rows, _ = await db._run(
        f"INSERT INTO {KEYS} AS k (tenant, route, key, digest) VALUES ($1, $2, $3, $4) "
        f"ON CONFLICT (tenant, route, key) DO UPDATE SET digest = EXCLUDED.digest, "
        f"answer = NULL, made = now() WHERE k.made <= now() - interval '{KEY_HOURS} hours' "
        f"RETURNING 1 AS mine",
        [tenant, route, key, digest],
    )
    if rows:
        return None  # new, or its old answer was too old
    rows, _ = await db._run(
        f"SELECT digest, answer FROM {KEYS} WHERE tenant = $1 AND route = $2 AND key = $3",
        [tenant, route, key],
    )
    row = rows[0]
    if row["digest"] not in (digest, legacy):
        raise KeyReused("this Idempotency-Key was used for another request")
    if row["answer"] is None:
        raise Conflict("a request with this Idempotency-Key is still running")
    json.loads(row["answer"])  # stored by us, but checked before it goes out
    return _native.stored_json(row["answer"])


async def remember(db: Db, tenant: str, route: str, key: str, answer: str) -> None:
    await db._run(
        f"UPDATE {KEYS} SET answer = $4 WHERE tenant = $1 AND route = $2 AND key = $3",
        [tenant, route, key, answer],
    )
