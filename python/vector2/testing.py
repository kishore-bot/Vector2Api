"""Scenario helpers for testing an app through its HTTP/3 interface."""

import asyncio
import functools
import inspect
import json
import sys
import tempfile
import typing
from collections.abc import Awaitable, Callable, Coroutine, Mapping
from contextlib import AsyncExitStack
from dataclasses import dataclass, field
from functools import wraps
from pathlib import Path
from typing import Annotated, Any, Self

import pytest

from vector2 import _native
from vector2.api.app import App
from vector2.api.certificate import dev_certificate
from vector2.cli.call import find, target
from vector2.config.settings import FILE
from vector2.core import osfs
from vector2.core.errors import CliError, StartupError
from vector2.core.graph import Node
from vector2.core.unit import Named, provider


def scenario[**P, T](function: Callable[P, Coroutine[Any, Any, T]]) -> Callable[P, T]:
    """Run an async scenario in its own event loop and keep its fixture signature."""
    if not inspect.iscoroutinefunction(function):
        raise TypeError("@scenario needs an async function. Define it with async def.")

    @wraps(function)
    def run(*args: P.args, **kwargs: P.kwargs) -> T:
        return asyncio.run(function(*args, **kwargs), loop_factory=osfs.selector_loop_factory())

    run.__vector_scenario__ = True
    return run


_MISSING = object()


@dataclass(frozen=True, slots=True)
class Reply:
    """The status and body returned by the server."""

    status: int
    body: bytes = field(repr=False)

    @property
    def json(self) -> Any:
        """Decode the response body as JSON."""
        try:
            return json.loads(self.body)
        except ValueError:
            raise AssertionError(f"HTTP {self.status} did not return valid JSON.") from None


