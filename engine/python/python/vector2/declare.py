"""The decorators. Each one only leaves a mark on the class or function. The
engine reads the marks once, when the app is made, and reports every mistake."""

import dataclasses
import functools
import weakref
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from datetime import date
from typing import Annotated, Any, Concatenate, Literal, Protocol, dataclass_transform, overload

from vector2._engine import Flow, put_mark
from vector2.answer import Accepted, Created, NoContent, Ok
from vector2.fields import AdaptiveLimit, Rate


type Success = Ok | Created | Accepted | NoContent


class Injected:
    """The rule behind `Inject`."""


type Inject[T] = Annotated[T, Injected]
"""A handler parameter that a provider fills in, never the client:
`cart: Inject[Cart]`."""


@dataclass(frozen=True, slots=True)
class UnitMark:
    path: str | None
    max_inflight: int | None
    guards: tuple[type, ...]
    around: tuple[type, ...]
    answer: type | None = None
    json_names: str | None = None
    lock: str | None = None
    tag: str | None = None
    about: str | None = None


@dataclass(frozen=True, slots=True)
class ProviderMark:
    scope: str
    name: str | None
    gives: type | None
    flavor: str | tuple[str, ...] | None
    lazy: bool = False


@dataclass(frozen=True, slots=True)
class RoleMark:
    role: Literal["service", "repo"]
    flavor: str | tuple[str, ...] | None
    lazy: bool = False


@dataclass(frozen=True, slots=True)
class OperationMark:
    method: str
    path: str | None
    public: bool
    allow: str | None
    streams: bool = False
    essential: bool = False
    etag: bool = False
    rate: Rate | None = None
    adaptive: AdaptiveLimit | None = None
    share: bool = False
    session: bool = False
    once: bool = False
    # `...`: as the unit says; None: no lock.
    lock: object = ...
    success: Success | None = None
    errors: tuple[type, ...] = ()
    answer: type | None = None
    fresh: str | None = None
    raw: bool = False


@dataclass(frozen=True, slots=True)
class VersionMark:
    number: int
    deprecated: date | None
    sunset: date | None
    before: "VersionMark | None"


@dataclass(frozen=True, slots=True)
class HookMark:
    when: Literal["start", "stop"]
    timeout: float
    alone: bool = False


@dataclass(frozen=True, slots=True)
class EventMark:
    keep: int
    latest: bool
    shared: bool
    local: bool
    durable: bool
    key: str | None = None


def _marking(name: str, mark: object, target):
    def leave(target):
        return put_mark(target, name, mark)

    return leave if target is None else leave(target)


@overload
def unit[T](cls: type[T], /) -> type[T]: ...
@overload
def unit[T](
    *, path: str | None = None, max_inflight: int | None = None, guards: tuple[type, ...] = (),
    around: tuple[type, ...] = (), answer: type | None = None, json_names: Literal["camel", "python"] | None = None, lock: str | None = None,
    tag: str | None = None, about: str | None = None,
) -> Callable[[type[T]], type[T]]: ...
def unit(cls=None, /, *, path=None, max_inflight=None, guards=(), around=(), answer=None, json_names=None,
         lock=None, tag=None, about=None):
    """Marks a class as a unit. Its path comes from its name: `Orders` is
    `/orders`. Annotated attributes are filled in by type.

    `max_inflight` is how many requests it takes at the same time. More get a
    503, so a slow unit cannot use up the whole server.

    `guards` and `around` are classes marked `@guard` and `@around`, for every
    route of the unit.

    `answer`: the wrapper of its answers, `Wrapped`, an own one, or `Plain`.

    `json_names="camel"`: `first_name` is `firstName` in its bodies, answers and
    query. It wins over the one of the feature and of the app.

    `lock="tasks"`: `lock=` of every command of the unit, see `command`.

    `tag` and `about`: the name and the line of the group of its routes on the
    API page. Without them: the name of the class and the first line of its
    docstring.
    """
    mark = UnitMark(path, max_inflight, guards, around, answer, json_names, lock, tag, about)
    return _marking("__vector_unit__", mark, cls)


def provider[T: Callable](
    source: T | None = None, /, *, scope: Literal["app", "request"] = "app", name: str | None = None,
    gives: type | None = None, flavor: str | tuple[str, ...] | None = None, lazy: bool = False,
) -> T | Callable[[T], T]:
    """Marks a class or a function as a provider: it is made when a unit or
    another provider asks for its type.

    `scope`: `app` (one for all requests, the default) or `request` (a new one
    for every request; handlers ask for it with `Inject[...]`).
    `name`: for when two providers share a type. Ask for it with
    `Annotated[Pool, Named("reports")]`.
    `gives`: the interface that a class provides, such as a `Protocol`. A
    function says what it gives in its return type.
    `flavor`: where it is used, such as `"release"` or `("dev", "uat")`.
    `lazy`: a class is made before the first call that can reach it.
    """
    return _marking("__vector_provider__", ProviderMark(scope, name, gives, flavor, lazy), source)


