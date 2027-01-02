"""Types of the Rust engine, `vector2._engine`. The engine reads the application
once, when it is made, and serves it from Rust. Python only declares."""

import asyncio
from collections.abc import AsyncIterable, AsyncIterator, Awaitable, Callable, Iterable, Mapping
from contextlib import AbstractAsyncContextManager
from datetime import timedelta
from typing import Any, overload

from vector2.answer import Header

__all__ = [
    "App",
    "Caller",
    "ClientAddress",
    "Feature",
    "Flow",
    "combine",
    "flow_with",
    "merge",
    "FlowReading",
    "LastEventId",
    "ModuleError",
    "Secret",
    "Send",
    "Server",
    "StartupError",
    "Stats",
    "contract",
    "main",
    "module_ask",
    "module_call",
    "test_clock",
    "test_clock_offset",
    "test_run",
    "time_micros",
    "module_flow",
    "on_pool",
    "pool_run",
    "remote_asker",
    "remote_asker_end",
    "remote_served",
    "remote_scope",
    "redact",
    "printable",
]


def error_extras(error: BaseException, headers: object, details: object) -> None:
    """Takes `headers=` and `details=` of a `VectorError`, and checks them."""


class StartupError(Exception):
    """The application is wired wrongly. Raised before it serves anything. The
    message says what to change."""


def contract[T](cls: type[T], /) -> type[T]:
    """Marks a `Protocol` as what a feature offers to the others. Its methods are
    `async def`, each with `@query` (reads) or `@command` (may write), without
    options, and every value has a type that can travel.

    A `@service` gives it by naming it as a base class. Another feature asks for
    the contract by type. A call has a transaction of its own."""


class Feature:
    """A part of an app: `orders = Feature(OrdersApi, needs=("postgres",))`.

    `members` are `@unit` classes, and `@service` classes when the feature has no
    paths. Every class of the package that makes the feature belongs to it, and
    its last part is the name (`features.orders` gives `orders`).
    `needs` names the modules that must be in use. `max_inflight` is how many
    requests all its units take at the same time. `guards` and `around` are for
    every route of the feature. `answer` is the wrapper of their answers."""

    name: str

    def __init__(
        self,
        *members: type,
        needs: Iterable[str] = (),
        max_inflight: int | None = None,
        name: str | None = None,
        guards: tuple[type, ...] | None = None,
        around: tuple[type, ...] | None = None,
        answer: type | None = None,
        json_names: str | None = None,
    ) -> None: ...
    def __repr__(self) -> str: ...


class App:
    """An application made of features and units. Its settings come from the `vector.toml` next
    to the file that makes the app; in a test, `config` is the text of that file.

    `provide` lists what units ask for by type: objects, classes, or functions that
    return or yield one. A class or function with `@provider` is found without
    being listed. `replace` puts a fake in the place of a provider, for tests.
    `tokens` maps bearer tokens to callers, in dev only.
    `guards` and `around` are classes marked `@guard` and `@around`, for every
    route of the app. `answer` is the wrapper around every answer and error,
    such as `Wrapped`."""

    name: str
    """The `name` of `[app]`."""
    flavor: str
    """The flavor in use: `VECTOR_FLAVOR`, or `dev`."""
    shape: str
    """`[shape] kind`: "monolith", "modular" or "services". Without it: "modular"
    when the app has a feature, else "monolith"."""

    def __init__(
        self,
        *units: type | Feature,
        provide: Iterable[object] | None = None,
        replace: Iterable[object] | None = None,
        tokens: Mapping[str, "Caller"] | None = None,
        config: str | None = None,
        guards: tuple[type, ...] | None = None,
        around: tuple[type, ...] | None = None,
        answer: type | None = None,
        json_names: str | None = None,
    ) -> None:
        """Reads and checks the application. Raises `StartupError` for any mistake."""

    def serve(self, host: str | None = None, port: int | None = None) -> AbstractAsyncContextManager["Server"]:
        """Serves until the block ends: `async with app.serve() as server`. Port 0
        picks a free port. Without `host` and `port`, `[server]` decides."""

    def run(self, host: str | None = None, port: int | None = None) -> None:
        """Serves until SIGTERM or Ctrl+C, then finishes running requests. A second
        signal stops at once. Ends the program with 1 when requests were cut off."""

    def routes(self) -> list[tuple[str, str, str]]:
        """Every route as `(method, path, handler)`."""

    def __repr__(self) -> str: ...


