"""Decorators and types for application code."""

import inspect
import re
import unicodedata
from collections.abc import Callable
from dataclasses import dataclass, field, replace
from typing import Annotated, Any, Literal, Self, get_args, overload

from vector2.core.errors import StartupError
from vector2.core.route_limits import AdaptiveLimit, Rate
from vector2.core.rules import RuleSet
lazy from vector2.data.select import RouteMark, Select
Isolation = Literal["read committed", "repeatable read", "serializable"]
ISOLATIONS: tuple[str, ...] = get_args(Isolation)


@dataclass(frozen=True, slots=True)
class Caller:
    """The verified caller. A handler receives it by asking for this type."""

    tenant: str
    user_id: str = ""
    permissions: tuple[str, ...] = ()
    # The names in the token, when `permissions` also holds what the roles of the caller add.
    _claims: tuple[str, ...] | None = field(default=None, repr=False, compare=False)
    # True for a credential that may do less than its owner, such as an API key.
    _limited: bool = field(default=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        if not isinstance(self.tenant, str) or not self.tenant.strip():
            raise ValueError("Caller needs a tenant")
        if (not isinstance(self.permissions, tuple) or len(self.permissions) > 64
                or not all(_valid_permission(name) for name in self.permissions)):
            raise ValueError("Caller needs a tuple of up to 64 valid permission names")

    def can(self, permission: str) -> bool:
        """Whether the caller has this permission: `user.can(OrderCan.REFUND)`."""
        return permission in self.permissions

    @classmethod
    def _with_roles(cls, tenant: str, user_id: str, permissions: tuple[str, ...],
                    claims: tuple[str, ...] | None, limited: bool = False) -> Self:
        """For values that the engine has checked: roles may add more than 64 names."""
        made = object.__new__(cls)
        for name, value in (("tenant", tenant), ("user_id", user_id), ("permissions", permissions),
                            ("_claims", claims), ("_limited", limited)):
            object.__setattr__(made, name, value)
        return made

    @property
    def _rate_subject(self) -> str | None:
        if not self.user_id:
            return None
        from hashlib import sha256

        return sha256(self.user_id.encode("utf-8")).hexdigest()


@dataclass(frozen=True, slots=True)
class ClientAddress:
    """The address the request came from: `client: ClientAddress`. Behind a
    proxy of `[proxy]` it is the client's. `ip` is None without a network."""

    ip: str | None = None


@dataclass(frozen=True, slots=True)
class Range:
    """Limits of an `int` or `float`: `Annotated[int, Range(1, 100)]`. Leave one
    side out for no limit: `Range(min=1)`."""

    min: int | float | None = None
    max: int | float | None = None


@dataclass(frozen=True, slots=True)
class MinLen:
    """Shortest `str` in characters, or fewest items of a list."""

    min: int


@dataclass(frozen=True, slots=True)
class MaxLen:
    """Longest `str` in characters, or most items of a list. Without it a
    `str` may have 4096 characters and a list 1000 items. A `str` is also at
    most 1 MiB of UTF-8, and MaxLen may be at most 262144 characters."""

    max: int


@dataclass(frozen=True, slots=True)
class Pattern:
    """A `str` must match this regular expression as a whole:
    `Annotated[str, Pattern(r"[A-Z]{3}-[0-9]+")]`. The engine checks it with
    Rust's `regex`, which never backtracks. It has no look-around."""

    regex: str


@dataclass(frozen=True, slots=True, init=False)
class Schemes:
    """A `str` must be a URL with one of these schemes:
    `Annotated[str, Schemes("https")]`."""

    names: tuple[str, ...]

    def __init__(self, *names: str):
        object.__setattr__(self, "names", names)


@dataclass(frozen=True, slots=True)
class _EmailText:
    pass


Email = Annotated[str, _EmailText()]
"""An e-mail address in ASCII, at most 254 characters: `email: Email`."""
Url = Annotated[str, Schemes("http", "https")]
"""An `http` or `https` URL, at most 2048 characters: `website: Url`."""


@dataclass(frozen=True, slots=True)
class OperationMark:
    method: str
    path: str
    public: bool
    streams: bool = False
    essential: bool = False
    isolation: str = "read committed"
    idempotent: bool = False
    replica: bool = False
    allow: str | None = None
    # The options as (name, value, source), where source is "rule set" or "decorator".
    rules: tuple = ()
    # A GET answer carries an ETag.
    etag: bool = False
    # False keeps the operation out of the MCP tools.
    mcp: bool = True
    # A raw route: any method, the body as bytes, and the handler gets a Request.
    raw: bool = False
    # False runs a POST without a transaction, so a model call holds no connection.
    transactional: bool = True
    # A POST that changes no application data: MCP may call it as a read (see `@rag`).
    mcp_read: bool = False
    # The sender class of a `@webhook` route.
    webhook: type | None = None
    rate: Rate | None = None
    adaptive: AdaptiveLimit | None = None


class _Injected:
    pass


type Inject[T] = Annotated[T, _Injected]
"""A handler parameter that a provider fills in, never the client:
`cart: Inject[Cart]`."""

UNIT_PATH = "__vector_path__"
UNIT_LIMIT = "__vector_limit__"
CONTRACT_MARK = "__vector_contract__"
PROVIDER_SCOPE = "__vector_scope__"
PROVIDER_NAME = "__vector_name__"
PROVIDER_GIVES = "__vector_gives__"
PROVIDER_FLAVORS = "__vector_flavors__"
OPERATION_MARK = "__vector_operation__"
JOB_MARK = "__vector_job__"
AGENT_ROUTE_MARK = "__vector_agent_route__"
COMMAND_METHODS = ("POST", "PUT", "PATCH", "DELETE")
# Methods of a read. A `@query` with a body is served with QUERY (RFC 10008), the others with GET.
READ_METHODS = ("GET", "QUERY")
# Methods that a raw route may use. A raw route is the only way to serve the others.
RAW_METHODS = ("GET", "HEAD", "OPTIONS", "POST", "PUT", "PATCH", "DELETE", "QUERY", "PROPFIND", "PROPPATCH",
               "MKCOL", "COPY", "MOVE", "LOCK", "UNLOCK")


def kebab(name: str) -> str:
    """`OrderItems` and `order_items` both become `order-items`."""
    words = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "-", name)
    return words.replace("_", "-").strip("-").lower()


