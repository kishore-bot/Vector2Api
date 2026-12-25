"""Removes the receipts of events that no sender sends again."""

import asyncio
import contextlib
import logging
from datetime import UTC, datetime, timedelta
from weakref import WeakKeyDictionary

from vector2.core.errors import NotFound
from vector2.core.graph import Graph, Node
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

    def start(self, stack: contextlib.AsyncExitStack) -> None:
        """Runs the rounds until `stack` closes."""
        task = asyncio.create_task(self._rounds())
        stack.push_async_callback(_stopped, task)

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


async def _stopped(task: asyncio.Task) -> None:
    task.cancel()
    with contextlib.suppress(asyncio.CancelledError):
        await task


# The database and the sender of each `@webhook` route of an app.
_routes: WeakKeyDictionary[Graph, list[tuple[Node, Node]]] = WeakKeyDictionary()


def note(graph: Graph, db: Node, sender: Node) -> None:
    """Called for each `@webhook` route when the routes are made."""
    _routes.setdefault(graph, []).append((db, sender))


def start_pruners(graph: Graph, stack: contextlib.AsyncExitStack) -> None:
    """One pruner for each database of the `@webhook` routes. The senders share the table,
    so the longest `keep_days` counts."""
    days: dict[int, tuple[Db, int]] = {}
    for db_node, sender_node in _routes.get(graph, ()):
        db, keep = graph.values[db_node], graph.values[sender_node].keep_days
        days[id(db)] = db, max(keep, days.get(id(db), (db, 0))[1])
    for db, keep in days.values():
        ReceiptPruner(db, timedelta(days=keep)).start(stack)