class Server:
    """A running server. Comes from `App.serve`. The port opens with `start`."""

    host: str
    """The address the server listens on."""
    port: int
    """The port that is open. 0 before the start."""
    url: str
    """The base URL, such as `https://127.0.0.1:8443`."""

    def start(self) -> None:
        """Opens the port."""

    def stop(self, keep_work: bool = False) -> None:
        """Finishes running requests and takes no new ones, of requests and of
        work. A second call cuts off what is left; with `keep_work` it leaves
        running work alone."""

    def finished(self) -> Awaitable[int]:
        """Waits for the end. Gives how many requests were cut off."""

    def tasks(self) -> list[asyncio.Future]:
        """The handlers that have not finished yet."""

    def work_tasks(self) -> list[asyncio.Future]:
        """The runs of work of modules that have not finished yet."""

    def work_left(self) -> float:
        """The seconds that running work still has after a stop."""

    def queue_depth(self) -> int:
        """Requests that wait for Python."""

    def open_connections(self) -> int:
        """The open HTTP/3 connections."""

    def stats(self) -> "Stats":
        """What the server has done so far."""

    def fileno(self) -> int:
        """The file descriptor that becomes readable when `drain` has work."""

    def drain(self) -> None:
        """Runs what has arrived. Called by the asyncio loop."""

    def close(self) -> None:
        """Ends the network thread."""


class Stats:
    """What a server has done so far."""

    in_flight: int
    """Requests being worked on now."""
    served: int
    """Requests answered since the start."""
    shed: int
    """Requests refused with 503 because the server was full."""
    cancelled: int
    """Handlers cancelled because their client left."""
    refused_connections: int
    """Connections refused at the start, such as over `max_connections`."""

    def __repr__(self) -> str: ...


class Caller:
    """The verified caller. A handler receives it by asking for this type:
    `caller: Caller`."""

    tenant: str
    """The tenant the caller belongs to."""
    user_id: str
    """The user inside the tenant. Empty when the token names none."""
    permissions: tuple[str, ...]
    """The permissions the caller holds."""

    def __init__(self, tenant: str, user_id: str = "", permissions: tuple[str, ...] = ()) -> None:
        """A caller needs a tenant, and up to 64 permission names without spaces."""

    def can(self, permission: str) -> bool:
        """Whether the caller has this permission."""

    def __eq__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...
    def __repr__(self) -> str: ...


class LastEventId:
    """What a client of server-sent events sends when it connects again:
    `last: LastEventId`. `value` is None for a new one."""

    value: str | None

    def __init__(self, value: str | None = None) -> None: ...


class Request:
    """The request of a `@raw` route. The headers and cookies of the login are not
    in it: take `caller: Caller`."""

    method: str
    path: str
    """The path that was asked for, without the query."""
    query: str
    """The query as it was sent, without the `?`."""
    headers: tuple[Header, ...]
    """Names in lower case, in the order they came."""
    body: bytes

    def header(self, name: str) -> str | None:
        """The first header of this name, or None."""

    def header_all(self, name: str) -> list[str]:
        """The value of every header of this name."""

    def cookie(self, name: str) -> str | None:
        """The first cookie of this name, as it was sent, or None."""

    def query_pairs(self) -> list[tuple[str, str]]:
        """The pairs of the query, decoded, in order."""

    def query_value(self, name: str) -> str | None:
        """The first value of `name` in the query, decoded, or None."""


class ClientAddress:
    """The address the request came from: `client: ClientAddress`. `ip` is None
    without a network."""

    ip: str | None
    """The IP address of the client, or None."""

    def __init__(self, ip: str | None = None) -> None: ...
    def __eq__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...
    def __repr__(self) -> str: ...


