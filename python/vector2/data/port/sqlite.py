"""SQLite, through the standard library. Needs no extra package.

`[database] kind = "sqlite"` and `name` is the file. The folder of `vector.toml`
is the base for a relative path. `:memory:` is allowed for tests.
"""

import asyncio
import contextlib
import sqlite3
from collections.abc import AsyncIterator
from pathlib import Path

from vector2.config.settings import DatabaseSettings
from vector2.core.errors import StartupError
from vector2.data.port import codec
from vector2.data.port.sql import Dialect, SqlPort

_TYPES = {
    "boolean": "INTEGER",
    "bigint": "INTEGER",
    "double precision": "REAL",
    "text": "TEXT",
    "date": "TEXT",
    "timestamptz": "TEXT",
    "uuid": "TEXT",
    "numeric": "TEXT",
    "jsonb": "TEXT",
}


def _classify(error: BaseException) -> str:
    if isinstance(error, sqlite3.IntegrityError):
        text = str(error)
        if "UNIQUE" in text or "PRIMARY KEY" in text:
            return "duplicate"
        if "FOREIGN KEY" in text:
            return "reference"
        return "rule"
    if isinstance(error, sqlite3.OperationalError) and ("locked" in str(error) or "busy" in str(error)):
        return "busy"
    return "other"


def _begin(isolation: str | None, read_only: bool) -> list[str]:
    # Isolation: SQLite always runs serializable, which is at least as strong as
    # any name asked for, so every name is accepted and none is weakened. Read-only
    # is enforced by the adapter.
    return ["BEGIN"]


SQLITE = Dialect(
    name="sqlite",
    style="sqlite",
    marker="?",
    escapes_percent=False,
    types=_TYPES,
    now_default="(strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    empty_insert="DEFAULT VALUES",
    locks=False,
    classify=_classify,
    begin=_begin,
)


def connect(settings: DatabaseSettings, folder: Path) -> sqlite3.Connection:
    target = settings.name if settings.name == ":memory:" else str(folder / settings.name)
    # Autocommit: transactions are started with BEGIN by the adapter.
    connection = sqlite3.connect(target, isolation_level=None, check_same_thread=False, timeout=settings.wait)
    connection.create_function("vector2_sort", 1, codec.sort_text, deterministic=True)
    connection.create_function("vector2_search", 2, codec.search_text, deterministic=True)
    connection.create_function("vector2_rank", 2, codec.rank_text, deterministic=True)
    for name, aggregate in codec.SQLITE_AGGREGATES.items():
        connection.create_aggregate(name, 1, aggregate)
    connection.execute("PRAGMA foreign_keys = ON")
    if target != ":memory:":
        connection.execute("PRAGMA journal_mode = WAL")
    return connection


@contextlib.asynccontextmanager
async def open_sqlite(settings: DatabaseSettings, folder: Path = Path()) -> AsyncIterator[SqlPort]:
    """Opens the file and closes it at the end."""
    try:
        connection = await asyncio.to_thread(connect, settings, Path(folder))
    except sqlite3.Error:
        raise StartupError(f"sqlite cannot open {settings.name!r}. Check the path and its permissions") from None
    port = SqlPort(connection, SQLITE, "sqlite")
    try:
        yield port
    finally:
        await port.close()
