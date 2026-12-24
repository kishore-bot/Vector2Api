"""Build typed views from the records returned by database adapters."""

import json
from datetime import UTC
from typing import Any

from vector2 import _native
from vector2.core.errors import DatabaseError
from vector2.core.types import Shape
from vector2.data.model import Meta
from vector2.data.port import codec
from vector2.data.view import Count, View, _Part


def _value(meta: Meta, name: str, shape: Shape, raw: Any) -> Any:
    if raw is None:
        if not shape.nullable:
            raise DatabaseError(f"column {name}: is NULL, but the field has no `| None`")
        return None

    sql_type = meta.columns[name].sql_type
    found = codec.from_sql(sql_type, raw)
    if shape.kind == "choice":
        if found not in shape.build:
            raise DatabaseError(f"column {name}: has a value outside its declared choice")
        return shape.build[found]
    if shape.kind in {"list", "object"}:
        # The same shape builder used by native PostgreSQL restores rich nested
        # values such as dates, UUIDs and decimals from their stored JSON form.
        text = json.dumps(found, default=codec.json_default, separators=(",", ":"))
        typed, problems = _native.check(shape, text)
        if problems:
            raise DatabaseError(f"column {name}: stored JSON does not fit its declared type")
        return typed
    if sql_type == "timestamptz":
        return found.astimezone(UTC)
    return found


def _item(part: _Part, row: dict[str, Any]) -> Any:
    shape = part.shape.item
    assert shape is not None and part.rows is not None and part.relation is not None
    if part.relation.only is not None:
        name, = part.columns
        return _value(part.rows, name, shape, row.get(name))
    fields = {
        field.name: _value(part.rows, field.name, field.shape, row.get(field.name))
        for field in shape.fields
    }
    return shape.build(**fields)


def answer(view: View, row: dict[str, Any] | None) -> Any:
    """Build the view from root fields and numbered relation results."""
    if row is None:
        return None
    values = {}
    for index, part in enumerate(view.parts):
        if part.relation is None:
            values[part.name] = _value(view.root, part.name, part.shape, row["root"].get(part.name))
        elif isinstance(part.relation, Count):
            values[part.name] = row[f"r{index}"]
        else:
            items = row[f"r{index}"]
            if len(items) > part.most:
                raise DatabaseError(
                    f"column {part.name}: has more than {part.most} rows. Read them in parts, or allow more with MaxLen"
                )
            values[part.name] = [_item(part, item) for item in items]
    return view.cls(**values)


def same_tenant(left: Meta, right: Meta) -> bool:
    """Whether a relationship connects two tenant-scoped models."""
    return left.tenant_name is not None and right.tenant_name is not None
