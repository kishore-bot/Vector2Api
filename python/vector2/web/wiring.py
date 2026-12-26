"""Applies the web settings to the operations that the engine serves.

Each part is added only when its section is set in vector.toml, so an app that
has none of them keeps its operations as they are:

- `[cors]`: an OPTIONS preflight for each path, and CORS headers on each answer.
- `[session]`: the session cookie is read, and `Set-Cookie` is sent when the data changed. A request
  that writes and has the cookie needs an `Origin` of this server or of `[cors]`, else 403.
- `[compression]`: gzip, zstd or brotli for raw byte bodies. Pages and streams send no such bytes, so they are skipped.
- versions (`@versioned` units): `Deprecation` and `Sunset` headers, and a 410 once a version is retired.

A wrapped operation takes the request parts first, which the engine passes
(see `Operation.request`). A native page or row route cannot carry headers, and a stream
has already sent its headers, so CORS, sessions or versions on either one is a
startup error. Compression on those is skipped.
"""

import contextvars
import datetime as dt
import json
import logging
import re
from dataclasses import replace
from typing import Any

from vector2 import _native
from vector2.core.errors import Forbidden, StartupError, VectorError
from vector2.core.plan import Operation
from vector2.core.reply import Reply, Request, as_reply, set_request
from vector2.core.unit import Caller
from vector2.core.versions import headers as version_headers
from vector2.core.versions import is_retired, version_of
from vector2.web import compression as compress
from vector2.web.cors import preflight_headers, simple_headers
from vector2.web.sessions import Sessions, read_cookie
from vector2.web.write_origin import WriteOrigins

log = logging.getLogger(__name__)
_SESSION: contextvars.ContextVar["Session | None"] = contextvars.ContextVar("vector2_session", default=None)


def current_session() -> "Session | None":
    """The session of the running call, when `[session]` is set. Otherwise None."""
    return _SESSION.get()


class Session:
    """The session of one request. Change `data` in place; a change is saved with the answer.

    An empty `data` ends the session: the cookie is cleared. Keep it small, since
    the cookie is sent with every request.
    """

    def __init__(self, data: dict, sessions: Sessions) -> None:
        self.data = data
        self._sessions = sessions
        self._before = _snapshot(data)

    @property
    def changed(self) -> bool:
        return _snapshot(self.data) != self._before

    def cookie(self) -> str:
        """The `Set-Cookie` value for the data as it is now."""
        if not self.data:
            return self._sessions.clear_cookie()
        return self._sessions.set_cookie(self._sessions.seal(self.data))


def _snapshot(data: dict) -> str:
    return json.dumps(data, sort_keys=True, separators=(",", ":"), default=str)


class _Without:
    """An `Again` that leaves out the request parts, which the engine puts first."""

    __slots__ = ("_again",)

    def __init__(self, again: Any) -> None:
        self._again = again

    def __call__(self) -> tuple:
        return self._again.after(1)

    @property
    def key(self) -> Any:
        return self._again.key

    @property
    def caller(self) -> Any:
        return self._again.caller


def _paid(op: Operation) -> bool:
    """A `` operation needs the request, which only the wrapper below sets (payments add-on).
    A command's call is its transaction wrapper, so the mark is looked for through `__wrapped__`."""
    call = getattr(op.call, "__func__", op.call)
    for _ in range(8):
        if call is None:
            return False
        if getattr(call, "__vector_paid__", False):
            return True
        call = getattr(call, "__wrapped__", None)
    return False


