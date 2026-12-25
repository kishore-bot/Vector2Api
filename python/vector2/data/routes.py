"""The routes that a unit gets from its pages and queries, which need no marked
method: a page of a query, and a row by its key. The engine serves them without
Python where it can."""

import re
from collections.abc import Callable
from typing import Any

from vector2.core.errors import StartupError
from vector2.core.plan import Operation, Parameter, _join
from vector2.core.types import Shape
from vector2.core.unit import UNIT_LIMIT, UNIT_PATH, kebab
from vector2.core.graph import Graph
from vector2.data.db import Db
from vector2.data.page import filter_shape, plan_page
from vector2.data.row import WRITES, plan_row
from vector2.data.select import Select


def _page(graph: Graph, cls: type, name: str, select: Select[Any]) -> Operation:
    where = f"{cls.__name__}.{name}"
    mark = select.route
    path = _join(getattr(cls, UNIT_PATH), f"/{kebab(name)}" if mark.path is None else mark.path, where)
    if "{" in path:
        raise StartupError(f"{where}: a page has no {{...}} in its path. Use .filter(...) instead")
    plan = plan_page(select, where, mark.public)
    limit = Shape("int", min=1, max=select.largest)
    cursor = Shape("str", min=1, max=1024)
    query_params = [
        Parameter("limit", limit, True, select.size),
        Parameter("cursor", cursor, True, None),
        *(Parameter(f.name, filter_shape(select, f, where), True, None) for f in select.filters),
    ]
    limit_of_unit = vars(cls).get(UNIT_LIMIT)
    return Operation(
        name=where,
        method="GET",
        path=path,
        public=mark.public,
        allow=mark.allow,
        call=None,  # type: ignore[arg-type]
        is_async=False,
        streams=False,
        essential=mark.essential,
        gate=None if limit_of_unit is None else (list(graph.units).index(cls), limit_of_unit),
        path_params=[],
        query_params=query_params,
        body=None,
        sources=[],
        needs={},
        page=plan,
        rate=mark.rate,
        adaptive=mark.adaptive,
    )


def _row(graph: Graph, cls: type, name: str, select: Select[Any]) -> Operation:
    where = f"{cls.__name__}.{name}"
    mark = select.route
    writes = select.action in WRITES
    if writes and graph.cached_methods:
        # Their results would stay as they were after the write.
        raise StartupError(
            f"{where}: the app has @cached methods, which a write without Python would not clear. "
            "Write a @command instead"
        )
    settings = graph.config.database
    timeout = settings.transaction_timeout if settings is not None else Db.transaction_timeout
    plan = plan_row(select, where, mark.public, timeout)
    key = plan.key
    create = select.action == "create"
    default = "/" if create else f"/{{{key.name}}}"
    path = _join(getattr(cls, UNIT_PATH), default if mark.path is None else mark.path, where)
    found = re.findall(r"\{([^}]*)\}", path)
    if create and found:
        raise StartupError(f"{where}: a new row has no key yet, so its path has no {{...}}")
    if not create and found != [key.name]:
        raise StartupError(f"{where}: the path of .{select.action}() has {{{key.name}}}, the key, and no other {{...}}")
    limit_of_unit = vars(cls).get(UNIT_LIMIT)
    return Operation(
        name=where,
        method=plan.method,
        path=path,
        public=mark.public,
        allow=mark.allow,
        # The Python host calls it after a write, to clear what it keeps of the table.
        call=_clearing(graph, plan.table) if writes else None,  # type: ignore[arg-type]
        is_async=False,
        streams=False,
        essential=mark.essential,
        gate=None if limit_of_unit is None else (list(graph.units).index(cls), limit_of_unit),
        path_params=[] if create else [Parameter(key.name, key.shape, False, None)],
        query_params=[Parameter(field.name, field.shape, False, None) for field in plan.query],
        body=plan.body,
        sources=[],
        needs={},
        row=plan,
        rate=mark.rate,
        adaptive=mark.adaptive,
    )


def _clearing(graph: Graph, table: str) -> Callable[[], None]:
    """Clears the query cache of the worker for a table that the engine wrote."""

    def clear() -> None:
        node = graph.pages_db
        db = graph.values.get(node) if node is not None else None
        cache = getattr(db, "_cache", None)
        if cache is not None:
            cache.invalidate({table})

    return clear
