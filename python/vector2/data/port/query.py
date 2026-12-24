"""The conditions of a `Select`, written for SQLite and MySQL.

`Select.render` in `vector2.data.select` writes PostgreSQL (`= ANY(...)`,
`IS DISTINCT FROM`), so these adapters render the same condition objects
here. Values pass through `codec.to_sql` and become parameters.
"""

from collections.abc import Callable
from typing import Any

from vector2.data.model import quoted
from vector2.data.port import codec
from vector2.data.select import Both, Compare, Condition, In, Like, Not

# Takes a value, adds it to the statement, and returns its place.
type Place = Callable[[Any], str]

# A backslash escapes `%`, `_` and itself in LIKE. Both SQLite and MySQL
# (with NO_BACKSLASH_ESCAPES, see the mysql module) read this text as one backslash.
_ESCAPE = "ESCAPE '\\'"


def render(condition: Condition, place: Place, style: str, null_safe_not_equal: Callable[[str, str], str]) -> str:
    """The SQL of one condition. Raises TypeError for a condition this adapter does not know."""
    if isinstance(condition, Compare):
        return _compare(condition, place, style, null_safe_not_equal)
    if isinstance(condition, In):
        about = condition.column.model.__vector_model__.columns[condition.column.name]
        if not condition.values:
            return "1 = 0"
        places = [place(codec.to_sql(about.sql_type, value, style)) for value in condition.values]
        return f"{quoted(condition.column.name)} IN ({', '.join(places)})"
    if isinstance(condition, Like):
        text = condition.text.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        return f"{quoted(condition.column.name)} LIKE {place(condition.before + text + condition.after)} {_ESCAPE}"
    if isinstance(condition, Both):
        left = render(condition.left, place, style, null_safe_not_equal)
        right = render(condition.right, place, style, null_safe_not_equal)
        return f"({left} {condition.word} {right})"
    if isinstance(condition, Not):
        # NULL means unknown, and "not unknown" is unknown again, as in PostgreSQL.
        return f"({render(condition.inner, place, style, null_safe_not_equal)}) IS NOT TRUE"
    raise TypeError(f"{type(condition).__name__} is not a condition this database supports")


def _compare(condition: Compare, place: Place, style: str, null_safe_not_equal: Callable[[str, str], str]) -> str:
    name = quoted(condition.column.name)
    if condition.value is None:
        return f"{name} IS {'NOT ' if condition.sign == '<>' else ''}NULL"
    about = condition.column.model.__vector_model__.columns[condition.column.name]
    if about.is_json:
        raise TypeError(f"{condition.column!r} is stored as JSON, so it cannot be compared. Use db.sql")
    if about.sql_type == "numeric" and style == "sqlite" and condition.sign not in ("=", "<>"):
        raise TypeError(
            f"{condition.column!r} is a decimal, stored as text on SQLite, so {condition.sign} would "
            "compare wrongly. Use an integer field, or filter in code"
        )
    value = place(codec.to_sql(about.sql_type, condition.value, style))
    if condition.sign == "<>" and about.nullable:
        # In Python None is not 5. SQL would leave such a row out.
        return null_safe_not_equal(name, value)
    return f"{name} {condition.sign} {value}"