@overload
def unit[T](cls: type[T], /) -> type[T]: ...
@overload
def unit[T](
    *, path: str | None = None, max_inflight: int | None = None
) -> Callable[[type[T]], type[T]]: ...
def unit(cls=None, /, *, path=None, max_inflight=None):
    """Marks a class as a unit. Its path comes from its name: `Orders` is
    `/orders`. Annotated attributes are filled in by type.

    `max_inflight` is how many requests it takes at the same time. More get a
    503, so a slow unit cannot use up the whole server.
    """

    def mark(cls):
        if max_inflight is not None and max_inflight < 1:
            raise StartupError(f"max_inflight of {cls.__name__} must be 1 or more")
        setattr(cls, UNIT_LIMIT, max_inflight)
        setattr(cls, UNIT_PATH, f"/{kebab(cls.__name__)}" if path is None else path)
        return cls

    return mark if cls is None else mark(cls)


def provider[T: Callable](source: T | None = None, /, *, scope: Literal["app", "request"] = "app",
                         name: str | None = None, gives: type | None = None,
                         flavor: str | tuple[str, ...] | None = None) -> T | Callable[[T], T]:
    """Marks a class or a function as a provider: the framework builds it when a
    unit (or another provider) asks for its type. Use it bare or with options.

    `scope`: `app` (one for all requests, the default) or `request` (a new one
    for every request; handlers ask for it with `Inject[...]`).
    `name`: a name for this provider, for when two providers share a type. Ask
    for it with `Annotated[Pool, Named("reports")]`.
    `gives`: the interface a class provides, such as a `Protocol`. Only classes
    use it; a function says what it gives in its return type.
    `flavor`: the flavor or flavors where this provider is used, such as
    `"release"` or `("dev", "uat")`. Without it, it is used in every flavor.
    """
    if scope not in ("app", "request"):
        raise ValueError(f"scope is 'app' or 'request', not {scope!r}")
    if name is not None and (not isinstance(name, str) or not name.strip()):
        raise ValueError("name is a text, not empty")
    if gives is not None and not isinstance(gives, type):
        raise ValueError("gives is a class or a Protocol")
    if flavor is not None:
        from vector2.config.settings import (
            FLAVORS,  # not at import time: settings imports this module
        )

        names = (flavor,) if isinstance(flavor, str) else flavor
        if not isinstance(names, tuple) or not names or any(name not in FLAVORS for name in names):
            raise ValueError(f"flavor is one of {', '.join(FLAVORS)}, or a tuple of them, not {flavor!r}")
        flavor = tuple(dict.fromkeys(names))

    def mark(target: T) -> T:
        if not (inspect.isclass(target) or inspect.isfunction(target)):
            raise TypeError("@provider goes on a class or a function")
        if gives is not None and not inspect.isclass(target):
            raise TypeError("gives= goes on a class. A function says what it gives in its return type.")
        setattr(target, PROVIDER_SCOPE, scope)
        if name is not None:
            setattr(target, PROVIDER_NAME, name)
        if flavor is not None:
            setattr(target, PROVIDER_FLAVORS, flavor)
        if gives is not None:
            setattr(target, PROVIDER_GIVES, gives)
        return target

    return mark if source is None else mark(source)


