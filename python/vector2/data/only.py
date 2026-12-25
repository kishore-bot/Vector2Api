"""Applies the `only` rules of a route to everything it reads and writes.

A rule such as `Order.owner == user.user_id` is kept on the request. Every method
of `Db` that finds rows adds it, for all databases, because the methods are
wrapped here and not in each adapter. What cannot be filtered is refused:
SQL by hand, graph paths, and the children of a view.
"""

import functools
import inspect
from typing import Any

from vector2.core.errors import DatabaseError, NotFound
from vector2.data import batch
from vector2.data.model import meta_of
from vector2.data.select import Select
from vector2.data.tenant import is_unscoped


def active() -> dict[type, Any] | None:
    """The filters of the running request, if it has any."""
    request = batch.request()
    if request is None or not request.only or is_unscoped():
        return None
    return request.only


def _refused(what: str) -> DatabaseError:
    return DatabaseError(
        f"{what} cannot apply the `only` rules of this route. Read with all, first, get, find or count, "
        "or give the rule a method `allow` instead"
    )


def _by_key(model: type, key: object) -> Select[Any]:
    return Select(model).where(getattr(model, meta_of(model).key.name) == key)


async def _must_see(db: Any, model: type, key: object) -> None:
    if await db.first(_by_key(model, key)) is None:
        raise NotFound(f"there is no such {model.__name__}")


def _reading(plain):
    """all, first, count, counts: one more condition."""

    @functools.wraps(plain)
    def read(self, select, *args, **options):
        found = active()
        if found is not None:
            model = select.model if isinstance(select, Select) else select
            if (condition := found.get(model)) is not None:
                select = (select if isinstance(select, Select) else Select(model)).where(condition)
        return plain(self, select, *args, **options)

    return read


def _finding(plain):
    async def filtered(self, model, key, lock):
        # The lock first, so that the row cannot change between the check and the use.
        if lock and await plain(self, model, key, lock=True) is None:
            return None
        return await self.first(_by_key(model, key))

    @functools.wraps(plain)
    def find(self, model, key, *, lock=False, fresh=False):
        found = active()
        if found is not None and model in found:
            return filtered(self, model, key, lock)
        return plain(self, model, key, lock=lock, fresh=fresh)

    return find


def _writing(plain):
    """update and delete, which take the row."""

    async def filtered(self, row, changes):
        await _must_see(self, type(row), getattr(row, meta_of(type(row)).key.name))
        return await plain(self, row, **changes)

    @functools.wraps(plain)
    def write(self, row, **changes):
        found = active()
        if found is not None and type(row) in found:
            return filtered(self, row, changes)
        return plain(self, row, **changes)

    return write


def _changing(plain):
    async def filtered(self, model, key, changes):
        await _must_see(self, model, key)
        return await plain(self, model, key, *changes)

    @functools.wraps(plain)
    def change(self, model, key, *changes):
        found = active()
        if found is not None and model in found:
            return filtered(self, model, key, changes)
        return plain(self, model, key, *changes)

    return change


def _saving(plain):
    @functools.wraps(plain)
    def save_by(self, row, *columns):
        found = active()
        if found is not None and type(row) in found:
            # Insert or update cannot both be checked and atomic.
            raise _refused("db.save_by")
        return plain(self, row, *columns)

    return save_by


def _setting(plain):
    async def filtered(self, model, column, values, options):
        for key in values:
            await _must_see(self, model, key)
        return await plain(self, model, column, values, **options)

    @functools.wraps(plain)
    def set_many(self, model, column, values, **options):
        found = active()
        if found is not None and model in found:
            return filtered(self, model, column, values, options)
        return plain(self, model, column, values, **options)

    return set_many


def _counting(plain):
    @functools.wraps(plain)
    def counts_of(self, ref, key, *conditions):
        if active() is not None:
            from vector2.data.database.checks import counts_apart

            # Two filtered reads instead of one statement.
            return counts_apart(self, ref, key, conditions)
        return plain(self, ref, key, *conditions)

    return counts_of


def _viewing(plain):
    async def filtered(self, view, key, found):
        if view.root.cls in found and await self.first(_by_key(view.root.cls, key)) is None:
            return None
        return await plain(self, view, key)

    @functools.wraps(plain)
    def load(self, view, key):
        found = active()
        if found is None:
            return plain(self, view, key)
        if any(meta.cls in found for meta in view.metas[1:]):
            raise _refused(f"db.load of {view.cls.__name__}")
        return filtered(self, view, key, found)

    return load


def _refusing(what: str):
    def wrap(plain):
        @functools.wraps(plain)
        def refuse(self, *args, **options):
            if active() is not None:
                raise _refused(what)
            return plain(self, *args, **options)

        return refuse

    return wrap


_WRAPPERS = {
    "all": _reading, "first": _reading, "count": _reading, "counts": _reading, "_grouped": _reading,
    "find": _finding, "save_by": _saving, "update": _writing, "delete": _writing, "change": _changing, "set_many": _setting,
    "counts_of": _counting, "_load_view": _viewing,
    "reach": _refusing("db.reach"), "_handwritten": _refusing("db.sql"),
}


def filtered[T: type](cls: T) -> T:
    """Goes on `Db` and on each adapter that writes these methods anew."""
    for name, wrap in _WRAPPERS.items():
        if name in vars(cls):
            setattr(cls, name, inspect.markcoroutinefunction(wrap(vars(cls)[name])))
    return cls
