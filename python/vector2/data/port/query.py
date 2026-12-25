"""The conditions of a `Select`, written for SQLite and MySQL.

`Select.render` in `vector2.data.select` writes PostgreSQL (`= ANY(...)`,
`IS DISTINCT FROM`), so these adapters render the same condition objects
here. Values pass through `codec.to_sql` and become parameters.
"""

from collections.abc import Callable
from typing import Any

from vector2.data.model import quoted
from vector2.data.port import codec
from vector2.data.select import Both, Compare, Condition, In, Like, Not, Search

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
        if _sorted_as_text(about, style):
            places = [place(codec.sort_key(value)) for value in condition.values]
            return f"{_sort_expr(condition.column.name)} IN ({', '.join(places)})"
        places = [place(codec.to_sql(about.sql_type, value, style)) for value in condition.values]
        return f"{quoted(condition.column.name)} IN ({', '.join(places)})"
    if isinstance(condition, Like):
        text = condition.text.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        value = place(condition.before + text + condition.after)
        if condition.fold:
            # LOWER on both sides: SQLite folds ASCII only, MySQL follows the column's collation.
            return f"LOWER({quoted(condition.column.name)}) LIKE LOWER({value}) {_ESCAPE}"
        return f"{quoted(condition.column.name)} LIKE {value} {_ESCAPE}"
    if isinstance(condition, Search):
        if not condition.words:
            return "1 = 0"
        if style == "sqlite":
            return f"vector2_search({quoted(condition.column.name)}, {place(' '.join(condition.words))})"
        return _match(condition, place)
    if isinstance(condition, Both):
        left = render(condition.left, place, style, null_safe_not_equal)
        right = render(condition.right, place, style, null_safe_not_equal)
        return f"({left} {condition.word} {right})"
    if isinstance(condition, Not):
        # NULL means unknown, and "not unknown" is unknown again, as in PostgreSQL.
        return f"({render(condition.inner, place, style, null_safe_not_equal)}) IS NOT TRUE"
    raise TypeError(f"{type(condition).__name__} is not a condition this database supports")


def rank(search: Search, place: Place, style: str) -> str:
    """The ORDER BY part of a ranked search: the best first."""
    if style == "sqlite":
        return f"vector2_rank({quoted(search.column.name)}, {place(' '.join(search.words))}) DESC"
    return f"{_match(search, place)} DESC"


def _match(search: Search, place: Place) -> str:
    """MySQL. It does not index words of one or two letters, so they are left out."""
    words = " ".join(f"+{word}" for word in search.words if len(word) >= 3)
    return f"MATCH({quoted(search.column.name)}) AGAINST ({place(words)} IN BOOLEAN MODE)"


def _sorted_as_text(about: Any, style: str) -> bool:
    """A decimal on SQLite is compared by its sort key, so the order and equality are the number's."""
    return about.sql_type == "numeric" and style == "sqlite"


def _sort_expr(column: str) -> str:
    return f"vector2_sort({quoted(column)})"


def _compare(condition: Compare, place: Place, style: str, null_safe_not_equal: Callable[[str, str], str]) -> str:
    name = quoted(condition.column.name)
    if condition.value is None:
        return f"{name} IS {'NOT ' if condition.sign == '<>' else ''}NULL"
    about = condition.column.model.__vector_model__.columns[condition.column.name]
    if about.is_json:
        raise TypeError(f"{condition.column!r} is stored as JSON, so it cannot be compared. Use db.sql")
    if _sorted_as_text(about, style):
        # Old 0.2.0 rows ("12.50") and new rows ("12.5") have one sort key, so both match.
        value = place(codec.sort_key(condition.value))
        expr = _sort_expr(condition.column.name)
        if condition.sign == "<>" and about.nullable:
            return null_safe_not_equal(expr, value)
        return f"{expr} {condition.sign} {value}"
    value = place(codec.to_sql(about.sql_type, condition.value, style))
    if condition.sign == "<>" and about.nullable:
        # In Python None is not 5. SQL would leave such a row out.
        return null_safe_not_equal(name, value)
    return f"{name} {condition.sign} {value}"
