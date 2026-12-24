"""Field rules checked in Python, for the ports whose database has no CHECK here (MongoDB, Neo4j).

The rules come from the model: Range, MinLen, MaxLen and choices, as `ColumnMeta.limits`.
A failed rule is `Invalid` with the message PostgreSQL gives for its CHECK. A rule
that cannot be read raises `DatabaseError`, so it never passes silently.
"""

from typing import Any

from vector2.core.errors import DatabaseError, Invalid
from vector2.core.types import MAX_TEXT_BYTES
from vector2.data.model import ColumnMeta, Meta


def _unreadable(column: ColumnMeta) -> DatabaseError:
    return DatabaseError(
        f"{column.name}: this field has a rule this database cannot check. "
        "Use a PostgreSQL database for it"
    )


def check_values(meta: Meta, values: dict[str, Any]) -> None:
    """Raises `Invalid` for the first value that breaks its field's rule. Nulls are not checked."""
    for name, value in values.items():
        column = meta.columns[name]
        if value is not None and column.checks:
            check_value(column, value)


def check_value(column: ColumnMeta, value: Any) -> None:
    if not column.limits:
        raise _unreadable(column)
    for kind, bound in column.limits:
        try:
            holds = _holds(kind, bound, value)
        except TypeError:
            raise DatabaseError(
                f"{column.name}: the rule cannot be checked for this value"
            ) from None
        if not holds:
            raise Invalid(f"{column.name}: the value is not allowed")


def _holds(kind: str, bound: Any, value: Any) -> bool:
    if kind == "choice":
        return value in bound
    if kind == "min":
        return value >= bound
    if kind == "max":
        return value <= bound
    if kind in ("min_chars", "max_chars"):
        if not isinstance(value, str):
            raise TypeError(kind)
        if len(value.encode("utf-8")) > MAX_TEXT_BYTES:
            return False
        return len(value) >= bound if kind == "min_chars" else len(value) <= bound
    raise DatabaseError(f"unknown field rule {kind!r}")


def change_window(
    column: ColumnMeta, up: bool, by: float
) -> list[tuple[str, int | float]]:
    """The bounds the value must have BEFORE a change, so that it obeys the rules AFTER it.

    Each is (">=", number) or ("<=", number). Used in the same filter that writes the change,
    so a value that would break a rule is never written. Only Range rules can be turned into
    bounds; a choice or length rule on a changed field is refused.
    """
    if column.checks and not column.limits:
        raise _unreadable(column)
    shift = by if up else -by
    window: list[tuple[str, int | float]] = []
    for kind, bound in column.limits:
        if kind == "min":
            window.append((">=", bound - shift))
        elif kind == "max":
            window.append(("<=", bound - shift))
        else:
            raise DatabaseError(
                f"{column.name}: a change cannot check a {kind.replace('_', ' ')} rule. "
                "Use a PostgreSQL database for it"
            )
    return window


def explain_change(meta: Meta, row: Any, changes: tuple[Any, ...]) -> None:
    """Called when a change wrote nothing although the row exists. Raises `Invalid` if the new value breaks a rule."""
    for change in changes:
        column = meta.columns[change.column.name]
        current = getattr(row, column.name)
        if column.checks and current is not None:
            check_value(
                column, current + change.by if change.up else current - change.by
            )
