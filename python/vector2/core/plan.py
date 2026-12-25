"""Compiles units into routes once, at startup. Every mistake in the wiring is
reported here, with the place and the fix."""

import dataclasses
import functools
import inspect
import re
import sys
import typing
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from typing import Any

from vector2.core.answers import check_answer
from vector2.core.contract import _event_context
from vector2.core.errors import StartupError
from vector2.core.reply import Reply, Request, as_reply
from vector2.core.route_limits import AdaptiveLimit, Rate
from vector2.core.graph import CALLER, Graph, Node
from vector2.core.parts import is_class, loaded
lazy from vector2.data import batch
lazy from vector2.data.db import Db
lazy from vector2.data.model import Model, meta_of
lazy from vector2.data.page import filter_shape, pages_of, plan_page
lazy from vector2.data.row import WRITES, plan_row
lazy from vector2.data.select import Select
from vector2.runtime.stream import streaming
from vector2.core.idempotency import route
lazy from vector2.data.tx import transactional
from vector2.core.types import Shape, accepts, hints, shape_of, type_name
from vector2.core.unit import (
    COMMAND_METHODS,
    OPERATION_MARK,
    READ_METHODS,
    UNIT_LIMIT,
    UNIT_PATH,
    Caller,
    ClientAddress,
    Inject,
    OperationMark,
    kebab,
)

if typing.TYPE_CHECKING:
    from vector2.data.page import PagePlan
    from vector2.data.row import RowPlan


@dataclass(frozen=True, slots=True)
class Parameter:
    """Read by the Rust side."""

    name: str
    shape: Shape
    optional: bool
    default: Any


@dataclass(frozen=True, slots=True)
class Operation:
    """Read by the Rust side."""

    name: str
    method: str
    path: str
    public: bool
    call: Callable
    is_async: bool
    streams: bool
    essential: bool
    # Number of the unit, and how many requests it takes at once.
    gate: tuple[int, int] | None
    path_params: list[Parameter]
    query_params: list[Parameter]
    body: Shape | None
    sources: list[tuple[str, int]]
    # Not read by Rust: what `Inject[...]` parameters get.
    needs: dict[str, Node]
    # A page that the engine serves without Python. Then `call` is None.
    page: "PagePlan | None" = None
    # One row by its key, which the engine serves without Python. See `native`.
    row: "RowPlan | None" = None
    # A GET answer carries an ETag, and a request that has it gets 304.
    etag: bool = False
    # Set for a `client: ClientAddress` parameter. The engine calls it with the address.
    client_type: object = None
    # `call` gets one `Again`, which makes the arguments, as often as needed.
    fresh: bool = False
    # Reads an `Idempotency-Key`.
    keyed: bool = False
    allow: str | None = None
    # For `vector explain`: the transaction isolation, the options with their sources,
    # whether MCP may use it, and the middleware labels.
    isolation: str = "read committed"
    rules: tuple = ()
    mcp: bool = True
    middleware: tuple[str, ...] = ()
    # False: a POST that runs without a transaction, so it holds no connection during a model call.
    transactional: bool = True
    # A POST that changes no application data, so MCP may call it as a read.
    mcp_read: bool = False
    # A `@raw` route. Its call takes the request parts first, then the caller when it is not public.
    raw: bool = False
    # Rust passes the request parts as the first argument of `call`.
    request: bool = False
    # The `Reply` class, for an operation that may return one. None for the others.
    reply_type: object = None
    # Headers and body of a route that always answers the same, such as `/openapi.json`.
    # The engine answers it without Python, so `call` is None.
    fixed: tuple[tuple[tuple[str, str], ...], bytes] | None = None
    rate: Rate | None = None
    adaptive: AdaptiveLimit | None = None

    @property
    def rate_spec(self) -> tuple[int, int] | None:
        return self.rate._spec() if self.rate is not None else None

    @property
    def adaptive_spec(self) -> tuple[int, int, int] | None:
        return self.adaptive._spec() if self.adaptive is not None else None

    @property
    def native(self) -> bool:
        """The engine answers it alone: a page, a row by its key, or a fixed answer."""
        return self.page is not None or self.row is not None or self.fixed is not None


