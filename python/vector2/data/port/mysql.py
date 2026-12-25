"""MySQL and MariaDB, through PyMySQL. Install with the `mysql` extra.

The driver is imported only when a `kind = "mysql"` app starts. In the release
flavor, `tls = "off"` is refused by `vector2.config.settings`. TLS verifies the
server against the system's CA certificates, or against `ca` when it is set.
"""

import asyncio
import contextlib
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

from vector2.config.settings import DatabaseSettings
from vector2.core.errors import StartupError
from vector2.data.port.sql import Dialect, SqlPort
from vector2.data.tx import Isolation

_TYPES = {
    "boolean": "BOOLEAN",
    "bigint": "BIGINT",
    "double precision": "DOUBLE",
    "text": "TEXT",
    "date": "DATE",
    "timestamptz": "DATETIME(6)",
    "uuid": "CHAR(36)",
    "numeric": "DECIMAL(38,10)",
    "jsonb": "JSON",
}

# Server error numbers, from the MySQL manual.
_DUPLICATE = {1062}
_REFERENCE = {1216, 1217, 1451, 1452}
_RULE = {1048, 1264, 1265, 1364, 3819, 4025}
_BUSY = {1205, 1213}
_CONNECTION = {2002, 2003, 2006, 2013}


def _classify(error: BaseException) -> str:
    code = error.args[0] if error.args and isinstance(error.args[0], int) else None
    if code in _DUPLICATE:
        return "duplicate"
    if code in _REFERENCE:
        return "reference"
    if code in _RULE:
        return "rule"
    if code in _BUSY:
        return "busy"
    if code in _CONNECTION:
        return "connection"
    return "other"


def _begin(isolation: Isolation | None, read_only: bool) -> list[str]:
    statements = []
    if isolation is not None:
        statements.append(f"SET TRANSACTION ISOLATION LEVEL {isolation.upper()}")
    statements.append("START TRANSACTION READ ONLY" if read_only else "START TRANSACTION")
    return statements


MYSQL = Dialect(
    name="mysql",
    style="mysql",
    marker="%s",
    escapes_percent=True,
    types=_TYPES,
    now_default="CURRENT_TIMESTAMP(6)",
    empty_insert="() VALUES ()",
    locks=True,
    classify=_classify,
    begin=_begin,
)


def connect(settings: DatabaseSettings, folder: Path) -> Any:
    try:
        import pymysql
    except ImportError:
        raise StartupError('MySQL needs its driver. Install the extra: pip install "vector2api[mysql]"') from None
    tls: dict[str, Any] | None = None
    if settings.tls != "off":
        # A non-empty dict: an empty one is false, and the driver would not use TLS.
        tls = {"check_hostname": True}
        if settings.ca:
            tls["ca"] = str(folder / settings.ca)
    try:
        return pymysql.connect(
            host=settings.host,
            port=settings.port,
            user=settings.user,
            password=settings.password.reveal() if settings.password else None,
            database=settings.name,
            ssl=tls,
            charset="utf8mb4",
            # Each statement commits on its own, unless the adapter starts a transaction.
            autocommit=True,
            # Rows matched by an UPDATE count, even when nothing changed. Versions need it.
            client_flag=pymysql.constants.CLIENT.FOUND_ROWS,
            # Double quotes name tables and columns, as in PostgreSQL. No backslash escapes.
            init_command="SET SESSION sql_mode = 'ANSI_QUOTES,STRICT_ALL_TABLES,NO_BACKSLASH_ESCAPES', "
            # A searched word such as "the" must be found, so no word is left out of the index.
            "SESSION innodb_ft_enable_stopword = 0",
        )
    except Exception:
        # The reason may name the host or the user, so it stays out of the message.
        raise StartupError("MySQL cannot be reached. Check host, port, user, password and TLS") from None


@contextlib.asynccontextmanager
async def open_mysql(settings: DatabaseSettings, folder: Path = Path()) -> AsyncIterator[SqlPort]:
    """Connects and closes at the end."""
    connection = await asyncio.to_thread(connect, settings, Path(folder))
    port = SqlPort(connection, MYSQL, "mysql")
    try:
        yield port
    finally:
        await port.close()
