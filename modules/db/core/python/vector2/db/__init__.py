"""Database declarations of Vector2API: models, and the words of an `@db` function.

Each `@db` function is read once at startup (`prepare`) and becomes a plan that the
engine runs. Its Python body never runs for a request."""

from vector2 import _loop
from vector2.db import context, lock, once
from vector2.db.cached import cached
from vector2.db.decorator import db
from vector2.db.load import prepare
from vector2.db.markers import (
    Deleted, Encrypted, Index, NotPersonal, Person, Personal, Ref, Searchable, Sorted, Unique, key, now, version,
)
from vector2.db.model import Model
from vector2.db.results import Avg, CountRows, Max, Min, Page, Sum
from vector2.db.words_read import asc, count, desc, find, get, group, page
from vector2.db.view import Children, Count, Through, load  # noqa: E402  `load` replaces the submodule name
from vector2.db.words_write import add, change, check, optional, remove, save, set_many

# The engine calls `prepare(units)` at every start and enters `around` for each handler
# that reaches a module (through its unit, a service or a repo). The engine never imports this package.


def _prepare(units):
    """`prepare`, with the table of `once` in each database that a command needs it in."""
    prepare((*units, *once.classes()))


_loop.on_open.append(_prepare)
_loop.once_prepare.append(once.prepare)
_loop.once_claim.append(once.claim)
_loop.lock_check.append(lock.check)
_loop.lock_scope.append(lock.scope)
_loop.on_serve.append(once.start_sweeping)
_loop.on_end.append(once.stop_sweeping)
_loop.around.append(context.around)

__all__ = [
    "Avg", "Children", "Count", "CountRows", "Deleted", "Encrypted", "Index", "Max", "Min", "Model", "NotPersonal", "Page", "Person",
    "Personal", "Ref", "Searchable", "Sorted", "Sum", "Through", "Unique", "add", "asc", "cached", "change", "check", "count", "db", "desc", "find", "get", "group", "key", "load",
    "now", "optional", "page", "prepare", "remove", "save", "set_many", "version",
]