def untransacted(call):
    """A POST outside a transaction. The engine passes its arguments and `Idempotency-Key` in an `Again`."""

    async def run(again):
        with route(again.key):
            return await call(*again())

    return run


def compile_units(graph: Graph) -> list[Operation]:
    operations = []
    taken: dict[tuple[str, str], str] = {}
    policy = None
    if "vector2.authz.roles" in sys.modules:  # else the app cannot have an Access
        from vector2.authz.guard import policy_of

        policy = graph.policy = policy_of(graph)
    for cls in graph.units:
        found = [(name, _maker(mark), mark) for name, mark in _marked(cls)]
        if loaded("data.select"):
            found += [(name, _page if select.action is None else _row, select) for name, select in pages_of(cls)]
        for name, make, mark in found:
            operation = make(graph, cls, name, mark)
            # `{id}` and `{name}` match the same requests.
            place = (operation.method, re.sub(r"\{[^}]*\}", "{}", operation.path))
            if other := taken.get(place):
                raise StartupError(
                    f"{operation.name} and {other} both serve {operation.method} {operation.path}. "
                    "Give one of them another path."
                )
            taken[place] = operation.name
            allow = getattr(mark, "route", mark).allow
            if policy is not None or type(allow) not in (str, type(None)):
                from vector2.authz.guard import check

                operation = check(policy, operation, allow, cls.__module__.startswith("vector2."))
            operations.append(operation)
    if policy is not None:
        policy.finish()
        operations = [_default_rate(operation, policy.access._rate) for operation in operations]
    return operations


def _default_rate(operation: Operation, rate: Rate | None) -> Operation:
    """The rate of `Access`. A route that must answer under overload, such as a health check, has none."""
    if rate is None or operation.rate is not None or operation.essential:
        return operation
    return dataclasses.replace(operation, rate=rate)


def _maker(mark: OperationMark) -> Callable:
    if mark.webhook is not None:
        return _webhook_operation
    return _raw_operation if mark.raw else _operation


def _webhook_operation(graph: Graph, cls: type, name: str, mark: OperationMark) -> Operation:
    from vector2.webhooks.route import operation

    return operation(graph, cls, name, mark, _join(getattr(cls, UNIT_PATH), mark.path, f"{cls.__name__}.{name}"))


def _marked(cls: type) -> list[tuple[str, OperationMark]]:
    marks = []
    for name in dir(cls):
        member = inspect.getattr_static(cls, name)
        mark = getattr(getattr(member, "__func__", member), OPERATION_MARK, None)
        if mark is not None:
            marks.append((name, mark))
    return marks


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
    settings = graph._config.database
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


# Handlers


def _etag(mark: OperationMark, method: str, where: str) -> bool:
    if mark.etag and method != "GET":
        raise StartupError(f"{where}: etag=True needs a GET route, and this one is {method}")
    return mark.etag