@overload
def service[T](cls: type[T], /) -> type[T]: ...
@overload
def service[T](*, flavor: str | tuple[str, ...] | None = None, lazy: bool = False) -> Callable[[type[T]], type[T]]: ...
def service(cls=None, /, *, flavor=None, lazy=False):
    """Marks a class that holds the rules of the business. One is made for the
    app when a unit or another service asks for its type, and it asks the same
    way, with annotated attributes. It may ask services and repos.

    `flavor`: where it is used, such as `"release"` or `("dev", "uat")`.
    `lazy`: made before the first call that can reach it, not at the start.
    """
    return _marking("__vector_role__", RoleMark("service", flavor, lazy), cls)


@overload
def repo[T](cls: type[T], /) -> type[T]: ...
@overload
def repo[T](*, flavor: str | tuple[str, ...] | None = None, lazy: bool = False) -> Callable[[type[T]], type[T]]: ...
def repo(cls=None, /, *, flavor=None, lazy=False):
    """Marks a class that reads and writes data, mostly with `@db` functions.
    It is made like a service. It is asked by units and services, and it never
    asks a service.

    `flavor`: where it is used, such as `"release"` or `("dev", "uat")`.
    `lazy`: made before the first call that can reach it, not at the start.
    """
    return _marking("__vector_role__", RoleMark("repo", flavor, lazy), cls)


@overload
def query[F: Callable](fn: F, /) -> F: ...
@overload
def query[F: Callable](
    *, path: str | None = None, public: bool = False, allow: str | None = None, essential: bool = False,
    etag: bool = False, rate: Rate | None = None, adaptive: AdaptiveLimit | None = None, share: bool = False,
    success: Success | None = None, errors: tuple[type, ...] | list[type] = (), answer: type | None = None,
    fresh: str | None = None,
) -> Callable[[F], F]: ...
def query(
    fn=None, /, *, path=None, public=False, allow=None, essential=False, etag=False, rate=None, adaptive=None,
    share=False, success=None, errors=(), answer=None, fresh=None, lock=...,
):
    """Marks a method as a read, served with GET.

    The path comes from the method name: `recent` in `/orders` is
    `/orders/recent`. `path="/"` is the unit's own path. A caller must be known
    unless `public` is set, and `allow` asks for a permission too.

    Use `async def` when the method waits. A plain `def` must return quickly,
    because it holds up other requests. `essential` is for a route such as a
    health check, which must work under overload. With one dataclass or list
    parameter it is served with the QUERY method, and that is the JSON body.

    `share=True`: equal requests that run at the same moment are computed once.
    Equal means the same caller, tenant, permissions and arguments. No answer is
    kept after that.
    """
    mark = OperationMark(
        "GET", path, public, allow, essential=essential, etag=etag, rate=rate, adaptive=adaptive, share=share,
        lock=lock,
        success=success, errors=tuple(errors), answer=answer, fresh=fresh,
    )
    return _marking("__vector_operation__", mark, fn)


@overload
def command[F: Callable](fn: F, /) -> F: ...
@overload
def command[F: Callable](
    *, method: Literal["POST", "PUT", "PATCH", "DELETE"] = "POST", path: str | None = None, public: bool = False,
    allow: str | None = None, essential: bool = False, rate: Rate | None = None,
    adaptive: AdaptiveLimit | None = None, once: bool = False, success: Success | None = None,
    errors: tuple[type, ...] | list[type] = (), answer: type | None = None,
    fresh: str | None = None, lock: str | None = ...,
) -> Callable[[F], F]: ...
def command(fn=None, /, *, method="POST", path=None, public=False, allow=None, essential=False, rate=None,
            adaptive=None, once=False, success=None, errors=(), answer=None,
            fresh=None, lock=...):
    """Marks a method as a write, served with POST, PUT, PATCH or DELETE.

    One parameter may be a dataclass or a list. It is read from the JSON body,
    and it has been checked before the method runs. The other parameters come
    from the path and the query string, as in `query`.

    `once=True`: a request with an `Idempotency-Key` header runs once. The same
    key from the same caller with the same request gets the first answer again,
    and another request with it gets 422. It needs exactly one database.

    `success`, `errors` and `answer` are as in `query`: `success=Created(...)`.

    `fresh="5m"`: the caller logged in at most that long ago, else 401
    `insufficient_user_authentication` and the client logs in again.

    `lock="tasks"`: of all commands with this name and the same tenant, one runs
    at a time, over all workers and machines, from the first database call until
    the commit or rollback. Without a tenant the name alone counts. `lock=None`
    takes the lock of the unit off. PostgreSQL and SQLite.
    """
    mark = OperationMark(
        method, path, public, allow, essential=essential, rate=rate, adaptive=adaptive, once=once, lock=lock,
        success=success, errors=tuple(errors), answer=answer, fresh=fresh,
    )
    return _marking("__vector_operation__", mark, fn)


