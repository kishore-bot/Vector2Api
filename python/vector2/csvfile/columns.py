"""The columns of a CSV file: the fields of a row class."""

import dataclasses

from vector2.core.errors import StartupError
from vector2.core.types import FieldShape, shape_of

# What one cell can hold.
_FLAT = ("bool", "int", "float", "str", "date", "datetime", "uuid", "decimal", "choice")


def columns_of(row: type) -> tuple[FieldShape, ...]:
    if not (isinstance(row, type) and dataclasses.is_dataclass(row)):
        raise StartupError(f"a CSV row is a dataclass, not {row!r}")
    fields = shape_of(row, row.__name__).fields
    if not fields:
        raise StartupError(f"{row.__name__} has no field, so a CSV file of it has no column")
    for field in fields:
        if field.shape.kind not in _FLAT:
            raise StartupError(f"{row.__name__}.{field.name}: one CSV cell cannot hold a {field.shape.kind}")
    return fields