def _operation(graph: Graph, cls: type, name: str, mark: OperationMark) -> Operation:
    function = inspect.getattr_static(cls, name)
    where = f"{cls.__name__}.{name}"
    if not inspect.isfunction(function):
        raise StartupError(f"{where}: @query, @command or @contract must be the top decorator of a method")
    if inspect.isgeneratorfunction(function):
        raise StartupError(f"{where}: a handler cannot yield. Use @stream and async def.")
    if inspect.isasyncgenfunction(function) and not mark.streams:
        raise StartupError(f"{where}: a handler returns one value, it cannot yield. Use @stream.")
    path = _join(getattr(cls, UNIT_PATH), mark.path, where)
    placeholders = re.findall(r"\{([^}]*)\}", path)
    found = hints(function, where)
    check_answer(found, where)
    path_params: dict[str, Parameter] = {}
    query_params: list[Parameter] = []
    body: Shape | None = None
    sources: list[tuple[str, int]] = []
    client_type = None
    needs: dict[str, Node] = {}
    # What the handler gets, in its own order: a source, or an injected node.
    slots: list[int | Node] = []
    takes_request = False
    # Rows to load before the handler, and the class of the body. See `vector2.authz.guard`.
    rows: list[tuple[int, type[Model]]] = []
    body_class: tuple[int, type] | None = None
    for param in list(inspect.signature(function).parameters.values())[1:]:
        here = f"{where}({param.name})"
        if param.kind is not param.POSITIONAL_OR_KEYWORD:
            raise StartupError(f"{here}: use plain parameters, without *, ** or /")
        if param.name not in found:
            raise StartupError(f"{here} needs a type, such as {param.name}: int")
        hint = found[param.name]
        if hint is Request:
            if slots or mark.streams:
                raise StartupError(f"{here}: request: Request is the first parameter, and not of a stream")
            takes_request = True
            slots.append(len(sources))
            sources.append(("request", 0))
            continue
        if typing.get_origin(hint) is Inject:
            (wanted,) = typing.get_args(hint)
            needs[param.name] = graph.ask(wanted, here, cls.__module__)
            slots.append(needs[param.name])
            continue
        if provider := graph.provider_of(hint):
            # Without this a client could send the value in the body.
            raise StartupError(
                f"{here} is a {type_name(hint)}, which {provider.name} provides. "
                f"Write {param.name}: Inject[{type_name(hint)}]."
            )
        slots.append(len(sources))
        if hint is Caller:
            if mark.public:
                raise StartupError(f"{here}: a public handler has no caller")
            sources.append(("caller", 0))
            continue
        if hint is ClientAddress:
            client_type = ClientAddress
            sources.append(("client", 0))
            continue
        if place := _row_place(param, hint, placeholders):
            about = meta_of(hint)
            shape = next(field.shape for field in about._read[0] if field.name == about.key.name)
            path_params.setdefault(place, Parameter(place, shape, False, None))
            rows.append((len(sources), hint))
            sources.append(("path", placeholders.index(place)))
            continue
        shape = shape_of(hint, here)
        if shape.is_body and param.name not in placeholders:
            _check_body(param, shape, body, mark, here)
            body = shape
            body_class = (len(sources), hint)
            sources.append(("body", 0))
            continue
        parameter = _parameter(param, shape, here)
        if param.name in placeholders:
            if parameter.optional:
                raise StartupError(f"{here} is part of the path and cannot have a default")
            path_params[param.name] = parameter
            sources.append(("path", placeholders.index(param.name)))
        else:
            sources.append(("query", len(query_params)))
            query_params.append(parameter)
    if len(set(placeholders)) != len(placeholders):
        raise StartupError(f"{where}: {path} uses the same name twice")
    for placeholder in placeholders:
        if placeholder not in path_params:
            raise StartupError(f"{where}: {path} has {{{placeholder}}}, but no such parameter")
    call, is_async = getattr(graph.values[graph.units[cls]], name), inspect.iscoroutinefunction(function)
    if takes_request:
        call = _with_request(call, is_async)
    if mark.streams:
        call, is_async = streaming(call, where), True
    if needs:
        caller_at = None
        if _reaches_caller(needs.values()):
            if mark.public:
                raise StartupError(f"{where}: a public handler has no caller, but a provider needs it")
            if ("caller", 0) not in sources:
                sources.append(("caller", 0))
            caller_at = sources.index(("caller", 0))
        if mark.streams:
            # Rust passes the sink after all other values.
            slots.append(len(sources))
        call, is_async = graph.bind(where, call, is_async, slots, caller_at)
    guard = None
    if rows or graph.policy is not None:
        from vector2.authz.guard import guard_of, guarded

        writes = mark.method in COMMAND_METHODS and mark.transactional
        guard = guard_of(graph, graph.policy, where, mark, rows, body_class, writes)
        if guard is not None:
            alone = guard.needs_caller and ("caller", 0) not in sources
            if alone:
                sources.append(("caller", 0))
            caller_at = sources.index(("caller", 0)) if ("caller", 0) in sources else None
            call, is_async = guarded(graph, guard, where, call, is_async, caller_at, alone), True
    # A read with a body is served with QUERY (RFC 10008). It stays a read.
    method = "QUERY" if mark.method == "GET" and body is not None else mark.method
    fresh = method not in READ_METHODS and is_async and not mark.streams
    if mark.idempotent and not fresh:
        raise StartupError(f"{where}: an idempotent command is an async def")
    if mark.idempotent and getattr(function, "__vector_paid__", False):
        # A stored answer would be served again without a payment.
        raise StartupError(f"{where}: a paid command cannot be idempotent. Take idempotent=True off")
    if mark.idempotent and mark.public:
        # Without a caller all clients would share one space of keys.
        raise StartupError(f"{where}: an idempotent command cannot be public")
    events = graph.events
    if is_async and events is not None:
        call = _event_context(call, events, where, fresh)
    if is_async and graph.cached_methods:
        from vector2.core.caching import cache_context

        call = cache_context(call, graph._method_cache)
    if is_async and (guard is not None or events is not None or graph.cached_methods
                     or _uses_db([graph.units[cls], *needs.values()])):
        extra = not mark.public and ("caller", 0) not in sources
        if extra:
            sources.append(("caller", 0))
        caller_at = None if mark.public else sources.index(("caller", 0))
        call = batch.handler(call, where, caller_at, mark.public, extra, mark.replica, mark.streams)
    if fresh and mark.transactional:
        keys = graph.keys_db if mark.idempotent else None
        keys_of = None if keys is None else (lambda: graph.values[keys])
        call = transactional(call, where, mark.isolation, keys_of)  # type: ignore[arg-type]
    elif fresh:
        call = untransacted(call)
    limit = vars(cls).get(UNIT_LIMIT)
    return Operation(
        name=where,
        method=method,
        path=path,
        public=mark.public,
        allow=mark.allow,
        call=call,
        is_async=is_async,
        streams=mark.streams,
        essential=mark.essential,
        gate=None if limit is None else (list(graph.units).index(cls), limit),
        path_params=[path_params[p] for p in placeholders],
        query_params=query_params,
        body=body,
        sources=sources,
        needs=needs,
        request=takes_request,
        fresh=fresh,
        keyed=mark.idempotent or (fresh and not mark.transactional),
        isolation=mark.isolation,
        transactional=mark.transactional,
        mcp_read=mark.mcp_read,
        rules=mark.rules,
        mcp=mark.mcp,
        rate=mark.rate,
        adaptive=mark.adaptive,
        etag=_etag(mark, method, where),
        client_type=client_type,
        # A handler that returns a Reply sets its own status and headers.
        reply_type=Reply if found.get("return") is Reply else None,
    )