def raw[F: Callable](
    method: Literal["GET", "POST", "PUT", "PATCH", "DELETE"], path: str | None = None, /, *, public: bool = False,
    allow: str | None = None, essential: bool = False, rate: Rate | None = None,
    adaptive: AdaptiveLimit | None = None, fresh: str | None = None, lock: str | None = ...,
) -> Callable[[F], F]:
    """Marks a method that gets the request as it came and writes the body itself:

        @raw("POST", "/echo", allow="echo:send")
        async def echo(self, request: Request) -> Reply[bytes]:
            return Reply(request.body, media="application/octet-stream")

    Who may enter is said as everywhere, and the limits of the body and of the
    caller hold. The `Request` never shows the login: take `caller: Caller`. A
    GET only reads; any other method is one transaction, as a command. A module
    cannot call such a route.
    """
    mark = OperationMark(
        method, path, public, allow, essential=essential, rate=rate, adaptive=adaptive, fresh=fresh, lock=lock, raw=True,
    )
    return _marking("__vector_operation__", mark, None)


@overload
def stream[F: Callable](fn: F, /) -> F: ...
@overload
def stream[F: Callable](
    *, path: str | None = None, public: bool = False, allow: str | None = None, rate: Rate | None = None,
) -> Callable[[F], F]: ...
def stream(fn=None, /, *, path=None, public=False, allow=None, rate=None):
    """Marks an `async def` with `yield`. Its items go to the client one by one.

    A client that accepts `text/event-stream` gets server-sent events, any other
    one JSON value per line. A slow client slows the method down. When the
    client leaves, the method is cancelled.
    """
    mark = OperationMark("GET", path, public, allow, streams=True, rate=rate)
    return _marking("__vector_operation__", mark, fn)


@overload
def session[F: Callable](fn: F, /) -> F: ...
@overload
def session[F: Callable](
    *, path: str | None = None, public: bool = False, allow: str | None = None, rate: Rate | None = None,
) -> Callable[[F], F]: ...
def session(fn=None, /, *, path=None, public=False, allow=None, rate=None):
    """Marks an `async def` that talks with one client over a WebSocket:

        @session
        async def chat(self, session: Session[Message, Reply], room: str) -> None:
            async for message in session:
                await session.send(Reply(message.text))

    The messages are JSON and checked like a request body (`bytes`: binary
    messages), and what is sent is checked like an answer. When the method
    returns, the session is closed. A plain request to the route gets 426.
    """
    mark = OperationMark("GET", path, public, allow, rate=rate, session=True)
    return _marking("__vector_operation__", mark, fn)


@dataclass(frozen=True, slots=True)
class StateMark:
    on: type | tuple[type, ...] | None
    shared: bool
    at_most: float


class Live[**P, T](Protocol):
    """A `@state` method of an object of the app."""

    def __call__(self, *args: P.args, **kwargs: P.kwargs) -> Awaitable[T]: ...
    def flow(self, *args: P.args, **kwargs: P.kwargs) -> Flow[T]:
        """The value now, and a new one after each event of `on`."""
        ...


class State[**P, T]:
    """A `@state` method. Called, it is the method itself. The engine gives each
    object of the app its own `.flow`, at the start."""

    def __init__(self, function: Callable[Concatenate[Any, P], Awaitable[T]], mark: StateMark) -> None:
        functools.update_wrapper(self, function)
        self.__vector2_state__ = mark

    def __get__(self, instance, owner=None) -> Live[P, T]:
        return self if instance is None else self.__wrapped__.__get__(instance, owner)

    def __getattr__(self, name):
        # What the method is marked with stays visible on the class.
        return getattr(self.__dict__["__wrapped__"], name)


class Marks(Protocol):
    """What `@state(on=...)` gives."""

    def __call__[**P, T](self, method: Callable[Concatenate[Any, P], Awaitable[T]], /) -> State[P, T]: ...