@dataclass(frozen=True, slots=True)
class Named:
    """Picks one provider when several give the same type. Use it where the
    value is needed: `reports: Annotated[Pool, Named("reports")]`."""

    name: str

    def __post_init__(self) -> None:
        if not isinstance(self.name, str) or not self.name.strip():
            raise ValueError("Named needs a name, such as Named('reports')")


@overload
def query(
    model: type, /, *, path: str | None = None, public: bool = False,
    essential: bool = False, replica: bool = False, allow: str | None = None,
    rate: Rate | None = None, adaptive: AdaptiveLimit | None = None,
) -> Select[Any]: ...
@overload
def query[F: Callable](fn: F, /) -> F: ...
@overload
def query[F: Callable](
    *, path: str | None = None, public: bool = False, essential: bool = False,
    replica: bool = False, allow: str | None = None, mcp: bool = True,
    rate: Rate | None = None, adaptive: AdaptiveLimit | None = None, etag: bool = False,
) -> Callable[[F], F]: ...
def query(fn=None, /, *, path=None, public=False, essential=False, replica=False, allow=None, mcp=True,
          rate=None, adaptive=None, etag=False):
    """Marks a method as a read, served with GET.

    A read may take one dataclass or list parameter as its JSON body. Then it
    is served with the QUERY method (RFC 10008) instead of GET: safe, like
    GET, but the query is in the body.

    The path comes from the method name: `recent` in `/orders` is
    `/orders/recent`. `path="/"` is the unit's own path. Callers must be known
    unless `public` is set. Use `async def` when the method waits. A plain
    `def` must return quickly, because it holds up other requests. `essential`
    is for routes such as a health check, which must work under overload.
    Set replica=True only when a slightly older result is acceptable.
    Set `allow="orders:read"` to require that permission on the caller.
    Set `rate` for a per-caller quota or `adaptive` for a latency-based concurrency cap.

    With a model it starts a query for the database instead:
    `query(Order).where(Order.state == "open").newest().limit(20)`. With
    `.page()` in a unit it is a route that runs without Python.

    `mcp=False` keeps it out of the MCP tools. A rule set goes first:
    `@query(ReadOnly, path="/x")`, and then no other option may be set.
    """
    if isinstance(fn, RuleSet):
        return _from_rules(fn, query, path=path, public=public, essential=essential, replica=replica,
                           allow=allow, mcp=mcp, rate=rate, adaptive=adaptive,
                           etag=etag)
    if isinstance(fn, type):
        if not hasattr(fn, "__vector_model__"):
            raise TypeError(f"query(...) needs a method or a model, and {fn.__name__} is neither")
        _validate_allow(public, allow)
        _validate_limits(rate, adaptive)
        if etag:
            raise StartupError("etag=True goes on a method. For routes without Python, set [etag] enabled = true")
        return Select(fn, route=RouteMark(path, public, essential, replica, allow, rate, adaptive))
    return _mark(fn, "GET", path, public, allow=allow, essential=essential,
                 rate=rate, adaptive=adaptive, extra={"replica": replica, "mcp": mcp, "etag": etag})


