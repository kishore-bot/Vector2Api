"""LangGraph checkpoints on PostgreSQL, scoped to the caller.

The app never picks a LangGraph `thread_id`. `Scope.config(thread)` derives it with
`memory.thread_key()`, which mixes in the tenant and user. Every saver call then checks that the
`thread_id` was issued by `config()` to the same tenant and user. A guessed or copied ID from
another user fails with `Forbidden`.

`scoped(saver)` returns a real `langgraph.checkpoint.base.BaseCheckpointSaver`, so LangGraph
accepts it in `compile(checkpointer=...)`. The sync methods refuse every call, because the
scope check is written for the async path. `open_postgres` builds LangGraph's own PostgreSQL
saver. This module writes no checkpoint schema.

Issued IDs are held in process memory and bounded. `config()` issues them again on each request,
and the ID is deterministic, so a restart loses nothing.
"""

import re
from collections.abc import Mapping
from typing import Any

from vector2.ai.gateway import caller
from vector2.ai.memory import thread_key
from vector2.core.errors import Forbidden, Overloaded, StartupError

MAX_ISSUED = 10_000
_THREAD_ID = re.compile(r"thread-[0-9a-f]{48}")


class Scope:
    """Issues thread configs and checks them. No LangGraph import, so it is testable alone."""

    def __init__(self, *, max_issued: int = MAX_ISSUED):
        if not 1 <= max_issued <= 1_000_000:
            raise ValueError("Set the issued thread limit from 1 to 1000000.")
        self._max = max_issued
        self._issued: dict[str, tuple[str, str]] = {}

    def config(self, thread: str) -> dict:
        """Issue the LangGraph config for one thread name, scoped to the current caller."""
        who = caller()
        thread_id = thread_key(thread)
        if thread_id not in self._issued and len(self._issued) >= self._max:
            raise Overloaded("Too many checkpoint threads are open in this process. Try again later.")
        self._issued[thread_id] = (who.tenant, who.user_id)
        return {"configurable": {"thread_id": thread_id}}

    def check_id(self, thread_id: Any) -> str:
        if type(thread_id) is not str or not _THREAD_ID.fullmatch(thread_id):
            raise Forbidden("The checkpoint thread ID must come from config().")
        who = caller()
        if self._issued.get(thread_id) != (who.tenant, who.user_id):
            raise Forbidden("This checkpoint thread was not issued to the caller.")
        return thread_id

    def check(self, config: Any) -> dict:
        configurable = config.get("configurable") if isinstance(config, Mapping) else None
        thread_id = configurable.get("thread_id") if isinstance(configurable, Mapping) else None
        self.check_id(thread_id)
        return dict(config)


def scoped(saver: Any, *, max_issued: int = MAX_ISSUED) -> Any:
    """Wrap a LangGraph saver. Needs `langgraph` (the `agents` extra). Returns a BaseCheckpointSaver."""
    try:
        from langgraph.checkpoint.base import BaseCheckpointSaver
    except ImportError as error:
        raise StartupError("LangGraph checkpoints need the agents extra: pip install 'vector2api[agents]'") from error

    class ScopedSaver(BaseCheckpointSaver):
        def __init__(self):
            super().__init__(serde=getattr(saver, "serde", None))
            self._saver = saver
            self.scope = Scope(max_issued=max_issued)

        def config(self, thread: str) -> dict:
            return self.scope.config(thread)

        def get_next_version(self, current, channel):
            return self._saver.get_next_version(current, channel)

        async def setup(self) -> None:
            await self._saver.setup()

        async def aget_tuple(self, config):
            return await self._saver.aget_tuple(self.scope.check(config))

        async def aput(self, config, checkpoint, metadata, new_versions):
            return await self._saver.aput(self.scope.check(config), checkpoint, metadata, new_versions)

        async def aput_writes(self, config, writes, task_id, task_path=""):
            await self._saver.aput_writes(self.scope.check(config), writes, task_id, task_path)

        async def alist(self, config, *, filter=None, before=None, limit=None):
            # Always scoped: a None config would list every thread in the database.
            async for item in self._saver.alist(self.scope.check(config), filter=filter, before=before, limit=limit):
                yield item

        async def adelete_thread(self, thread_id):
            await self._saver.adelete_thread(self.scope.check_id(thread_id))

        def _refuse(self, *args, **kwargs):
            raise Forbidden("Use the async checkpoint API. The sync path is not scoped.")

        get_tuple = put = put_writes = list = delete_thread = _refuse

    return ScopedSaver()


async def open_postgres(conn_string: str, *, max_pool: int = 4) -> Any:
    """Open a pooled LangGraph PostgreSQL saver. Needs `langgraph-checkpoint-postgres` and `psycopg-pool`."""
    if not 1 <= max_pool <= 32:
        raise ValueError("Set the checkpoint pool size from 1 to 32.")
    try:
        from langgraph.checkpoint.postgres.aio import AsyncPostgresSaver
        from psycopg.rows import dict_row
        from psycopg_pool import AsyncConnectionPool
    except ImportError as error:
        raise StartupError(
            "PostgreSQL checkpoints need langgraph-checkpoint-postgres and psycopg-pool installed"
        ) from error
    pool = AsyncConnectionPool(
        conn_string, max_size=max_pool, open=False,
        kwargs={"autocommit": True, "prepare_threshold": 0, "row_factory": dict_row},
    )
    await pool.open()
    return AsyncPostgresSaver(pool)