@overload
def state[**P, T](function: Callable[Concatenate[Any, P], Awaitable[T]], /) -> State[P, T]: ...
@overload
def state(*, on: type | tuple[type, ...] | None = None, shared: bool = False, at_most: float = 0.05) -> Marks: ...
def state(function=None, /, *, on=None, shared=False, at_most=0.05):
    """Makes an `async def` method live data:

        @state(on=OrderPlaced)
        async def open_orders(self, region: str) -> Board: ...

    Called, it computes once, as without `@state`. `.flow(region)` gives the value
    now, and a new one after each event of `on` (one event type or a tuple). All
    readers of the same tenant, user and arguments share one computation.
    `shared=True`: all users of a tenant share it, for an answer that does not
    depend on the user. `at_most`: the least seconds between two runs.
    """
    mark = StateMark(on, shared, at_most)
    return (lambda method: State(method, mark)) if function is None else State(function, mark)


def versioned[T](
    number: int, *, deprecated: date | None = None, sunset: date | None = None,
) -> Callable[[type[T]], type[T]]:
    """Gives a unit a version, so it is served under `/v2/...`:

        @versioned(1, deprecated=date(2026, 6, 1), sunset=date(2027, 1, 1))
        @unit
        class Orders:

    `deprecated` is the day the version was marked old, and `sunset` the day it
    stops working; both are at midnight UTC. A dated version says so in the
    `Deprecation` and `Sunset` headers, and answers 410 from the sunset day on.
    Keep one unit class for each version.
    """

    def leave(cls: type[T]) -> type[T]:
        before = vars(cls).get("__vector_version__")
        return _marking("__vector_version__", VersionMark(number, deprecated, sunset, before), cls)

    return leave


# Every function that is marked, and every class that an app makes, to say which
# mark never runs.
_hooked: "weakref.WeakSet" = weakref.WeakSet()
_made: "weakref.WeakSet" = weakref.WeakSet()


def starts_alone[F: Callable](mark: str, fn: F) -> F:
    """For modules: `fn` is work that nobody calls, such as a listener. When no app
    makes its class it never runs, so the start is refused, as for `@on_start`.
    `mark` is how the app writes it: `@listen`."""
    fn.__vector_alone__ = mark
    _hooked.add(fn)
    return fn


def _hook(mark: HookMark, fn):
    def leave(target):
        # The function of a `staticmethod` carries the mark too.
        function = getattr(target, "__func__", target)
        _hooked.add(function)
        function.__vector_hook__ = mark
        return target

    return leave if fn is None else leave(fn)


def on_start(fn=None, /, *, timeout: float = 10, alone: bool = False):
    """Marks an `async def` method that runs when the app starts, on a unit, a
    service, a repo or any class that is made once for the app. What a class
    asks for has started before it. When it takes longer than `timeout`
    seconds, the app does not start.

    `vector2 dev` runs it while the version before still serves. With `alone`
    that version stops first: for what may run only once at a time."""
    return _hook(HookMark("start", timeout, alone), fn)


def on_stop(fn=None, /, *, timeout: float = 10):
    """Marks an `async def` method that runs when the app stops, where
    `@on_start` works, in the reverse order. When it takes longer than
    `timeout` seconds, it is cut off."""
    return _hook(HookMark("stop", timeout), fn)


@dataclass_transform(frozen_default=True)
def settings[T](section: str) -> Callable[[type[T]], type[T]]:
    """Fills a class from one section of `vector.toml`:

        @settings("shop")
        class Shop:
            currency: Literal["EUR", "USD"]
            page: Annotated[int, Range(1, 100)] = 20

    Units and providers ask for it by type. The class becomes a frozen
    dataclass. A field of the type `Secret` comes from `secrets.toml`.
    """

    def leave(cls: type[T]) -> type[T]:
        return _marking("__vector_section__", section, dataclasses.dataclass(frozen=True)(cls))

    return leave


@overload
def event[T](cls: type[T], /) -> type[T]: ...
@overload
def event[T](
    *, keep: int = 0, latest: bool = False, shared: bool = False, local: bool = False, durable: bool = False,
    key: str | None = None,
) -> Callable[[type[T]], type[T]]: ...
def event(cls=None, /, *, keep=0, latest=False, shared=False, local=False, durable=False, key=None):
    """A dataclass whose objects are sent with `Send[T]` and read with `Flow[T]`,
    inside one process. `keep`: how many old events a new reader gets. `latest`:
    only the newest value, and an equal one is not sent again. `shared`: one
    channel for everybody, else each tenant has its own. `local`: with several
    workers, each one has its own events.

    `durable`: stored with the data of the command by the module `events`, given
    to every `@listen` at least once, and read with `Flow[T]` across workers.
    `key`: a field; events with an equal value reach a listener one after the
    other."""
    return _marking("__vector2_event__", EventMark(keep, latest, shared, local, durable, key), cls)