def _with_request(call: Callable, is_async: bool) -> Callable:
    """Makes the `Request` of a handler from the parts that the engine passes first."""
    if is_async:
        async def run(parts: tuple, *args):
            return await call(Request.from_parts(parts), *args)
    else:
        def run(parts: tuple, *args):
            return call(Request.from_parts(parts), *args)
    return functools.wraps(call)(run)


def _raw_operation(graph: Graph, cls: type, name: str, mark: OperationMark) -> Operation:
    """A `@raw` route: no parameters from the path, query or body. The handler gets a `Request`."""
    function = inspect.getattr_static(cls, name)
    where = f"{cls.__name__}.{name}"
    if not inspect.isfunction(function):
        raise StartupError(f"{where}: @raw must be the top decorator of a method")
    if inspect.isgeneratorfunction(function) or inspect.isasyncgenfunction(function):
        raise StartupError(f"{where}: a raw route returns one Reply. It cannot yield")
    params = list(inspect.signature(function).parameters.values())[1:]
    if len(params) != 1 or params[0].kind is not params[0].POSITIONAL_OR_KEYWORD:
        raise StartupError(f"{where} takes one parameter, request: Request, and nothing else")
    path = _join(getattr(cls, UNIT_PATH), mark.path, where)
    bound = getattr(graph.values[graph.units[cls]], name)
    is_async = inspect.iscoroutinefunction(function)
    sources = [("request", 0)] if mark.public else [("request", 0), ("caller", 0)]

    def build(parts: tuple, args: tuple) -> Request:
        caller = next((arg for arg in args if type(arg) is Caller), None)
        return Request.from_parts(parts, caller)

    if is_async:
        async def call(parts, *args):
            return as_reply(await bound(build(parts, args)))
    else:
        def call(parts, *args):
            return as_reply(bound(build(parts, args)))

    if is_async and _uses_db([graph.units[cls]]):
        # The caller's tenant, as in other routes. No transaction: open one for several writes.
        call = batch.handler(call, where, None if mark.public else 1, mark.public, False)
    elif _uses_db([graph.units[cls]]):
        raise StartupError(f"{where}: a raw route that uses the database is an async def")
    limit = vars(cls).get(UNIT_LIMIT)
    return Operation(
        name=where,
        method=mark.method,
        path=path,
        public=mark.public,
        allow=mark.allow,
        call=call,
        is_async=is_async,
        streams=False,
        essential=mark.essential,
        gate=None if limit is None else (list(graph.units).index(cls), limit),
        path_params=[],
        query_params=[],
        body=None,
        sources=sources,
        needs={},
        mcp=False,
        raw=True,
        request=True,
        reply_type=Reply,
        rate=mark.rate,
    )