@overload
def stream[F: Callable](fn: F, /) -> F: ...
@overload
def stream[F: Callable](
    *, path: str | None = None, public: bool = False, allow: str | None = None, mcp: bool = True,
    rate: Rate | None = None,
) -> Callable[[F], F]: ...
def stream(fn=None, /, *, path=None, public=False, allow=None, mcp=True, rate=None):
    """Marks a method whose items go to the client one by one, served with GET.

    It returns a `Flow`, or it is an `async def` with `yield`. Clients that
    explicitly accept `text/event-stream` get server-sent events with frames
    up to 64 KiB. The default format is one JSON value per line. A slow client
    slows the method down. When the client leaves, the method is cancelled.
    Set `allow` to require a permission.
    """
    if isinstance(fn, RuleSet):
        return _from_rules(fn, stream, path=path, public=public, allow=allow, mcp=mcp, rate=rate)
    return _mark(fn, "GET", path, public, allow=allow, rate=rate, streams=True, extra={"mcp": mcp})


@overload
def command[F: Callable](fn: F, /) -> F: ...
@overload
def command[F: Callable](
    *,
    method: str = "POST",
    path: str | None = None,
    public: bool = False,
    allow: str | None = None,
    essential: bool = False,
    isolation: Isolation = "read committed",
    idempotent: bool = False,
    mcp: bool = True,
    rate: Rate | None = None,
    adaptive: AdaptiveLimit | None = None,
) -> Callable[[F], F]: ...
def command(
    fn=None,
    /,
    *,
    method="POST",
    path=None,
    public=False,
    allow=None,
    essential=False,
    isolation="read committed",
    idempotent=False,
    mcp=True,
    rate=None,
    adaptive=None,
):
    """Marks a method as a write, served with POST, PUT, PATCH or DELETE.

    One parameter may be a dataclass or a list. It is read from the JSON body,
    and it has been checked before the method runs. The other parameters come
    from the path and the query string, as in `query`.

    An `async def` command runs in one transaction: committed when it
    returns, rolled back when it raises. After a deadlock it runs again, up
    to three times, with its arguments as the client sent them. With
    `idempotent=True` a client may send an `Idempotency-Key` header: the same
    request with the same key gets the stored answer, and runs only once.
    Set `allow` to require a permission.
    """
    if isinstance(fn, RuleSet):
        return _from_rules(fn, command, method=method, path=path, public=public, allow=allow,
                           essential=essential, isolation=isolation, idempotent=idempotent, mcp=mcp,
                           rate=rate, adaptive=adaptive)
    if method not in COMMAND_METHODS:
        raise ValueError(f"a command uses one of {', '.join(COMMAND_METHODS)}, not {method!r}")
    if isolation not in ISOLATIONS:
        raise ValueError(f"isolation is one of {', '.join(ISOLATIONS)}, not {isolation!r}")
    extra = {"isolation": isolation, "idempotent": idempotent, "mcp": mcp}
    return _mark(fn, method, path, public, allow=allow, essential=essential,
                 rate=rate, adaptive=adaptive, extra=extra)