def wire(operations: list[Operation], web: Any, *, classes: dict[str, type], sections: Any) -> list[Operation]:
    """The operations to serve. Returns the same operations when no web setting applies."""
    cors = web.cors if web.cors.origins else None
    sessions = Sessions.from_settings(web.session) if web.session is not None else None
    compression = web.compression if "compression" in sections and web.compression.enabled else None
    # Only a version with a date changes an answer. Without one, nothing is wrapped.
    versions = {}
    for name, cls in classes.items():
        info = version_of(cls)
        if info is not None and (info.deprecated is not None or info.sunset is not None):
            versions[name] = info
    paid = any(_paid(op) for op in operations)
    if cors is None and sessions is None and compression is None and not versions and not paid:
        return list(operations)
    served: list[Operation] = []
    origins = WriteOrigins(web.cors.origins if web.cors.origins else frozenset()) if sessions is not None else None
    for op in operations:
        info = versions.get(op.name.rsplit(".", 1)[0])
        needs_headers = cors is not None or sessions is not None or info is not None or _paid(op)
        if op.native or op.streams:
            if needs_headers:
                kind = "a native route" if op.native else "a stream"
                raise StartupError(
                    f"{op.name} is {kind}, which cannot carry the headers of [cors], [session] or a version. "
                    "Use a @query or @command route, or take the setting out of vector.toml."
                )
            served.append(op)
        elif needs_headers or compression is not None:
            served.append(_around(op, cors, sessions, origins, compression, info))
        else:
            served.append(op)
    if cors is not None:
        served.extend(_preflights(served, cors))
    return served


def _around(op: Operation, cors: Any, sessions: Sessions | None, origins: WriteOrigins | None,
            compression: Any, info: Any) -> Operation:
    inner = op.call
    # A raw handler, and one with `request: Request`, gets the parts itself.
    takes = op.raw or op.request
    # Worked out once, at startup.
    vheaders = _pairs(version_headers(info)) if info is not None else []

    def retired() -> bool:
        return info is not None and info.sunset is not None and is_retired(info, dt.date.today())

    def gone() -> Reply:
        message = "this version has been retired. Use a newer version of the API"
        return Reply.json({"error": {"code": "E_RETIRED", "message": message}}, status=410)

    def enter(parts: tuple, caller: Any) -> tuple[Request, Session | None, Reply | None]:
        """The request, its session, and the answer when the handler must not run."""
        request = Request.from_parts(parts, caller)
        set_request(request)
        state = None
        if sessions is not None:
            cookie = read_cookie(request.header("cookie"))
            if cookie is not None and origins.refuses(request):
                return request, None, _failure(Forbidden("this website may not do that"))
            state = Session(dict(sessions.open(cookie) or {}), sessions)
            _SESSION.set(state)
        return request, state, gone() if retired() else None

    def leave(request: Request, state: Session | None, result: Any) -> Reply:
        reply = as_reply(result)
        extra: list[tuple[str, str]] = []
        if cors is not None:
            extra += _pairs(simple_headers(cors, request.header("origin")))
        extra += vheaders
        if state is not None and state.changed:
            extra.append(("set-cookie", state.cookie()))
        pairs = [*reply.headers, *extra]
        body = reply.body
        if compression is not None and reply.status not in (204, 304):
            if body is None:
                # The engine's own JSON, so the bytes match a plain answer.
                body = bytes(_native.encode(reply.value))
                if _find(pairs, "content-type") is None:
                    pairs.append(("content-type", "application/json"))
            # A stream is sent as it is.
            if isinstance(body, bytes) and body and _find(pairs, "content-encoding") is None:
                hdrs: dict[str, str] = {}
                if (kind := _find(pairs, "content-type")) is not None:
                    hdrs["Content-Type"] = kind
                if vary := ", ".join(value for name, value in pairs if name == "vary"):
                    hdrs["Vary"] = vary
                body, out = compress.respond(compression, body, hdrs, request.header("accept-encoding"))
                pairs = [pair for pair in pairs if pair[0] != "vary"]
                pairs.append(("vary", out["Vary"]))
                if "Content-Encoding" in out:
                    pairs.append(("content-encoding", out["Content-Encoding"]))
        return replace(reply, headers=tuple(pairs), body=body)

    # A refused origin and a retired version answer before the handler runs, so nothing is changed.
    # A call that raises still gets the headers: its error becomes the answer.
    if op.fresh:
        async def run(again: Any) -> Reply:
            request, state, refused = enter(again.request(), again.caller)
            if refused is not None:
                return leave(request, state, refused)
            try:
                result = await inner(again if takes else _Without(again))
            except Exception as error:
                result = _failure(error)
            return leave(request, state, result)
    elif op.is_async:
        async def run(parts: tuple, *args: Any) -> Reply:
            request, state, refused = enter(parts, _caller_in(args))
            if refused is not None:
                return leave(request, state, refused)
            try:
                result = await (inner(parts, *args) if takes else inner(*args))
            except Exception as error:
                result = _failure(error)
            return leave(request, state, result)
    else:
        def run(parts: tuple, *args: Any) -> Reply:
            request, state, refused = enter(parts, _caller_in(args))
            if refused is not None:
                return leave(request, state, refused)
            try:
                result = inner(parts, *args) if takes else inner(*args)
            except Exception as error:
                result = _failure(error)
            return leave(request, state, result)

    sources = op.sources if op.request else [("request", 0), *op.sources]
    return replace(op, call=run, sources=sources, request=True, reply_type=Reply)