def _uses_db(nodes):
    return any(is_class(node.provides, "vector2.data.db", "Db") or getattr(node.source, "_stored", None) is not None
               or _uses_db(node.needs.values()) for node in nodes)


def _reaches_caller(nodes: Iterable[Node]) -> bool:
    return any(node is CALLER or _reaches_caller(node.needs.values()) for node in nodes)


def _join(base: str, path: str, where: str) -> str:
    for part in (base, path):
        if not part.startswith("/"):
            raise StartupError(f"{where}: path {part!r} must start with /")
    return f"{base.rstrip('/')}/{path.strip('/')}".rstrip("/") or "/"


def _check_body(
    param: inspect.Parameter, shape: Shape, other: Shape | None, mark: OperationMark, here: str
) -> None:
    if model := _model_in(shape):
        raise StartupError(
            f"{here}: a request cannot be a {model.__name__}, because then a client could set every "
            f"field of the table. Take a dataclass with the fields it may set, and use "
            f"{model.__name__}.of(...). To load a stored one, put {{{meta_of(model).key.name}}} in the path"
        )
    if mark.streams:
        raise StartupError(f"{here} comes from the request body, but a stream has none. Use @query or @command.")
    if other is not None:
        raise StartupError(f"{here}: there is only one body. Put both parts into one dataclass.")
    if shape.nullable or param.default is not param.empty:
        raise StartupError(f"{here} is the body. It is always required, so it needs no default.")


def _row_place(param: inspect.Parameter, hint: object, placeholders: list[str]) -> str | None:
    """The part of the path with the key of a row: for `order: Order` it is `{id}`, `{order_id}` or `{order}`."""
    if not loaded("data.model") or not isinstance(hint, type) or not issubclass(hint, Model) or hint is Model:
        return None
    key = meta_of(hint).key.name
    names = (f"{param.name}_{key}", param.name, key)
    return next((name for name in names if name in placeholders), None)


def _model_in(shape: Shape) -> type[Model] | None:
    if not loaded("data.model"):
        return None
    if isinstance(shape.build, type) and issubclass(shape.build, Model):
        return shape.build
    inner = [shape.item] if shape.item else [field.shape for field in shape.fields]
    return next(filter(None, map(_model_in, inner)), None)


def _parameter(param: inspect.Parameter, shape: Shape, here: str) -> Parameter:
    optional = param.default is not param.empty
    default = param.default if optional else None
    if shape.is_body:
        raise StartupError(f"{here} is part of the path and must be a single value")
    if shape.kind == "secret":
        raise StartupError(f"{here} is a Secret. Addresses end up in logs, so take it in the body.")
    if shape.kind == "union":
        raise StartupError(f"{here} is a union. A path or query value takes one type, such as str or int. Write that one type.")
    if shape.nullable and not optional:
        raise StartupError(f"{here} can be None only when it is left out. Add `= None`.")
    if optional and not accepts(shape, default):
        raise StartupError(f"{here}: the default {default!r} breaks the parameter's own rules")
    return Parameter(param.name, shape, optional, default)
