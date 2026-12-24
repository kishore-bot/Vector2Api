"""Database adapters for `[database] kind`: SQLite, MySQL, MongoDB and Neo4j.

PostgreSQL stays in `vector2.data.db`. `open_db` hands every other kind to
`open_port`, which returns a `Db`-shaped object, so `Repo[T]`, `query(...)` and
`db.sql(t"...")` in app code stay the same.
"""

import contextlib
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

from vector2.config.settings import DatabaseSettings
from vector2.core.errors import StartupError
from vector2.data.port import features

KINDS = ("postgres", "sqlite", "mysql", "mongodb", "neo4j")


@contextlib.asynccontextmanager
async def open_port(settings: DatabaseSettings, folder: Path = Path()) -> AsyncIterator[Any]:
    """Connects with the adapter of `settings.kind`, and closes it at the end."""
    match settings.kind:
        case "sqlite":
            from vector2.data.port.sqlite import open_sqlite

            async with open_sqlite(settings, folder) as db:
                yield db
        case "mysql":
            from vector2.data.port.mysql import open_mysql

            async with open_mysql(settings, folder) as db:
                yield db
        case "mongodb":
            from vector2.data.port.mongo import open_mongo

            async with open_mongo(settings, folder) as db:
                yield db
        case "neo4j":
            from vector2.data.port.neo4j import open_neo4j

            async with open_neo4j(settings, folder) as db:
                yield db
        case kind:
            raise StartupError(f"there is no database kind {kind!r}. Use one of {', '.join(KINDS)}")


async def report(settings: DatabaseSettings, folder: Path, action: str) -> str:
    """What `vector db doctor` and `explain` print for a kind other than PostgreSQL."""
    lines = [features.report(settings.kind)]
    if action != "doctor":
        lines.append(f"{action} reads PostgreSQL query plans and is not available for {settings.kind}")
        return "\n".join(lines)
    async with open_port(settings, folder) as db:
        await db.ping()
        lines.append("Connected")
        lines.append(f"Migrations: not available for {settings.kind} in this release. "
                     "Use create_tables in tests and review the schema by hand")
    return "\n".join(lines)
