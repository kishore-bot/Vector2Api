"""LangGraph checkpoints on PostgreSQL, scoped to the caller.

The app never picks a LangGraph `thread_id`. `ScopedCheckpoints.config(thread)` derives it with
`memory.thread_key()`, which mixes in the tenant and user. The wrapper then refuses any saver call
whose `thread_id` was not issued by `config()` to the same tenant and user. A guessed or copied
ID from another user fails with `Forbidden`.

The saver is LangGraph's own PostgreSQL saver (`langgraph-checkpoint-postgres`). This module does
not write a checkpoint schema. The extra `langgraph-checkpoint-postgres` and `psycopg-pool` are
imported only by `open_postgres`.

Issued IDs are held in process memory and bounded. `config()` issues them again on each request,
and the ID is deterministic, so a restart loses nothing.
"""

import re
from collections.abc import AsyncIterator, Mapping, Sequence
from typing import Any

from vector2.ai.gateway import caller
from vector2.ai.memory import thread_key
from vector2.core.errors import Forbidden, Overloaded, StartupError

MAX_ISSUED = 10_000
_THREAD_ID = re.compile(r"thread-[0-9a-f]{48}")


def _thread_id(config: Mapping[str, Any]) -> str:
    configurable = config.get("configurable") if isinstance(config, Mapping) else None
    value = configurable.get("thread_id") if isinstance(configurable, Mapping) else None
    if type(value) is not str or not _THREAD_ID.fullmatch(value):
        raise Forbidden("The checkpoint thread ID must come from ScopedCheckpoints.config().")
    return value


class ScopedCheckpoints:
    """Wraps a LangGraph saver and checks every thread ID against the caller who was issued it."""

    def __init__(self, saver: Any, *, max_issued: int = MAX_ISSUED):
        if not 1 <= max_issued <= 1_000_000:
            raise ValueError("Set the issued thread limit from 1 to 1000000.")
        self._saver = saver
        self._max = max_issued
        self._issued: dict[str, tuple[str, str]] = {}

    @property
    def serde(self) -> Any:
        return self._saver.serde

    def config(self, thread: str) -> dict:
        """Issue the LangGraph config for one thread name, scoped to the current caller."""
        who = caller()
        thread_id = thread_key(thread)
        if thread_id not in self._issued and len(self._issued) >= self._max:
            raise Overloaded("Too many checkpoint threads are open in this process. Try again later.")
        self._issued[thread_id] = (who.tenant, who.user_id)
        return {"configurable": {"thread_id": thread_id}}

    def _check(self, config: Mapping[str, Any]) -> dict:
        thread_id = _thread_id(config)
        who = caller()
        if self._issued.get(thread_id) != (who.tenant, who.user_id):
            raise Forbidden("This checkpoint thread was not issued to the caller.")
        return dict(config)

    async def setup(self) -> None:
        await self._saver.setup()

    async def aget_tuple(self, config: Mapping[str, Any]) -> Any:
        return await self._saver.aget_tuple(self._check(config))

    async def aput(self, config: Mapping[str, Any], checkpoint: Any, metadata: Any, new_versions: Any) -> Any:
        return await self._saver.aput(self._check(config), checkpoint, metadata, new_versions)

    async def aput_writes(self, config: Mapping[str, Any], writes: Sequence[tuple[str, Any]], task_id: str,
                          task_path: str = "") -> None:
        await self._saver.aput_writes(self._check(config), writes, task_id, task_path)

    async def alist(self, config: Mapping[str, Any] | None, *, filter: Mapping[str, Any] | None = None,
                    before: Mapping[str, Any] | None = None, limit: int | None = None) -> AsyncIterator[Any]:
        # Always scoped: a None config would list every thread in the database.
        scoped = self._check(config)
        async for item in self._saver.alist(scoped, filter=filter, before=before, limit=limit):
            yield item


async def open_postgres(conn_string: str, *, max_pool: int = 4) -> Any:
    """Open a pooled LangGraph PostgreSQL saver. Needs the extras `langgraph-checkpoint-postgres` and `psycopg-pool`."""
    if not 1 <= max_pool <= 32:
        raise ValueError("Set the checkpoint pool size from 1 to 32.")
    try:
        from langgraph.checkpoint.postgres.aio import AsyncPostgresSaver
        from psycopg.rows import dict_row
        from psycopg_pool import AsyncConnectionPool
    except ImportError as error:
        raise StartupError(
            "LangGraph checkpoints need: pip install 'vector2[agents]' langgraph-checkpoint-postgres psycopg-pool"
        ) from error
    pool = AsyncConnectionPool(
        conn_string, max_size=max_pool, open=False,
        kwargs={"autocommit": True, "prepare_threshold": 0, "row_factory": dict_row},
    )
    await pool.open()
    return AsyncPostgresSaver(pool)