class TestApp:
    """Serve an app on a temporary loopback port with a private local certificate."""

    __test__ = False

    def __init__(self, app: App):
        self._app = app
        self._stack: AsyncExitStack | None = None
        self._endpoint: tuple[str, str] | None = None
        self._jobs = None

    async def __aenter__(self) -> Self:
        if self._stack is not None:
            raise RuntimeError("TestApp is already active. Use one context at a time.")
        async with AsyncExitStack() as startup:
            self._stack = startup
            try:
                if events := self._app._graph.events:
                    events.enable_receipts()
                    startup.callback(events.disable_receipts)
                directory = startup.enter_context(tempfile.TemporaryDirectory(prefix="vector-test-tls-"))
                cert, key = dev_certificate(Path(directory))
                server = await startup.enter_async_context(
                    self._app._serve("127.0.0.1", 0, cert, key, None, persist_pulse=False, manual_jobs=True)
                )
                self._jobs = server._jobs
                self._endpoint = (f"https://127.0.0.1:{server.port}", str(cert))
                self._stack = startup.pop_all()
            except BaseException:
                self._stack = None
                raise
        return self

    async def __aexit__(self, *exc) -> None:
        stack = self._stack
        assert stack is not None
        self._endpoint = None
        try:
            await stack.__aexit__(*exc)
        finally:
            self._stack = None
            self._jobs = None

    async def run_due_jobs(self, *, max_jobs: int = 1000) -> int:
        """Run due jobs immediately and return the number of attempts made."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Run jobs inside an async with block.")
        if self._jobs is None:
            return 0
        return await self._jobs.run_due(max_jobs=max_jobs)

    def published_events(self) -> list[dict[str, str]]:
        """Return retained IDs and event names after their transaction committed."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Read events inside an async with block.")
        events = self._app._graph.events
        return [] if events is None else [dict(item) for item in events.receipts]

    def advance_jobs(self, by: str | float) -> None:
        """Advance the job clock without sleeping, without running any jobs yet."""
        if self._endpoint is None or self._jobs is None:
            raise RuntimeError("Advance the clock inside an active TestApp with jobs.")
        from vector2.jobs.api import _MAX_DELAY, _duration

        try:
            delay = _duration(by, _MAX_DELAY)
        except (TypeError, ValueError, OverflowError):
            raise ValueError("Advance the job clock by a duration from 0 to 365 days.") from None
        self._jobs.advance_clock(delay)
        self._app._graph.job_offset = self._jobs.offset

    def clear_cache(self) -> None:
        """Clear this test worker's cached methods and ORM query results."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Use it inside an async with block.")
        cache = self._app._graph.cache or self._app._graph._db_query_cache()
        if cache is not None:
            cache.clear()

    def advance_cache(self, by: str | float) -> None:
        """Advance cache expiry for this test worker without sleeping."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Use it inside an async with block.")
        cache = self._app._graph.cache or self._app._graph._db_query_cache()
        if cache is not None:
            from vector2.runtime.scope import seconds

            cache.advance(seconds(by))

    async def call(
        self,
        name: str,
        values: Mapping[str, str | int | float | bool] | None = None,
        *,
        data: object = _MISSING,
        token: str | None = None,
        timeout: float = 10,
    ) -> Reply:
        """Send one operation request with path/query values and optional JSON and bearer token."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Call it inside an async with block.")
        origin, cert = self._endpoint
        operation = find(self._app, name)
        arguments = [
            f"{key}={str(value).lower() if isinstance(value, bool) else value}"
            for key, value in (values or {}).items()
        ]
        try:
            path = target(operation, arguments)
        except CliError:
            names = ", ".join(p.name for p in (*operation.path_params, *operation.query_params))
            raise CliError(f"Check the path and query values for {operation.name}. "
                           f"Available parameters: {names or 'none'}.") from None
        headers = []
        body = b""
        if data is not _MISSING:
            try:
                body = json.dumps(data, allow_nan=False).encode()
            except (TypeError, ValueError):
                raise CliError("Pass JSON-compatible values as TestApp.call data.") from None
            headers.append(("content-type", "application/json"))
        if token is not None:
            headers.append(("authorization", f"Bearer {token}"))
        try:
            status, _, body = await asyncio.to_thread(
                _native.call, operation.method, origin + path, headers, body, cert, timeout,
            )
        except (OSError, ValueError):
            raise CliError(f"HTTP/3 call to {operation.name} failed. Check the request and its timeout.") from None
        return Reply(status, body)


class Expectation:
    """Assertions for a reply that keep response values out of failure messages."""

    def __init__(self, reply: Reply):
        self._reply = reply

    def success(self) -> Self:
        """Assert the HTTP status is in the 2xx range."""
        status = self._reply.status
        if not 200 <= status < 300:
            raise AssertionError(f"Expected HTTP success (2xx), got HTTP {status}.")
        return self

    def failure(self, status: int, code: str | None = None) -> Self:
        """Assert an HTTP error status and optionally a Vector error code."""
        if not 400 <= status < 600:
            raise ValueError("Pass an HTTP error status (400 to 599) to failure().")
        if status != self._reply.status:
            raise AssertionError(f"Expected HTTP {status}, got HTTP {self._reply.status}.")
        if code is not None:
            payload = self._reply.json
            envelope = payload.get("error") if isinstance(payload, dict) else None
            if not isinstance(envelope, dict) or envelope.get("code") != code:
                raise AssertionError(f"HTTP {status} did not return the expected Vector error code.")
        return self

    def equals(self, value: object) -> Self:
        """Assert the decoded JSON equals the expected value."""
        if self._reply.json != value:
            raise AssertionError(f"HTTP {self._reply.status} returned different JSON than expected.")
        return self


def expect(reply: Reply) -> Expectation:
    """Start a chain of assertions on an HTTP/3 reply."""
    return Expectation(reply)


# Declarative test classes: `@app_test` and `@unit_test`.
#
# A test class says by type what it needs. `api: TestApp` is the running app. `mail: Fake[Mail]` replaces
# Mail in the app for one test and records calls to it. Each test gets a new app and new fakes.


class SetupError(Exception):
    """A test class does not match its app. Raised when the test module is imported, before any test runs."""


class FakeError(Exception):
    """A fake was used in a way the test did not allow, such as a method with no answer."""


@dataclass(frozen=True, slots=True)
class Call:
    """One call to a fake: the positional and keyword arguments it got."""

    args: tuple[object, ...]
    kwargs: dict[str, object]


_ANY = object()  # no return annotation: any answer, and None when not answered
_NONE = type(None)


class Fake[T]:
    """A stand-in for T in one test. Declare `mail: Fake[Mail]` in a test class; the framework puts it in the app
    in place of Mail, and fills the field. Each method of T records its calls. Answer a method, or the call fails."""

    def __init__(self) -> None:
        self._target: type = object
        self._returns: dict[str, object] = {}
        self._answers: dict[str, object] = {}
        self._calls: dict[str, list[Call]] = {}
        self._errors: list[str] = []
        self._provider: type = object
        self._shown: type = object  # the type that the field names, for messages

    def answer[R](self, method: Callable[..., Awaitable[R] | R], value: R) -> None:
        """Set what `method` returns from now on. The value must have the method's return type."""
        name = self._name_of(method)
        expected = self._returns[name]
        owner = getattr(method, "__qualname__", name)
        if expected is _NONE and value is not None:
            raise FakeError(f"{self._label()}.answer({owner}, ...): {name} returns None. "
                            "Answer with None, or leave it out.")
        if isinstance(expected, type) and expected is not _NONE and not _isinstance(value, expected):
            article = "an" if expected.__name__[:1].lower() in "aeiou" else "a"
            raise FakeError(f"{self._label()}.answer({owner}, ...): {name} returns "
                            f"{expected.__name__}, not {type(value).__name__}. Answer with {article} {expected.__name__}.")
        self._answers[name] = value

    def calls(self, method: Callable[..., object]) -> list[Call]:
        """Every call to `method` in this test, in order."""
        return list(self._calls.get(self._name_of(method), []))

    def _label(self) -> str:
        return f"Fake[{self._shown.__name__}]"

    def _name_of(self, method: Callable[..., object]) -> str:
        name = getattr(method, "__name__", "")
        if name not in self._returns:
            methods = ", ".join(sorted(self._returns)) or "none"
            raise FakeError(f"{self._label()} has no method {name or repr(method)}. Its methods are: {methods}.")
        return name

    def _bind(self, target: type, label: str | None, scope: str, shown: type | None = None) -> None:
        """Make the provider class of this fake: a subclass of `target` whose methods record into this object.
        `shown` is the type the field names, which is `target` itself unless the provider is a subclass."""
        self._target = target
        self._shown = shown or target
        namespace: dict[str, object] = {"__init__": _no_init, "__module__": target.__module__,
                                        "__qualname__": f"Fake{target.__name__}"}
        for name, real in inspect.getmembers(target, inspect.isfunction):
            if not name.startswith("_"):
                self._returns[name] = _return_type(real)
                namespace[name] = _fake_method(self, name, real)
        cls = type(f"Fake{target.__name__}", (target,), namespace)
        gives = target if getattr(target, "_is_protocol", False) else None
        self._provider = provider(cls, scope=scope, name=label, gives=gives)

    def _record(self, name: str, args: tuple[object, ...], kwargs: dict[str, object]) -> object:
        self._calls.setdefault(name, []).append(Call(args, kwargs))
        if name in self._answers:
            return self._answers[name]
        expected = self._returns[name]
        if expected is _ANY or expected is _NONE:
            return None
        message = (f"{self._label()} has no answer for {self._shown.__name__}.{name}, which must return "
                   f"{getattr(expected, '__name__', expected)}. In the test, call fake.answer("
                   f"{self._shown.__name__}.{name}, value) before the app calls it.")
        self._errors.append(message)
        raise FakeError(message)