class Secret:
    """A text that does not show itself. Only `reveal()` gives it.

    In a class with `@settings` it comes from `secrets.toml`. In a request body it
    suits a password: it appears in no log and in no answer."""

    def __init__(self, value: str) -> None: ...

    def reveal(self) -> str:
        """The value. Call it only where the value is needed."""

    def __eq__(self, other: object) -> bool:
        """Compares in the same time wherever the difference is."""

    __hash__: None  # type: ignore[assignment]

    def __repr__(self) -> str: ...


class ModuleError(Exception):
    """A module failed or refused the call. A refusal says why; other failures are
    in the log, and this message only says where to look."""


def module_call(service: str, args: tuple[object, ...], returns: type | None = None, entry: str = "") -> object:
    """Calls a service of an installed module that answers at once, and returns
    its value. `args` become cells by their type: None, bool, int, float, str,
    bytes, lists, dataclasses (as their fields in order), and dataclass classes
    (as `[name, type name, required]` per field). `returns` is the type of the
    answer. A call that answers later is an error: use `module_ask`. Raises
    `RuntimeError` when no module is open here, and names the module to install
    when none gives the service."""


def module_ask(service: str, args: tuple[object, ...], returns: type | None = None, entry: str = "") -> Awaitable[object]:
    """Calls a service of an installed module that may answer later. Awaiting it
    gives the value, or raises `ModuleError`. Needs a running asyncio loop."""


def on_pool(pool: object) -> Callable[..., Any]: ...
def pool_run[T](pool: str, function: Callable[..., T], args: tuple[object, ...], named: dict[str, object] | None) -> Awaitable[T]: ...


class TypedJson[T]:
    """Reads JSON of another system as one type. Fields that the type does not have are skipped."""

    def __new__(cls, hint: type[T], /) -> "TypedJson[T]": ...
    def read(self, json: bytes, /) -> T:
        """Raises `ValueError` with the name of the field that is wrong, never with its value."""


def typed_json(value: object, /) -> bytes:
    """A typed value as JSON, as a route would answer it."""


class Steps: ...


def module_flow(service: str, args: tuple[object, ...], entry: str = "") -> AsyncIterator[object]:
    """Opens a flow service of an installed module (texts, numbers or booleans).
    `async for` reads it; a `@stream` annotated `Flow[str]` may return it."""

class Send[T]:
    """Injected by type: `placed: Send[OrderPlaced]`. Sends to everybody who
    reads the `@event` type, for the tenant of the request. In a command that is
    wrapped, the events leave after its commit."""

    def __call__(self, item: T, /) -> Awaitable[None]: ...


class Flow[T]:
    """Injected by type: `placed: Flow[OrderPlaced]`, the events of the tenant.
    `async for` or `aiter` makes a reader. A `@stream` may return it."""

    def __aiter__(self) -> "FlowReading[T]": ...
    def after(self, last: str | None = None) -> Awaitable["FlowReading[T]"]:
        """For `@event(durable=True)`: a reader that goes on after the event with
        this id, the `Last-Event-ID` of a client. Refused when events are missing."""

    def map[U](self, function: Callable[[T], U], /) -> "Flow[U]":
        """Each item as `function(item)`."""

    def filter(self, function: Callable[[T], object], /) -> "Flow[T]":
        """Only the items for which `function(item)` is true."""

    def debounce(self, seconds: float, /) -> "Flow[T]":
        """An item only after this many seconds without a newer one."""


class FlowReading[T]:
    """One reader of a flow. It closes when it is dropped."""

    missed: int
    """How many events it lost because it was too slow."""

    last_id: str | None
    """For a durable type: the id of the last event it gave, for `flow.after`."""

    def __aiter__(self) -> AsyncIterator[T]: ...
    def __anext__(self) -> Awaitable[T]: ...
    def close(self) -> None:
        """Ends this reader. A read that waits gets the end."""

    def map[U](self, function: Callable[[T], U], /) -> "Flow[U]":
        """Each item as `function(item)`."""

    def filter(self, function: Callable[[T], object], /) -> "Flow[T]":
        """Only the items for which `function(item)` is true."""

    def debounce(self, seconds: float, /) -> "Flow[T]":
        """An item only after this many seconds without a newer one."""


