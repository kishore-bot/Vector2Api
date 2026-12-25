"""Per-tenant storage quotas.

A quota is the total bytes a tenant may keep. Usage is counted from `Storage`
(`list_files` plus `size`), so the count is O(files) and capped by the list
limit. A lock per tenant stripe makes check-and-write one step, so two uploads
of one tenant cannot both pass the check. This holds for one process only.
"""

import asyncio
import inspect
from collections.abc import AsyncIterator, Awaitable, Callable
from contextlib import asynccontextmanager

from vector2.core.errors import VectorError

STRIPES = 64


class QuotaExceeded(VectorError):
    status = 507
    code = "E_QUOTA"


async def used_bytes(storage) -> int:
    """Bytes the current tenant keeps in `storage`."""
    total = 0
    for ref in await storage.list_files():
        total += await storage.size(ref)
    return total


class Quotas:
    """Holds the limit and the locks. Use `guard` around every write."""

    def __init__(self, limit_bytes: int):
        if not 1 <= limit_bytes <= 1 << 50:
            raise ValueError("the quota needs from 1 byte to 1 PiB")
        self.limit = limit_bytes
        self._locks = [asyncio.Lock() for _ in range(STRIPES)]

    @asynccontextmanager
    async def guard(self, storage, tenant: str,
                    adding: int | Callable[[], int | Awaitable[int]]) -> AsyncIterator[None]:
        """Holds the tenant's lock, checks that `adding` more bytes fit, and
        runs the block with the lock held. A negative `adding` (a replace that
        shrinks a file) always fits. A callable `adding` is read with the lock
        held, so it sees every write that finished before. Give one whenever
        `adding` depends on what is stored now, such as the size of a replaced file."""
        lock = self._locks[hash(tenant) % STRIPES]
        async with lock:
            if callable(adding):
                adding = adding()
                if inspect.isawaitable(adding):
                    adding = await adding
            if adding > 0:
                used = await used_bytes(storage)
                if used + adding > self.limit:
                    raise QuotaExceeded(
                        f"this write would pass the quota of {self.limit} bytes. Delete files or ask for more space"
                    )
            yield
