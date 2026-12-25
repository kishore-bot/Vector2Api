"""The routes that the settings add: `/metrics`, the inbound mail webhook and `/openapi.json`.

`extra_routes` adds `/metrics` and the mail route only when their sections are on in
vector.toml. With both off it returns nothing. `/openapi.json` is added by `App._routes()`
when the app is served, because its document is made then.

- `[metrics]` with `enabled = true`: GET `path`, Prometheus text. It needs a bearer `token`.
- `[mail]` with `inbound_secret`: POST `inbound_path`. It takes the raw body, checks the
  gateway signature with `receive`, and publishes `InboundMail` through the unit that
  declares it in `publishes`.
- `[server]` with `openapi` on (the default in dev): GET `/openapi.json`, the document of
  `vector export openapi`. The engine answers it from memory, without Python.
"""

import dataclasses
import hmac
import re
from collections.abc import Callable, Iterable, Mapping
from dataclasses import replace
from typing import Any

from vector2.core.errors import StartupError
from vector2.core.plan import Operation
from vector2.core.reply import Reply, Request
from vector2.core.unit import ClientAddress
lazy from vector2.events.mail import InboundMail
lazy from vector2.mail.inbound import receive  # the email package loads only with inbound mail
lazy from vector2.mail.settings import MailSettings
from vector2.web import metrics
from vector2.web.settings import MetricsSettings, WebSettings


def raw_route(method: str, path: str, call: Callable, *, is_async: bool) -> Operation:
    """An operation that takes the request parts and returns a Reply. It is public:
    the route checks its own token, or the gateway signature."""
    return Operation(
        name=f"{method} {path}",
        method=method,
        path=path,
        public=True,
        call=call,
        is_async=is_async,
        streams=False,
        essential=False,
        gate=None,
        path_params=[],
        query_params=[],
        body=None,
        sources=[("request", 0)],
        needs={},
        mcp=False,
        # Raw: the engine passes the body as bytes, which the mail signature needs.
        raw=True,
        request=True,
        reply_type=Reply,
    )


def _bearer_ok(header: str | None, token: bytes) -> bool:
    """True when the Authorization header is `Bearer <token>`. The compare takes the same time for any value."""
    if not header:
        return False
    scheme, _, value = header.partition(" ")
    return scheme.lower() == "bearer" and hmac.compare_digest(value.strip().encode("utf-8", "replace"), token)


def metrics_route(settings: MetricsSettings, stats: Callable[[], Mapping[str, int]]) -> Operation:
    """GET the metrics path. `stats` gives the runtime counters, as `Server.stats()` does."""
    expected = settings.token.reveal().encode("utf-8")
    path = settings.path

    def call(parts: tuple, client: ClientAddress) -> Reply:
        request = Request.from_parts(parts)
        if not settings.public and not metrics.allowed(client.ip, settings.allow):
            return Reply.json({"error": {"code": "E_FORBIDDEN", "message": "this address may not read metrics"}},
                              status=403)
        if not _bearer_ok(request.header("authorization"), expected):
            return Reply.json({"error": {"code": "E_UNAUTHORIZED", "message": "send the metrics token as a bearer token"}},
                              status=401, headers=(("www-authenticate", "Bearer"),))
        text = metrics.render(metrics.runtime_samples(stats()))
        return Reply(200, (("content-type", metrics.CONTENT_TYPE),), text.encode("utf-8"))

    route = raw_route("GET", path, call, is_async=False)
    return replace(route, sources=[("request", 0), ("client", 0)], client_type=ClientAddress)


def inbound_route(settings: MailSettings, events: Any, publisher: type) -> Operation:
    """POST the inbound path. `receive` checks the signature before it reads the message.
    The event is published as `publisher`, the unit that declares InboundMail."""
    path = settings.inbound_path
    deliver = receive  # loads the email package now, not at the first message

    async def call(parts: tuple) -> Reply:
        request = Request.from_parts(parts)
        headers = {name.decode("latin-1"): value.decode("latin-1") for name, value in request.headers}
        with events.context(publisher):
            event_id = await deliver(request.body, headers, settings=settings)
        return Reply.json({"id": event_id}, status=202)

    return raw_route("POST", path, call, is_async=True)


OPENAPI_PATH = "/openapi.json"
# The document is data. A browser must not run or frame it.
_OPENAPI_HEADERS = (
    ("content-type", "application/json"),
    ("x-content-type-options", "nosniff"),
    ("content-security-policy", "default-src 'none'; frame-ancestors 'none'"),
    ("cache-control", "no-cache"),
)


def openapi_route(document: bytes) -> Operation:
    """GET `/openapi.json`: always `document`, public. The engine answers it, so it also
    runs in `vector2-server`."""
    operation = raw_route("GET", OPENAPI_PATH, None, is_async=False)
    return dataclasses.replace(operation, name="openapi", sources=[], request=False,
                               fixed=(_OPENAPI_HEADERS, document))


def openapi_clash(served: Iterable[Operation]) -> None:
    """Refuses an app route that `/openapi.json` would hide."""
    if any(op.method == "GET" and op.path == OPENAPI_PATH for op in served):
        raise StartupError(
            f"GET {OPENAPI_PATH} is an app route and the API document is on. "
            "Give the route another path, or set [server] openapi = false in vector.toml"
        )


def _shape(path: str) -> str:
    return re.sub(r"\{[^}]*\}", "{}", path)


def extra_routes(web: WebSettings, mail: MailSettings | None, *, stats: Callable[[], Mapping[str, int]],
                 events: Any, publisher: type | None, served: Iterable[Operation]) -> list[Operation]:
    """The routes for the sections that are on. Refuses a path that another route already serves."""
    found: list[Operation] = []
    if web.metrics.enabled:
        found.append(metrics_route(web.metrics, stats))
    if mail is not None and mail.inbound_secret is not None:
        if events is None or publisher is None:
            raise StartupError(
                "vector.toml [mail] inbound is on, so a unit must list InboundMail in its publishes tuple"
            )
        found.append(inbound_route(mail, events, publisher))
    taken = {(op.method, _shape(op.path)) for op in served}
    for op in found:
        if (op.method, _shape(op.path)) in taken:
            raise StartupError(f"{op.method} {op.path} is already a route. Change its path in vector.toml")
    return found