@overload
def merge[A, B](a: AsyncIterable[A], b: AsyncIterable[B], /) -> Flow[A | B]: ...
@overload
def merge[A, B, C](a: AsyncIterable[A], b: AsyncIterable[B], c: AsyncIterable[C], /) -> Flow[A | B | C]: ...
@overload
def merge[T](*flows: AsyncIterable[T]) -> Flow[T]:
    """The items of all these flows, as they come."""


@overload
def combine[A, B, T](a: AsyncIterable[A], b: AsyncIterable[B], function: Callable[[A, B], T], /) -> Flow[T]: ...
@overload
def combine[A, B, C, T](
    a: AsyncIterable[A], b: AsyncIterable[B], c: AsyncIterable[C], function: Callable[[A, B, C], T], /,
) -> Flow[T]:
    """`function(a, b)` of the newest item of each flow, each time one is new."""


def flow_with(flow: object, op: str, value: object) -> Flow[object]: ...


class Session[In, Out]:
    """One client of a `@session` method. `async for message in session` reads
    what it sends, and ends when the session is over."""

    def __aiter__(self) -> AsyncIterator[In]: ...
    def __anext__(self) -> Awaitable[In]: ...
    def send(self, item: Out, /) -> Awaitable[None]:
        """Waits when the client is slow. `SessionClosed` once it is over."""

    def close(self, code: int = 1000) -> None:
        """Ends the session, with 1000 or a code of 3000 to 4999."""

    def follow(self, flow: Flow[Out] | FlowReading[Out] | AsyncIterator[Out], /) -> None:
        """Gives a flow to the client. No Python runs for its items. The flow
        ends with the session, so the method must still be running."""


class CookieSession[T]:
    """A parameter of a `@query`, `@command` or `@raw` method: an object of the
    class `T` that the browser keeps, sealed, in a cookie of its own."""

    @property
    def data(self) -> T | None:
        """None: no session, too old, forged, or the class has changed."""

    def save(self, data: T, /) -> None:
        """Kept once the command succeeds. The last `save` or `clear` counts.
        Not in a `@query`."""

    def clear(self) -> None:
        """Removes the cookie once the command succeeds."""


def put_mark[T](target: T, name: str, mark: object, /) -> T:
    """Marks what a decorator marks. A text there is a path without `path=`."""


def delta_text(value: timedelta) -> str: ...
def set_items(value: set | frozenset) -> list: ...
def redact(text: str) -> str:
    """`text` without the values of `secrets.toml`, for logs."""


def printable(text: str) -> str:
    """A record of the text log form: every line after the first is set further in,
    and each control character but the new line and the tab is written as its escape."""


class Tag:
    """What a line in the log says about the request it was written in."""

    @property
    def request_id(self) -> str: ...

    @property
    def kind(self) -> str:
        """`request`, `stream`, `session`, or the module that runs the work, such as `jobs`."""

    @property
    def route(self) -> str:
        """The template of the path, or the name of the method that a module runs."""

    @property
    def trace_id(self) -> str | None: ...


def json_line(created: float, level: str, logger: str, message: str, request_id: str | None,
              tag: Tag | None, exception: str | None) -> str:
    """One line of `[server] log = "json"`."""


def main() -> int:
    """The `vector2` command line. Gives the exit code."""

def remote_scope(tenant: str, user: str) -> object:
    """The events of a call of another service, for `vector2._remote`."""

def remote_asker(tenant: str, user: str, permissions: list[str], seconds: float, depth: int) -> Asker:
    """The asker of a call of another service."""

def remote_asker_end(asker: Asker) -> None: ...

class Served:
    trace: str
    def finish(self, failed: bool) -> None: ...

def remote_served(traceparent: str, name: str) -> Served: ...


def test_run(on: bool) -> None: ...
def test_clock(offset: int) -> bool: ...
def test_clock_offset() -> int: ...
def time_micros() -> int: ...