def _failure(error: Exception) -> Reply:
    """The answer for a call that raised. A VectorError keeps its status and code;
    any other error becomes a logged 500. The body has the same shape as the engine's."""
    if isinstance(error, VectorError):
        return Reply.json({"error": {"code": error.code, "message": str(error) or error.code}}, status=error.status)
    log.error("a web route failed", exc_info=error)
    return Reply.json({"error": {"code": "E_INTERNAL", "message": "internal error"}}, status=500)


def _pairs(headers: dict[str, str]) -> list[tuple[str, str]]:
    """Header pairs with lower-case names, as `Reply` keeps them."""
    return [(name.lower(), value) for name, value in headers.items()]


def _find(pairs: list[tuple[str, str]], name: str) -> str | None:
    """The first value of a header pair list, by lower-case name."""
    return next((value for key, value in pairs if key == name), None)


def _caller_in(args: tuple) -> Caller | None:
    return next((arg for arg in args if type(arg) is Caller), None)


def _shape(path: str) -> str:
    """The path with every `{name}` made the same, as the planner checks it."""
    return re.sub(r"\{[^}]*\}", "{}", path)


def _preflights(served: list[Operation], cors: Any) -> list[Operation]:
    """One OPTIONS route per path that no operation serves with OPTIONS. Public, since a preflight has no token."""
    taken = {(op.method, _shape(op.path)) for op in served}
    made: set[str] = set()
    found = []
    for op in served:
        shape = _shape(op.path)
        if shape in made or ("OPTIONS", shape) in taken:
            continue
        made.add(shape)
        found.append(_preflight(op.path, cors, op.query_params))
    return found


def _preflight(path: str, cors: Any, query_params: list) -> Operation:
    # A browser sends the preflight to the same URL, query string included, so the preflight
    # takes the query parameters of the operation it stands for. Otherwise the engine refuses them.
    def call(parts: tuple) -> Reply:
        request = Request.from_parts(parts)
        origin = request.header("origin")
        try:
            headers = preflight_headers(
                cors,
                origin,
                request.header("access-control-request-method"),
                request.header("access-control-request-headers"),
            )
        except Forbidden as error:
            # Headers only for an allowed origin, so a refused origin learns nothing new.
            return Reply.json({"error": {"code": error.code, "message": str(error)}}, status=error.status,
                              headers=tuple(simple_headers(cors, origin).items()))
        return Reply(204, tuple(headers.items()))

    return Operation(
        name=f"OPTIONS {path}",
        method="OPTIONS",
        path=path,
        public=True,
        call=call,
        is_async=False,
        streams=False,
        essential=False,
        gate=None,
        path_params=[],
        query_params=[replace(param, optional=True, default=None) for param in query_params],
        body=None,
        sources=[("request", 0)],
        needs={},
        mcp=False,
        request=True,
        reply_type=Reply,
    )