def raw[F: Callable](method: str, path: str | None = None, *, public: bool = False, allow: str | None = None,
                     essential: bool = False, rate: Rate | None = None) -> Callable[[F], F]:
    """Marks a method as a raw route, served with any of `RAW_METHODS`.

    The method takes one parameter, `request: Request`, and returns a `Reply`
    (a plain value is sent as JSON). The body is bytes, not checked against a
    type. Use it for protocols such as WebDAV, uploads and CORS preflights.
    Raw routes are not in OpenAPI, GraphQL or MCP. Set `allow` to require a
    permission, as for `command`.
    """
    if method not in RAW_METHODS:
        raise ValueError(f"a raw route uses one of {', '.join(RAW_METHODS)}, not {method!r}")
    return _mark(None, method, path, public, allow=allow, essential=essential, rate=rate,
                 extra={"raw": True, "mcp": False})


def contract[F: Callable](fn: F, /) -> F:
    """Lets other units call this method. It gets no route.

    Queries and commands are part of the contract already. Everything else in
    a unit is private to it.
    """
    setattr(fn, CONTRACT_MARK, True)
    return fn


def _from_rules(rules: RuleSet, decorator, **given):
    """Applies a rule set. A keyword that differs from its default overrides the
    rule set for that one operation. Without a way to see an explicit default,
    a keyword set to its default value does not override. `path`, `mcp` and
    `method` belong to the decorator, not to the rule set."""
    defaults = inspect.signature(decorator).parameters
    kept = {name: given[name] for name in ("path", "mcp", "method", "rate", "adaptive", "etag") if name in given}
    overrides = {name: value for name, value in given.items()
                 if name not in kept and value != defaults[name].default}
    merged = {**dict(rules.options), **overrides}
    sources = tuple((name, value, "decorator" if name in overrides else "rule set")
                    for name, value in merged.items())
    apply = decorator(**merged, **kept)

    def mark(target):
        target = apply(target)
        found = getattr(target, OPERATION_MARK, None)
        if found is None:
            raise TypeError("a rule set goes on a method, not on a class or a model")
        setattr(target, OPERATION_MARK, replace(found, rules=sources))
        return target

    return mark


def _valid_permission(name: object) -> bool:
    return (
        isinstance(name, str)
        and 0 < len(name) <= 256
        and not any(char.isspace() or unicodedata.category(char) in ("Cc", "Cs") for char in name)
        and len(name.encode("utf-8")) <= 256
    )


def _validate_allow(public: bool, allow: str | None) -> None:
    if allow is not None:
        if public:
            raise StartupError("Use either public=True or allow, because a permission needs a caller")
        if not _valid_permission(allow):
            raise StartupError("Set allow to a permission name up to 256 UTF-8 bytes without whitespace or controls")


def _validate_limits(rate, adaptive) -> None:
    if rate is not None and not isinstance(rate, Rate):
        raise TypeError("rate needs a Rate, such as Rate(100, per='minute')")
    if adaptive is not None and not isinstance(adaptive, AdaptiveLimit):
        raise TypeError("adaptive needs an AdaptiveLimit")


def _mark(fn, method, path, public, *, allow=None, streams=False, essential=False, rate=None, adaptive=None,
          extra=None):
    _validate_allow(public, allow)
    _validate_limits(rate, adaptive)

    def mark(fn):
        own = f"/{kebab(fn.__name__)}" if path is None else path
        found = OperationMark(method, own, public, streams, essential, allow=allow, rate=rate,
                              adaptive=adaptive, **(extra or {}))
        setattr(fn, OPERATION_MARK, found)
        return fn

    return mark if fn is None else mark(fn)