def _no_init(self: object) -> None:
    """A fake takes no constructor arguments, so the framework can make it without the real needs."""


def _fake_method(fake: Fake, name: str, real: Callable[..., object]) -> Callable[..., object]:
    if inspect.iscoroutinefunction(real):
        async def method(self: object, *args: object, **kwargs: object) -> object:
            return fake._record(name, args, kwargs)
    else:
        def method(self: object, *args: object, **kwargs: object) -> object:
            return fake._record(name, args, kwargs)
    method.__name__ = name
    return method


def _return_type(function: Callable[..., object]) -> object:
    try:
        hints = typing.get_type_hints(function)
    except (NameError, TypeError, AttributeError):  # an unresolved annotation: no check
        return _ANY
    if "return" not in hints:
        return _ANY
    return _NONE if hints["return"] is None else hints["return"]


def _isinstance(value: object, expected: type) -> bool:
    try:
        return isinstance(value, expected)
    except TypeError:  # a protocol that is not runtime checkable
        return True


@dataclass(frozen=True, slots=True)
class _Need:
    """One field of a test class: a fake, the app client, or the unit under test."""

    name: str
    kind: str  # "fake", "client" or "unit"
    target: type | None = None  # the provider's own class, which the fake extends
    label: str | None = None
    scope: str = "app"
    shown: type | None = None  # the type that the field names


