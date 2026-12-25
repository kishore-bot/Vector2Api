"""What the data feature tells the core: the app's database, repositories, pages,
rows, cached methods and the query cache. Each answer is read by the core when
the app starts, so nothing here runs per request."""

import contextlib
import types
from collections.abc import AsyncIterator
from typing import TYPE_CHECKING, Any

from vector2.config.settings import FILE
from vector2.core.caching import cached_methods
from vector2.core.errors import StartupError
from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, loaded, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class DataPart(Part):
    turn = 10

    def provide(self, wanted: type, graph: Graph, need: str) -> Node | None:
        if is_class(wanted, "vector2.data.db", "Db"):
            return _database(wanted, graph, need)
        if self.exact(wanted):
            return _repo(wanted, graph, need)
        return None

    def exact(self, wanted: type) -> bool:
        # A custom repo must not stand in for Repo[Model], so only the exact type is given.
        if not loaded("data.repo"):
            return False
        from vector2.data.repo import is_repo

        return is_repo(wanted)

    def declare(self, graph: Graph) -> None:
        if not loaded("data.select"):
            return
        from vector2.data.page import pages_of

        for cls, node in graph.units.items():
            for name, _ in pages_of(cls):
                graph.pages_db = graph.find(_db_type(), f"{node.name}.{name}", "app")

    def start(self, graph: Graph) -> None:
        from vector2.data.cached import bind_cached

        for cls, node in graph.units.items():
            for name, method, mark in cached_methods(cls):
                where = f"{node.name}.{name}"
                if where in graph.cached_methods or len(graph.cached_methods) == 256:
                    raise StartupError("Declare up to 256 cached methods with distinct qualified names.")
                settings = graph.config.database
                maximum = settings.cache_max_ttl if settings is not None else 300
                if mark.ttl > maximum:
                    raise StartupError(f"{where}: set the cache TTL at or below {maximum:g}s.")
                unit = graph.values[node]
                bound = bind_cached(where, method, mark, unit, graph._method_cache, graph.events)
                try:
                    setattr(unit, name, bound)
                except AttributeError:
                    raise StartupError(f"{where}: the unit needs writable attributes to bind cached methods.") from None
                graph.cached_methods[where] = mark

    def open(self, graph: Graph, stack: contextlib.AsyncExitStack) -> None:
        if not graph.cached_methods:
            return
        from vector2.data.cache import QueryCache

        database = _database_value(graph)
        graph.cache = QueryCache(graph.config.database) if database is None else _bind_cache(graph, database[1])
        stack.push_async_callback(_close_cache, graph, database)
        for name, mark in graph.cached_methods.items():
            if mark.ttl > graph.cache.maximum:
                raise StartupError(f"{name}: set the cache TTL at or below {graph.cache.maximum:g}s.")

    def routes(self, graph: Graph, cls: type) -> list[tuple[str, Any, Any]]:
        if not loaded("data.select"):
            return []
        from vector2.data.page import pages_of
        from vector2.data.routes import _page, _row

        return [(name, _page if select.action is None else _row, select) for name, select in pages_of(cls)]

    def row_param(self, param: Any, hint: Any, placeholders: list[str]) -> tuple[str, Any] | None:
        place = _row_place(param, hint, placeholders)
        if place is None:
            return None
        from vector2.data.model import meta_of

        about = meta_of(hint)
        shape = next(field.shape for field in about._read[0] if field.name == about.key.name)
        return place, shape

    def body_check(self, param: Any, shape: Any, here: str) -> None:
        if model := _model_in(shape):
            from vector2.data.model import meta_of

            raise StartupError(
                f"{here}: a request cannot be a {model.__name__}, because then a client could set every "
                f"field of the table. Take a dataclass with the fields it may set, and use "
                f"{model.__name__}.of(...). To load a stored one, put {{{meta_of(model).key.name}}} in the path"
            )

    def check_type(self, base: type) -> None:
        from vector2.data.view import has_relations, view_of

        if has_relations(base):
            view_of(base)


def _db_type() -> type:
    from vector2.data.db import Db

    return Db


def _database(wanted: type, graph: Graph, need: str) -> Node:
    from vector2.data.db import open_db

    settings, folder = graph.config.database, graph.config.folder
    if settings is None:
        raise StartupError(f"{need}, so {FILE} needs [database] with name and user")

    async def database() -> AsyncIterator[Any]:
        async with open_db(settings, folder) as db:
            yield db

    return Node("Db", "function", wanted, "app", database)


def _repo(wanted: type, graph: Graph, need: str) -> Node:
    """A repository class that nobody listed: the app makes it, with the Db."""
    node = Node(wanted.__name__, "class", wanted, "app", wanted)
    node.needs["db"] = graph.find(_db_type(), need, "app")
    return node


def _database_value(graph: Graph) -> tuple[Node, Any] | None:
    if not loaded("data.db"):
        return None
    from vector2.data.db import Db

    return next(((node, value) for node, value in graph.values.items() if isinstance(value, Db)), None)


def _bind_cache(graph: Graph, db: Any) -> Any:
    from vector2.data.cache import QueryCache

    if db._cache is None:
        db._cache = QueryCache(graph.config.database)
    return db._cache


async def _close_cache(graph: Graph, database: tuple[Node, Any] | None) -> None:
    from vector2.data.cache import QueryCache

    cache = graph.cache
    assert cache is not None
    await cache.aclose()
    if database is not None:
        node, db = database
        if node.kind == "object" and db._cache is cache:
            db._cache = QueryCache(types.SimpleNamespace(
                cache_entries=cache.limit, cache_bytes=cache.budget, cache_max_ttl=cache.maximum,
            ))


def _row_place(param: Any, hint: object, placeholders: list[str]) -> str | None:
    """The part of the path with the key of a row: for `order: Order` it is `{id}`, `{order_id}` or `{order}`."""
    if not loaded("data.model"):
        return None
    from vector2.data.model import Model, meta_of

    if not isinstance(hint, type) or not issubclass(hint, Model) or hint is Model:
        return None
    key = meta_of(hint).key.name
    names = (f"{param.name}_{key}", param.name, key)
    return next((name for name in names if name in placeholders), None)


def _model_in(shape: Any) -> type | None:
    if not loaded("data.model"):
        return None
    from vector2.data.model import Model

    if isinstance(shape.build, type) and issubclass(shape.build, Model):
        return shape.build
    inner = [shape.item] if shape.item else [field.shape for field in shape.fields]
    return next(filter(None, map(_model_in, inner)), None)


register(DataPart())
