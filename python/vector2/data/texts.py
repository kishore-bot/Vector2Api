"""Keeps the SQL text of each kind of query, so that a request only collects its values.

Two queries are of one kind when they differ only in values. The key holds all that
decides the text: the model, the conditions with their order, whether a value is None,
the tenant and soft-delete conditions, the sorts and the lock.
"""

from collections.abc import Callable, Hashable
from typing import Any

from vector2.data.select import Condition, Place, Select

# Kinds of queries that one process keeps. The oldest goes first.
MOST_TEXTS = 512
# A longer text is built each time, so the texts stay below 2 MB.
LONGEST = 4000

_texts: dict[tuple[Any, ...], str] = {}


def sql_of(
    places: Callable[[list[Any]], Place], kind: Hashable, select: Select[Any], render: Callable[[Place], str],
    *, parts: tuple[Condition, ...] = (), last: tuple[Any, ...] = (),
) -> tuple[str, list[Any]]:
    """The text that `render` writes, and its values. `parts` are conditions that
    come before those of the query, `last` are values that come after them."""
    key: list[Any] = [kind, select.model, select.locking, len(parts), len(select.conditions)]
    values: list[Any] = []
    known = all(condition.outline(key, values) for condition in (*parts, *select.conditions))
    if known:
        key.extend((sort.column.name, sort.down) for sort in select.sorts)
        values.extend(last)
        found = tuple(key)
        if (sql := _texts.get(found)) is not None:
            return sql, values
    written: list[Any] = []
    sql = render(places(written))
    # An outline that does not fit its text would bind wrong values later, so it is not kept.
    if known and len(sql) <= LONGEST and _same(values, written):
        if len(_texts) >= MOST_TEXTS:
            _texts.pop(next(iter(_texts)), None)
        _texts[found] = sql
    return sql, written


def _same(values: list[Any], written: list[Any]) -> bool:
    return len(values) == len(written) and all(
        a is b or (type(a) is type(b) is str and a == b) for a, b in zip(values, written, strict=True)
    )