def app_test(app: App) -> Callable[[type], type]:
    """Turn a test class into tests that run `app` over HTTP/3, one new app per test.

    Fields: `api: TestApp` is the running app. `name: Fake[Type]` replaces a provider of Type for that test.
    Each `async def` method becomes a test named `test_<method>`. Use `@cases` to run it with several inputs.
    """
    template = app

    def decorate(cls: type) -> type:
        _check_class(cls)
        needs = _needs(cls, template, unit=None)
        build = lambda replace: _rebuild(template, replace)
        _probe(cls, needs, build)
        return _install(cls, needs, build, unit=None)

    return decorate


def unit_test(unit: type) -> Callable[[type], type]:
    """Turn a test class into tests of one unit, with no server and no network. Fields: `name: Unit` is the unit
    under test (its fields are filled from the app), and `name: Fake[Type]` replaces a provider of Type."""
    file = sys._getframe(1).f_globals.get("__file__")
    template = App(unit, config=Path(file).with_name(FILE) if file else {})

    def decorate(cls: type) -> type:
        _check_class(cls)
        needs = _needs(cls, template, unit=unit)
        build = lambda replace: _rebuild(template, replace)
        _probe(cls, needs, build)
        return _install(cls, needs, build, unit=unit)

    return decorate


def cases(**named: tuple[object, ...]) -> Callable[[Callable], Callable]:
    """Run a test once for each named case. The case values match the method's parameters, in order.

        @cases(empty=("", 400), good=("pen", 200))
        async def checks_the_product(self, product: str, status: int): ...
    """

    def decorate(function: Callable) -> Callable:
        params = list(inspect.signature(function).parameters)[1:]  # without self
        if not params:
            raise SetupError(f"{function.__qualname__} has no parameters, so it cannot take @cases. Remove @cases.")
        for case, values in named.items():
            if not isinstance(values, tuple) or len(values) != len(params):
                raise SetupError(f"{function.__qualname__}: case {case!r} must give {len(params)} values, "
                                 f"for {', '.join(params)}.")
        rows = [pytest.param(*values, id=case) for case, values in named.items()]
        return pytest.mark.parametrize(", ".join(params), rows)(function)

    return decorate


def _check_class(cls: type) -> None:
    if not cls.__name__.startswith("Test"):
        raise SetupError(f"{cls.__name__}: a test class must start with Test, or pytest does not run it. "
                         f"Rename it to Test{cls.__name__}.")
    if "__init__" in vars(cls):
        raise SetupError(f"{cls.__name__}: a test class must not have __init__. Declare its fields with types.")


def _probe(cls: type, needs: list[_Need], build: Callable[[list[type]], App]) -> None:
    """Build the app once per fake field, now, so a wrong field fails when the module is imported."""
    for need in needs:
        if need.kind != "fake":
            continue
        handle = Fake()
        handle._bind(need.target, need.label, need.scope, need.shown)
        try:
            app = build([handle._provider])
        except StartupError as error:
            raise SetupError(f"{cls.__name__}.{need.name}: {error}") from None
        _check_used(app, {need.name: handle})


def _rebuild(template: App, replace: list[type]) -> App:
    units, options = template._recipe
    return App(*units, **options, replace=replace)


def _needs(cls: type, template: App, unit: type | None) -> list[_Need]:
    try:
        hints = typing.get_type_hints(cls, include_extras=True)
    except NameError as error:
        raise SetupError(f"{cls.__name__}: {error}. Import every name that its field types use.") from None
    needs = []
    for name, hint in hints.items():
        if typing.get_origin(hint) is Fake:
            (inner,) = typing.get_args(hint)
            target, label = inner, None
            inner_type = typing.get_args(inner)[0] if typing.get_origin(inner) is Annotated else inner
            if typing.get_origin(inner) is Annotated:
                target = typing.get_args(inner)[0]
                label = next((m.name for m in typing.get_args(inner)[1:] if isinstance(m, Named)), None)
            node = _provider_of(cls, name, template, target, label)
            needs.append(_Need(name, "fake", node.provides, label, node.scope, shown=inner_type))
        elif hint is TestApp and unit is None:
            needs.append(_Need(name, "client"))
        elif unit is not None and hint is unit:
            needs.append(_Need(name, "unit"))
        elif hint is TestApp:
            raise SetupError(f"{cls.__name__}.{name}: TestApp needs @app_test. A unit test has no server: "
                             f"declare the unit instead, as {name}: {unit.__name__}.")
        else:
            shown = getattr(hint, "__name__", repr(hint))
            raise SetupError(f"{cls.__name__}.{name}: {shown} is not a test field. Write {name}: Fake[{shown}] "
                             "to replace it in the app, or name the thing under test.")
    return needs


