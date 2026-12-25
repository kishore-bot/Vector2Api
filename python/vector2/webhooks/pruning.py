"""Removes the receipts of events that no sender sends again."""

import asyncio
import contextlib
import logging
from collections.abc import AsyncIterator
from datetime import UTC, datetime, timedelta

from vector2.core.errors import NotFound
from vector2.core.graph import Graph
from vector2.data.db import Db
from vector2.data.select import Select
from vector2.webhooks.stored import WebhookReceipt

log = logging.getLogger(__name__)

# Seconds: the first round after the app started, and between the rounds.
FIRST, EVERY = 60.0, 3600.0
_BATCH = 500


class ReceiptPruner:
    """Deletes receipts older than `keep`, once an hour, in small batches. Every worker
    runs one; a receipt that another one took is skipped."""

    def __init__(self, db: Db, keep: timedelta):
        self._db, self.keep = db, keep

    async def prune(self) -> int:
        """Deletes the old receipts and returns how many."""
        cutoff = datetime.now(UTC) - self.keep
        removed = 0
        while True:
            old = await self._db.all(Select(WebhookReceipt).where(WebhookReceipt.at < cutoff).limit(_BATCH))
            for row in old:
                with contextlib.suppress(NotFound):
                    await self._db.delete(row)
                    removed += 1
            if len(old) < _BATCH:
                return removed

    @contextlib.asynccontextmanager
    async def running(self) -> AsyncIterator[None]:
        task = asyncio.create_task(self._rounds())
        try:
            yield
        finally:
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task

    async def _rounds(self) -> None:
        wait, failed = FIRST, False
        while True:
            await asyncio.sleep(wait)
            wait = EVERY
            try:
                await self.prune()
                failed = False
            except Exception as error:  # noqa: BLE001 - tried again until the app stops
                if not failed:
                    log.warning("old webhook receipts cannot be removed (%s: %s)", type(error).__name__, error)
                failed = True


@contextlib.asynccontextmanager
async def running_pruners(graph: Graph) -> AsyncIterator[None]:
    """One pruner for each database of the `@webhook` routes. The senders share the table,
    so the longest `keep_days` counts."""
    days: dict[int, tuple[Db, int]] = {}
    for db_node, sender_node in graph.webhooks:
        db, keep = graph.values[db_node], graph.values[sender_node].keep_days
        days[id(db)] = db, max(keep, days.get(id(db), (db, 0))[1])
    async with contextlib.AsyncExitStack() as running:
        for db, keep in days.values():
            await running.enter_async_context(ReceiptPruner(db, timedelta(days=keep)).running())
        yield
