"""Applies the web settings to the operations that the engine serves.

Each part is added only when its section is set in vector.toml, so an app that
has none of them keeps its operations as they are:

- `[cors]`: an OPTIONS preflight for each path, and CORS headers on each answer.
- `[session]`: the session cookie is read, and `Set-Cookie` is sent when the data changed.
- `[compression]`: gzip, zstd or brotli for raw byte bodies. Pages and streams send no such bytes, so they are skipped.
- versions (`@versioned` units): `Deprecation` and `Sunset` headers, and a 410 once a version is retired.

A wrapped operation takes the request parts first, which the engine passes
(see `Operation.request`). A native page cannot carry headers, and a stream
has already sent its headers, so CORS, sessions or versions on either one is a
startup error. Compression on those is skipped.
"""

import contextvars
import datetime as dt
import json
import re
from dataclasses import replace
from typing import Any

from vector2.core.errors import StartupError
from vector2.core.plan import Operation
from vector2.core.reply import Reply, Request, as_reply, set_request
from vector2.core.unit import Caller
from vector2.core.versions import headers as version_headers
from vector2.core.versions import is_retired, version_of
from vector2.web import compression as compress
from vector2.web.cors import preflight_headers, simple_headers
from vector2.web.sessions import Sessions, read_cookie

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
        return self._again()[1:]

    @property
    def key(self) -> Any:
        return self._again.key

    @property
    def caller(self) -> Any:
        return self._again.caller


def wire(operations: list[Operation], web: Any, *, classes: dict[str, type], sections: Any) -> list[Operation]:
    """The operations to serve. Returns the same operations when no web setting applies."""
    cors = web.cors if web.cors.origins else None
    sessions = Sessions.from_settings(web.session) if web.session is not None else None
    compression = web.compression if "compression" in sections and web.compression.enabled else None
    versions = {name: info for name, cls in classes.items() if (info := version_of(cls)) is not None}
    if cors is None and sessions is None and compression is None and not versions:
        return list(operations)
    served: list[Operation] = []
    for op in operations:
        info = versions.get(op.name.rsplit(".", 1)[0])
        needs_headers = cors is not None or sessions is not None or info is not None
        if op.page is not None or op.streams:
            if needs_headers:
                kind = "a native page" if op.page is not None else "a stream"
                raise StartupError(
                    f"{op.name} is {kind}, which cannot carry the headers of [cors], [session] or a version. "
                    "Use a @query or @command route, or take the setting out of vector.toml."
                )
            served.append(op)
        elif needs_headers or compression is not None:
            served.append(_around(op, cors, sessions, compression, info))
        else:
            served.append(op)
    if cors is not None:
        served.extend(_preflights(served, cors))
    return served


def _around(op: Operation, cors: Any, sessions: Sessions | None, compression: Any, info: Any) -> Operation:
    inner = op.call
    raw = op.raw

    def enter(parts: tuple, caller: Any) -> tuple[Request, Session | None]:
        request = Request.from_parts(parts, caller)
        set_request(request)
        if sessions is None:
            return request, None
        data = sessions.open(read_cookie(request.header("cookie")))
        state = Session(dict(data or {}), sessions)
        _SESSION.set(state)
        return request, state

    def leave(request: Request, state: Session | None, result: Any) -> Reply:
        reply = as_reply(result)
        extra: list[tuple[str, str]] = []
        if cors is not None:
            extra += _pairs(simple_headers(cors, request.header("origin")))
        if info is not None:
            if is_retired(info, dt.date.today()):
                body = b"E_RETIRED: this version has been retired. Use a newer version of the API.\n"
                return Reply(410, (("content-type", "text/plain; charset=utf-8"),), body)
            extra += _pairs(version_headers(info))
        if state is not None and state.changed:
            extra.append(("set-cookie", state.cookie()))
        pairs = [*reply.headers, *extra]
        body = reply.body
        if compression is not None and body and reply.header("content-encoding") is None:
            hdrs: dict[str, str] = {}
            if (kind := reply.header("content-type")) is not None:
                hdrs["Content-Type"] = kind
            if vary := ", ".join(value for name, value in pairs if name == "vary"):
                hdrs["Vary"] = vary
            body, out = compress.respond(compression, body, hdrs, request.header("accept-encoding"))
            pairs = [pair for pair in pairs if pair[0] != "vary"]
            pairs.append(("vary", out["Vary"]))
            if "Content-Encoding" in out:
                pairs.append(("content-encoding", out["Content-Encoding"]))
        return replace(reply, headers=tuple(pairs), body=body)

    if op.fresh:
        async def run(again: Any) -> Reply:
            request, state = enter(again()[0], again.caller)
            return leave(request, state, await inner(_Without(again)))
    elif op.is_async:
        async def run(parts: tuple, *args: Any) -> Reply:
            request, state = enter(parts, _caller_in(args))
            pending = inner(parts, *args) if raw else inner(*args)
            return leave(request, state, await pending)
    else:
        def run(parts: tuple, *args: Any) -> Reply:
            request, state = enter(parts, _caller_in(args))
            return leave(request, state, inner(parts, *args) if raw else inner(*args))

    sources = op.sources if op.request else [("request", 0), *op.sources]
    return replace(op, call=run, sources=sources, request=True, reply_type=Reply)


def _pairs(headers: dict[str, str]) -> list[tuple[str, str]]:
    """Header pairs with lower-case names, as `Reply` keeps them."""
    return [(name.lower(), value) for name, value in headers.items()]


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
        found.append(_preflight(op.path, cors))
    return found


def _preflight(path: str, cors: Any) -> Operation:
    def call(parts: tuple) -> Reply:
        request = Request.from_parts(parts)
        headers = preflight_headers(
            cors,
            request.header("origin"),
            request.header("access-control-request-method"),
            request.header("access-control-request-headers"),
        )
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
        query_params=[],
        body=None,
        sources=[("request", 0)],
        needs={},
        mcp=False,
        request=True,
        reply_type=Reply,
    )