def _provider_of(cls: type, name: str, template: App, target: type, label: str | None) -> Node:
    """The provider that the fake replaces. Exactly one provider of this flavor must match, as in replace=."""
    graph = template._graph
    # Every flavor counts, as in replace=: a provider of another flavor can still be replaced.
    found = [node for node in graph._pool(target, None, every=True) if node.label == label and not node.collects
             and (node.provides is target or target in getattr(node.provides, "__mro__", ()))]
    active = [node for node in found if node.flavors is None or graph._config.flavor in node.flavors]
    named = f" named {label!r}" if label else ""
    if not found:
        raise SetupError(f"{cls.__name__}.{name}: nothing in the app gives {target.__name__}{named}. Remove the "
                         f"field, or add a @provider for {target.__name__}.")
    if len(active) > 1:
        titles = ", ".join(node.name for node in active)
        raise SetupError(f"{cls.__name__}.{name}: {len(active)} providers give {target.__name__}{named}: {titles}. "
                         "Name the one to replace with Annotated[Type, Named('...')] in the field.")
    return (active or found)[0]



def _install(cls: type, needs: list[_Need], build: Callable[[list[type]], App], *, unit: type | None) -> type:
    """Replace each `async def` with a sync test that pytest runs without any plugin."""
    for name, method in list(vars(cls).items()):
        if name.startswith("_") or not inspect.iscoroutinefunction(method):
            continue
        test_name = name if name.startswith("test_") else f"test_{name}"
        if test_name in vars(cls):
            raise SetupError(f"{cls.__name__}: {test_name} is already a method. Rename one of them.")
        delattr(cls, name)
        setattr(cls, test_name, _test(needs, build, method, unit))
    return cls


def _test(needs: list[_Need], build: Callable[[list[type]], App], method: Callable, unit: type | None) -> Callable:
    @functools.wraps(method)
    def test(self: object, **kwargs: object) -> None:
        run = _run_app if unit is None else functools.partial(_run_unit, unit)
        asyncio.run(run(self, needs, build, method, kwargs), loop_factory=osfs.selector_loop_factory())

    return test


def _handles(needs: list[_Need]) -> dict[str, Fake]:
    """One fresh fake per fake field, bound to its target and scope."""
    handles = {}
    for need in needs:
        if need.kind == "fake":
            assert need.target is not None
            handle: Fake = Fake()
            handle._bind(need.target, need.label, need.scope, need.shown)
            handles[need.name] = handle
    return handles


def _problems(handles: dict[str, Fake]) -> list[str]:
    return [error for handle in handles.values() for error in handle._errors]


def _check_used(app: App, handles: dict[str, Fake]) -> None:
    """A fake that nothing asks for is an error: it would never be used, so the test would prove nothing."""
    for name, handle in handles.items():
        node = next(node for node in app._graph.providers if node.source is handle._provider)
        if not node.used_by:
            raise SetupError(f"{handle._label()}: nothing in the app asks for {handle._shown.__name__}. "
                             f"Remove the field {name}, or use the unit that needs it.")


async def _run_app(instance: object, needs: list[_Need], build: Callable[[list[type]], App],
                   method: Callable, kwargs: dict[str, object]) -> None:
    handles = _handles(needs)
    app = build([handle._provider for handle in handles.values()])
    _check_used(app, handles)
    async with TestApp(app) as client:
        for need in needs:
            setattr(instance, need.name, client if need.kind == "client" else handles.get(need.name))
        try:
            await method(instance, **kwargs)
        except BaseException as error:
            if problems := _problems(handles):
                raise FakeError("; ".join(problems)) from error
            raise
    if problems := _problems(handles):
        raise FakeError("; ".join(problems))


async def _run_unit(unit: type, instance: object, needs: list[_Need], build: Callable[[list[type]], App],
                    method: Callable, kwargs: dict[str, object]) -> None:
    handles = _handles(needs)
    app = build([handle._provider for handle in handles.values()])
    _check_used(app, handles)
    async with app._graph.running():
        for need in needs:
            if need.kind == "unit":
                setattr(instance, need.name, app._graph.values[app._graph.units[unit]])
            elif need.kind == "fake":
                setattr(instance, need.name, handles[need.name])
        await method(instance, **kwargs)
    if problems := _problems(handles):
        raise FakeError("; ".join(problems))

