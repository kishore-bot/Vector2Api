"""Values in the form each database stores them, and back again.

`style` is "sqlite", "mysql", "mongo" or "neo4j". Times are kept as timezone-aware
datetimes in the program. SQLite keeps them as ISO text with an offset, MySQL
as UTC without an offset, MongoDB as its own UTC datetime, Neo4j as fixed UTC text.
"""

import dataclasses
import json
import uuid
from datetime import UTC, date, datetime, time
from decimal import Decimal
from enum import Enum
from typing import Any

from vector2.core.errors import Invalid


def json_default(value: object) -> Any:
    """What JSON may hold: dataclasses, times, UUIDs, decimals and enums."""
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return dataclasses.asdict(value)
    if isinstance(value, datetime | date):
        return value.isoformat()
    if isinstance(value, uuid.UUID | Decimal):
        return str(value)
    if isinstance(value, Enum):
        return value.value
    raise TypeError(f"{type(value).__name__} cannot be stored as JSON")


def to_sql(sql_type: str, value: Any, style: str) -> Any:
    """The value of one column, ready for the driver."""
    if value is None:
        return None
    if sql_type == "jsonb":
        text = json.dumps(value, default=json_default, separators=(",", ":"))
        return json.loads(text) if style == "mongo" else text
    if sql_type == "timestamptz":
        if not isinstance(value, datetime) or value.tzinfo is None:
            raise Invalid("a time needs a time zone, such as datetime.now(UTC)")
        if style == "mysql":
            return value.astimezone(UTC).replace(tzinfo=None)
        if style == "mongo":
            return value.astimezone(UTC)
        if style == "neo4j":
            # Fixed UTC text with microseconds: it sorts in time order and reads back exactly.
            return value.astimezone(UTC).isoformat(timespec="microseconds")
        return value.isoformat()
    if sql_type == "date":
        if style in ("sqlite", "neo4j"):
            return value.isoformat()
        if style == "mongo":
            return datetime.combine(value, time(), tzinfo=UTC)
        return value
    if sql_type == "uuid":
        return str(value)
    if sql_type == "numeric":
        return value if style == "mysql" else str(value)
    return value


def plain(value: Any, style: str) -> Any:
    """A value that a t-string gives, which has no column type."""
    if isinstance(value, datetime):
        return to_sql("timestamptz", value, style)
    if isinstance(value, date):
        return to_sql("date", value, style)
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, Decimal):
        return value if style == "mysql" else str(value)
    if isinstance(value, list | dict | tuple):
        return to_sql("jsonb", value, style)
    return value


def from_sql(sql_type: str, value: Any) -> Any:
    """The program's value of one column. JSON comes back as plain lists and dicts."""
    if value is None:
        return None
    match sql_type:
        case "boolean":
            return bool(value)
        case "bigint":
            return int(value)
        case "double precision":
            return float(value)
        case "text":
            return str(value)
        case "date":
            if isinstance(value, datetime):
                return value.date()
            if isinstance(value, date):
                return value
            return date.fromisoformat(str(value)[:10])
        case "timestamptz":
            if isinstance(value, str):
                value = datetime.fromisoformat(value)
            if value.tzinfo is None:
                value = value.replace(tzinfo=UTC)
            return value
        case "uuid":
            return value if isinstance(value, uuid.UUID) else uuid.UUID(str(value))
        case "numeric":
            return value if isinstance(value, Decimal) else Decimal(str(value))
        case "jsonb":
            return json.loads(value) if isinstance(value, str | bytes) else value
    return value
