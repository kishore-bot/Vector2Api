"""Scenario helpers for testing an app through its HTTP/3 interface."""

import asyncio
import functools
import inspect
import json
import sys
import tempfile
import types
import typing
from collections.abc import AsyncIterator, Awaitable, Callable, Coroutine, Mapping, Sequence
from contextlib import AsyncExitStack, asynccontextmanager
from dataclasses import dataclass, field
from functools import wraps
from pathlib import Path
from typing import Annotated, Any, Literal, Self, TypeVar

from vector2 import _native
from vector2.api.app import App
from vector2.api.certificate import dev_certificate
from vector2.api.address import find, target
from vector2.config.settings import FILE, Source, _test_database
from vector2.core import osfs
from vector2.core.errors import CliError, StartupError
from vector2.core.contract import contract_of
from vector2.core.graph import Node
from vector2.core.graph import _provider as _graph_provider
from vector2.core.unit import PROVIDER_SCOPE, UNIT_PATH, Named, provider
from vector2.data.db import Db
from vector2.data.query_observer import Observer, QueryCount


def scenario[**P, T](function: Callable[P, Coroutine[Any, Any, T]]) -> Callable[P, T]:
    """Run an async scenario in its own event loop and keep its fixture signature."""
    if not inspect.iscoroutinefunction(function):
        raise TypeError("@scenario needs an async function. Define it with async def.")

    @wraps(function)
    def run(*args: P.args, **kwargs: P.kwargs) -> T:
        return asyncio.run(function(*args, **kwargs), loop_factory=osfs.selector_loop_factory())

    setattr(run, "__vector_scenario__", True)  # noqa: B010 - a dunder name set on a function for pyright
    return run


_MISSING = object()


@dataclass(frozen=True, slots=True)
class Reply:
    """The status and body returned by the server."""

    status: int
    body: bytes = field(repr=False)
    headers: tuple[tuple[str, str], ...] = field(default=(), repr=False)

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
        self._queries = Observer()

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
                    self._app._serve(
                        "127.0.0.1", 0, cert, key, None, persist_pulse=False, manual_jobs=True,
                        query_observer=self._queries,
                    )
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

    @asynccontextmanager
    async def queries(self, *, at_most: int) -> AsyncIterator[QueryCount]:
        """Count database statements from requests on this TestApp during the block."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Assert queries inside an async with block.")
        with self._queries.queries(at_most) as captured:
            yield captured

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
        return await self.request(operation.method, path, headers=headers, body=body, timeout=timeout)

    async def request(
        self, method: str, path: str, *, headers: Sequence[tuple[str, str]] = (),
        body: bytes = b"", timeout: float = 10,
    ) -> Reply:
        """Send a raw HTTP/3 request to this TestApp's temporary listener."""
        if self._endpoint is None:
            raise RuntimeError("TestApp is inactive. Call it inside an async with block.")
        if not path.startswith("/") or path.startswith("//") or any(ch in path for ch in "\r\n"):
            raise ValueError("Pass an absolute path on this TestApp.")
        origin, cert = self._endpoint
        try:
            status, returned, body = await asyncio.to_thread(
                _native.call, method, origin + path, list(headers), body, cert, timeout,
            )
        except (OSError, ValueError):
            raise CliError("HTTP/3 call to the test app failed. Check the request and its timeout.") from None
        return Reply(status, body, tuple(returned))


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
            if isinstance(payload, dict) and payload.get("status") == status:
                envelope = payload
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
# Mail in the app for one test and records calls to it. `mail: FakeMail` takes a hand-written fake class.
# `real: Real[Prices]` keeps a real provider. Each test gets a new app and new fakes.


class SetupError(Exception):
    """A test class does not match its app. Raised when the test module is imported, before any test runs."""


class FakeError(Exception):
    """A fake was used in a way the test did not allow, such as a method with no answer."""


@dataclass(frozen=True, slots=True)
class Call:
    """One call to a fake: the positional and keyword arguments it got."""

    args: tuple[object, ...]
    kwargs: dict[str, object]


_NONE = type(None)


class Fake[T]:
    """A stand-in for T in one test. Declare `mail: Fake[Mail]` in a test class; the framework puts it in the app
    in place of Mail, and fills the field. Each method of T records its calls. Answer a method, or the call fails.

    For a unit, only its @contract methods can be answered: another unit can call nothing else. Attributes and
    properties of T are read from `attribute(name, value)`; reading one that was not set fails the test."""

    def __init__(self) -> None:
        self._target: type = object
        self._shown: type = object  # the type that the field names, for messages
        self._returns: dict[str, object] = {}
        self._params: dict[str, dict[str, object]] = {}
        self._signatures: dict[str, inspect.Signature] = {}
        self._answers: dict[str, object] = {}
        self._calls: dict[str, list[Call]] = {}
        self._private: set[str] = set()
        self._member_names: set[str] = set()
        self._attributes: dict[str, object] = {}
        self._errors: list[str] = []
        self._provider: type = object

    def answer[R](self, method: Callable[..., Awaitable[R] | R], value: R) -> None:
        """Set what `method` returns from now on. The value must have the method's return type. For a generic
        method (such as Db.get), the type is checked when the app calls it, against the model that it passed."""
        name = self._name_of(method)
        expected = self._returns[name]
        if not _matches(value, expected):
            raise FakeError(f"{self._label()}.answer({self._shown.__name__}.{name}, ...): {name} returns "
                            f"{_describe(expected)}, not {type(value).__name__}. Answer with a value of that type.")
        self._answers[name] = value

    def attribute(self, name: str, value: object) -> None:
        """Set a public attribute or property of T for this test, such as `self.db.attribute("long_transaction", 2.0)`."""
        if name not in self._member_names:
            attributes = ", ".join(sorted(self._member_names)) or "none"
            raise FakeError(f"{self._label()} has no attribute {name}. Its attributes are: {attributes}.")
        self._attributes[name] = value

    def calls(self, method: Callable[..., object]) -> list[Call]:
        """Every call to `method` in this test, in order."""
        return list(self._calls.get(self._name_of(method), []))

    def _label(self) -> str:
        return f"Fake[{self._shown.__name__}]"

    def _name_of(self, method: Callable[..., object]) -> str:
        name = getattr(method, "__name__", "")
        if name in self._private:
            raise FakeError(f"{self._shown.__name__}.{name} is not a @contract method, so another unit cannot call "
                            "it. Answer a @contract method instead.")
        if name not in self._returns:
            methods = ", ".join(sorted(self._returns)) or "none"
            raise FakeError(f"{self._label()} has no method {name or repr(method)}. Its methods are: {methods}.")
        return name

    def _bind(self, target: type, label: str | None, scope: Literal["app", "request"],
              shown: type | None = None) -> None:
        """Make the provider class of this fake: a subclass of T whose methods record into this object. For a unit,
        only the @contract methods are answerable; the others refuse with a message. Attributes are `_Member`s."""
        self._target = target
        self._shown = shown or target
        owner = self._shown.__name__
        unit_target = _is_unit(target)
        contract = contract_of(target) if unit_target else None
        namespace: dict[str, object] = {"__init__": _no_init, "__module__": target.__module__,
                                        "__qualname__": f"Fake{owner}"}
        namespace |= _members(target, owner, self)
        self._member_names = {name for name, value in namespace.items() if isinstance(value, _Member)}
        for name, real in inspect.getmembers(target, inspect.isfunction):
            if name.startswith("_"):
                continue
            if contract is not None and name not in contract:
                self._private.add(name)
                namespace[name] = _refuse_call(self, owner, name)
                continue
            self._returns[name] = _return_hint(real, owner, name)
            self._params[name] = _hints(real)
            self._signatures[name] = inspect.signature(real)
            namespace[name] = _fake_method(self, name, real)
        cls = type(f"Fake{owner}", (target,), namespace)
        provider(cls, scope=scope, name=label, gives=target)  # marks the class in place
        if unit_target:
            setattr(cls, "__vector_fake_unit__", target)
        self._provider = cls

    def _record(self, name: str, args: tuple[object, ...], kwargs: dict[str, object]) -> object:
        owner = f"{self._shown.__name__}.{name}"
        try:
            bound = self._signatures[name].bind(None, *args, **kwargs)
        except TypeError as error:
            message = (f"{owner} got arguments the real method does not take: {error}. "
                       "The app called it with the wrong arguments.")
            self._errors.append(message)
            raise FakeError(message) from None
        self._calls.setdefault(name, []).append(Call(args, kwargs))
        expected = _concrete(self._returns[name], _bound_types(self._params[name], bound.arguments))
        if name in self._answers:
            value = self._answers[name]
            if not _matches(value, expected):
                message = (f"{self._label()} answered {owner} with {type(value).__name__}, but {owner} returns "
                           f"{_describe(expected)} for this call. Answer with a value of that type.")
                self._errors.append(message)
                raise FakeError(message)
            return value
        if expected is _NONE:
            return None
        message = (f"{self._label()} has no answer for {owner}, which must return {_describe(expected)}. "
                   f"In the test, call fake.answer({owner}, value) before the app calls it.")
        self._errors.append(message)
        raise FakeError(message)


class _Member:
    """A public attribute or property of T. The fake does not have it unless the test sets it with `attribute`."""

    def __init__(self, fake: Fake, owner: str, name: str) -> None:
        self.fake = fake
        self.owner = owner
        self.name = name

    def __get__(self, obj: object, objtype: type | None = None) -> object:
        if obj is None:
            return self
        if self.name in self.fake._attributes:
            return self.fake._attributes[self.name]
        message = (f"{self.owner}.{self.name} is read, but the fake does not have it. In the test, set it first: "
                   f'self.<field>.attribute("{self.name}", value).')
        self.fake._errors.append(message)
        raise FakeError(message)

    def __set__(self, obj: object, value: object) -> None:
        self.fake._attributes[self.name] = value




# Marks a real provider in a test class: `prices: Real[Prices]`. The field is the real instance, and pyright sees
# Prices. In a unit test it is the only real part: everything it needs that is not declared becomes a strict fake.
type Real[T] = T


def _no_init(self: object) -> None:
    """A fake takes no constructor arguments, so the framework can make it without the real needs."""


def _fake_method(fake: Fake, name: str, real: Callable[..., object]) -> Callable[..., object]:
    method: Callable[..., object]
    if inspect.iscoroutinefunction(real):
        async def async_method(self: object, *args: object, **kwargs: object) -> object:
            return fake._record(name, args, kwargs)
        method = async_method
    else:
        def sync_method(self: object, *args: object, **kwargs: object) -> object:
            return fake._record(name, args, kwargs)
        method = sync_method
    method.__name__ = name
    return method


def _check_target(target: type, where: str) -> None:
    """The checks that a fake needs from its type, without any provider: no property or attribute, and a return
    type for every method."""
    owner = target.__name__
    _members(target, owner, Fake())  # refuses the members a fake cannot take
    for name, real in inspect.getmembers(target, inspect.isfunction):
        if not name.startswith("_"):
            _return_hint(real, owner, name)


def _members(target: type, owner: str, fake: Fake) -> dict[str, object]:
    """Attributes and properties of T become `_Member`s, which fail when read unless set. Static and class methods,
    generators and nested classes are refused now, with the text that says what to write."""
    namespace: dict[str, object] = {}
    for klass in target.__mro__:
        if klass is object:
            continue
        for name in inspect.get_annotations(klass):
            if not name.startswith("_"):
                namespace[name] = _Member(fake, owner, name)
    for name in dir(target):
        if name.startswith("_"):
            continue
        attribute = inspect.getattr_static(target, name)
        if inspect.isfunction(attribute):
            if inspect.isasyncgenfunction(attribute) or inspect.isgeneratorfunction(attribute):
                raise SetupError(f"{owner}.{name} is a generator. A fake supports plain methods only. "
                                 "Remove the field, or make it a method.")
            continue
        if isinstance(attribute, staticmethod):
            raise SetupError(f"{owner}.{name} is a static method. A fake supports plain methods only. "
                             "Remove the field, or make it a method.")
        if isinstance(attribute, classmethod):
            raise SetupError(f"{owner}.{name} is a class method. A fake supports plain methods only. "
                             "Remove the field, or make it a method.")
        if isinstance(attribute, type):
            raise SetupError(f"{owner}.{name} is a nested class. A fake supports plain methods only. "
                             "Remove the field, or make it a method.")
        namespace[name] = _Member(fake, owner, name)
    return namespace


def _refuse_call(fake: Fake, owner: str, name: str) -> Callable[..., object]:
    """A method of a unit that is not @contract: another unit cannot call it, so the fake refuses it with the text."""
    def refuse(self: object, *args: object, **kwargs: object) -> object:
        message = (f"{owner}.{name} is not a @contract method, so another unit cannot call it. "
                   "Put @contract on it to let units call it.")
        fake._errors.append(message)
        raise FakeError(message)

    refuse.__name__ = name
    return refuse


def _is_unit(cls: object) -> bool:
    return isinstance(cls, type) and UNIT_PATH in vars(cls)


def _hints(function: Callable[..., object]) -> dict[str, object]:
    try:
        return typing.get_type_hints(function, include_extras=True)
    except (NameError, TypeError, AttributeError, SyntaxError):
        return {}


def _bound_types(hints: dict[str, object], arguments: Mapping[str, object]) -> dict[TypeVar, type]:
    """The type that each type variable stands for in this call: a parameter `model: type[M]` binds M to the class
    that is passed. Other parameters bind nothing, so a generic return type is not checked for them."""
    bound: dict[TypeVar, type] = {}
    for param, hint in hints.items():
        if param == "return" or param not in arguments:
            continue
        parts = typing.get_args(hint) if typing.get_origin(hint) in (typing.Union, types.UnionType) else (hint,)
        for part in parts:
            if typing.get_origin(part) is type and isinstance(typing.get_args(part)[0], TypeVar):
                value = arguments[param]
                if isinstance(value, type):
                    bound[typing.get_args(part)[0]] = value
    return bound


def _concrete(hint: object, bound: dict[TypeVar, type]) -> object:
    """The return type with the type variables of this call replaced. An unbound variable stays, and matches anything."""
    if not bound:
        return hint
    if isinstance(hint, TypeVar):
        return bound.get(hint, hint)
    origin = typing.get_origin(hint)
    args = typing.get_args(hint)
    if not args:
        return hint
    new = tuple(_concrete(arg, bound) for arg in args)
    if origin in (typing.Union, types.UnionType):
        return typing.Union[new]
    if origin in (list, set, frozenset, dict, tuple):
        return typing.cast(Any, origin)[new]
    return hint


def _real_units(cls: type) -> list[type]:
    """The units that a test class declares as `Real[Unit]`."""
    try:
        hints = typing.get_type_hints(cls, include_extras=True)
    except (NameError, TypeError, AttributeError, SyntaxError):
        return []  # _needs reports the name that is missing
    real_units: list[type] = []
    for hint in hints.values():
        if typing.get_origin(hint) is Real and _is_unit(typing.get_args(hint)[0]):
            real_units.append(typing.get_args(hint)[0])
    return real_units


def _unit_fields(cls: type) -> list[type]:
    return [typing.cast(type, hint) for hint in _hints(cls).values() if _is_unit(hint)]


def _stub(target: type) -> type:
    """A placeholder for a unit that the unit under test uses. Each test replaces it with a fake, or with the real
    unit when the field says `Real[...]`. An undeclared one is a strict fake, as an undeclared provider is."""
    name = f"Stub{target.__name__}"
    # The fields of the unit are optional here (a default), so the stub does not ask for them: they are not needed.
    defaults = {field: None for field in _hints(target)}
    stub = type(name, (target,), {**defaults, "__module__": target.__module__, "__qualname__": name})
    provider(stub, gives=target)  # marks the class in place
    return stub


def _unit_template(unit: type, real: list[type], config: Source | dict | None) -> App:
    """The unit's app. The units that it uses, directly or not, are stubs, except the real ones and their needs."""
    stubs: list[type] = []
    done: set[type] = {unit, *real}
    queue = [unit, *real]
    db_stub = False
    while queue:
        current = queue.pop()
        if not db_stub and any(hint is Db for hint in _hints(current).values()):
            # Building the app needs a Db provider; the test's fake replaces this one. Without a fake it is an error.
            stub = type("StubDb", (Db,), {"__init__": _no_init, "__module__": Db.__module__, "__qualname__": "StubDb"})
            provider(stub, gives=Db)  # marks the class in place
            stubs.append(stub)
            db_stub = True
        for hint in _unit_fields(current):
            if hint in done:
                continue
            done.add(hint)
            if hint in real:
                queue.append(hint)
            else:
                stubs.append(_stub(hint))
    return App(unit, *real, provide=stubs, config=config)  # type: ignore[arg-type]


def _return_hint(function: Callable[..., object], owner: str, name: str) -> object:
    """The return type of a method. It must exist and be one that `_matches` can check."""
    try:
        hints = typing.get_type_hints(function, include_extras=True)
    except (NameError, TypeError, AttributeError, SyntaxError) as error:
        raise SetupError(f"{owner}.{name}: cannot read the return type ({error}). Write it as a plain type.") from None
    if "return" not in hints:
        raise SetupError(f"{owner}.{name} has no return type. Add one, such as -> str, so that a fake knows "
                         "what to answer.")
    hint = hints["return"]
    _check_hint(hint, f"{owner}.{name}")
    return hint


def _check_hint(hint: object, where: str) -> None:
    if hint is None or hint is _NONE or hint is Any or isinstance(hint, TypeVar):
        return
    origin = typing.get_origin(hint)
    if origin is Annotated:
        return _check_hint(typing.get_args(hint)[0], where)
    if isinstance(hint, typing.TypeAliasType):
        return _check_hint(hint.__value__, where)
    if origin in (typing.Union, types.UnionType):
        for arg in typing.get_args(hint):
            _check_hint(arg, where)
        return
    if origin is typing.Literal:
        return
    if origin in (list, set, frozenset):
        (item,) = typing.get_args(hint)
        return _check_hint(item, where)
    if origin is dict:
        key, value = typing.get_args(hint)
        _check_hint(key, where)
        return _check_hint(value, where)
    if origin is tuple:
        for arg in typing.get_args(hint):
            if arg is not Ellipsis:
                _check_hint(arg, where)
        return
    if origin is None and isinstance(hint, type):
        return
    if isinstance(origin, type):  # a generic class, such as AbstractAsyncContextManager[None]: its origin is checked
        return
    raise SetupError(f"{where}: cannot check the return type {_describe(hint)}. Use a plain class, a union, "
                     "list, set, dict, tuple or Literal.")


def _matches(value: object, hint: object) -> bool:
    """True when `value` has the type `hint`. Containers are checked item by item."""
    if hint is Any or isinstance(hint, TypeVar):
        return True
    if hint is None or hint is _NONE:
        return value is None
    origin = typing.get_origin(hint)
    if origin is Annotated:
        return _matches(value, typing.get_args(hint)[0])
    if isinstance(hint, typing.TypeAliasType):
        return _matches(value, hint.__value__)
    if origin in (typing.Union, types.UnionType):
        return any(_matches(value, arg) for arg in typing.get_args(hint))
    if origin is typing.Literal:
        return value in typing.get_args(hint)
    if origin in (list, set, frozenset):
        (item,) = typing.get_args(hint)
        return isinstance(value, origin) and all(_matches(part, item) for part in value)  # type: ignore[union-attr]
    if origin is dict:
        key, item = typing.get_args(hint)
        return isinstance(value, dict) and all(_matches(k, key) and _matches(v, item) for k, v in value.items())
    if origin is tuple:
        args = typing.get_args(hint)
        if len(args) == 2 and args[1] is Ellipsis:
            return isinstance(value, tuple) and all(_matches(part, args[0]) for part in value)
        return isinstance(value, tuple) and len(value) == len(args) and all(
            _matches(part, arg) for part, arg in zip(value, args))
    if isinstance(hint, type):
        try:
            return isinstance(value, hint)
        except TypeError:  # a protocol that is not runtime checkable: its members must be there
            return all(hasattr(value, member) for member in typing.get_protocol_members(hint))
    if isinstance(origin, type):
        return isinstance(value, origin)
    return False


def _describe(hint: object) -> str:
    if isinstance(hint, TypeVar):
        return hint.__name__
    if hint is None or hint is _NONE:
        return "None"
    if hint is Any:
        return "Any"
    if isinstance(hint, typing.TypeAliasType):
        return hint.__name__
    if isinstance(hint, type) and typing.get_origin(hint) is None:
        return hint.__name__
    return str(hint).replace("typing.", "")


@dataclass(frozen=True, slots=True)
class _Need:
    """One field of a test class: a fake, a hand-written fake, a real provider, the app client or the unit."""

    name: str
    kind: str  # "fake", "hand", "real", "client" or "unit"
    target: type = object  # the type that the provider gives
    label: str | None = None
    scope: Literal["app", "request"] = "app"
    shown: type = object  # the type that the field names
    source: object = None  # the provider's class or function, for hand and real fields
    cls: type = object  # the hand-written fake class


def app_test(app: App) -> Callable[[type], type]:
    """Turn a test class into tests that run `app` over HTTP/3, one new app per test.

    Fields: `api: TestApp` is the running app. `name: Fake[Type]` replaces a provider of Type for that test, and
    `name: FakeClass` uses a hand-written fake class in its place. `name: Real[Type]` is the real provider.
    Each `async def` method becomes a test named `test_<method>`. Use `@cases` to run it with several inputs.
    """
    template = app

    def decorate(cls: type) -> type:
        _check_class(cls)
        needs = _needs(cls, template, unit=None)
        _probe(cls, needs, template)
        return _install(cls, needs, template, unit=None)

    return decorate


def unit_test(unit: type, *, config: Source | None = None) -> Callable[[type], type]:
    """Turn a test class into tests of one unit, with no server and no network.

    Fields: `name: Unit` is the unit under test. Every provider that the unit needs (also indirectly) becomes a
    strict fake unless it is declared: `name: Fake[Type]`, or a hand-written class. `name: Real[Type]` is the only
    way to get a real one. A `Db` that is not declared is an error: a unit test never connects to a database.
    """
    if config is None:
        file = sys._getframe(1).f_globals.get("__file__")
        config = Path(file).with_name(FILE) if file else {}

    def decorate(cls: type) -> type:
        _check_class(cls)
        template = _unit_template(unit, _real_units(cls), config)
        needs = _needs(cls, template, unit=unit)
        _probe(cls, needs, template)
        _unit_app(template, needs)  # refuses an undeclared Db now, before any test runs
        return _install(cls, needs, template, unit=unit)

    return decorate


def cases(**named: tuple[object, ...]) -> Callable[[Callable], Callable]:
    """Run a test once for each named case. The values fill the first parameters of the method, in order. Any
    other parameter is a pytest fixture.

        @cases(empty=("", 400), good=("pen", 200))
        async def checks_the_product(self, product: str, status: int, tmp_path): ...
    """
    import pytest  # only here: the rest of this module works where pytest is not installed

    def decorate(function: Callable) -> Callable:
        name = function.__qualname__
        params = list(inspect.signature(function).parameters)[1:]  # without self
        if not params:
            raise SetupError(f"{name} has no parameters, so it cannot take @cases. Remove @cases.")
        if not named:
            raise SetupError(f"{name}: give at least one case, such as @cases(good=(\"pen\", 200)).")
        first = next(iter(named))
        width = len(named[first]) if isinstance(named[first], tuple) else 0
        if width == 0:
            raise SetupError(f"{name}: case {first!r} must be a tuple of at least one value.")
        for case, values in named.items():
            if not isinstance(values, tuple):
                raise SetupError(f"{name}: case {case!r} must be a tuple of values.")
            if len(values) != width:
                raise SetupError(f"{name}: case {case!r} gives {len(values)} values, but the first case gives "
                                 f"{width}. Every case gives the same number.")
        if width > len(params):
            raise SetupError(f"{name}: case {first!r} gives {width} values, but the method has {len(params)} "
                             "parameters after self. Remove a value.")
        rows = [pytest.param(*values, id=case) for case, values in named.items()]
        return pytest.mark.parametrize(",".join(params[:width]), rows)(function)

    return decorate


def _check_class(cls: type) -> None:
    if not cls.__name__.startswith("Test"):
        raise SetupError(f"{cls.__name__}: a test class must start with Test, or pytest does not run it. "
                         f"Rename it to Test{cls.__name__}.")
    if "__init__" in vars(cls):
        raise SetupError(f"{cls.__name__}: a test class must not have __init__. Declare its fields with types.")


def _probe(cls: type, needs: list[_Need], template: App) -> None:
    """Build the app once per declared fake now, so a wrong field fails when the module is imported."""
    for need in needs:
        if need.kind == "fake":
            handle = Fake()
            handle._bind(need.target, need.label, need.scope, need.shown)
            source = handle._provider
        elif need.kind == "hand":
            source = need.cls
        else:
            continue
        drop = [(n.target, n.label) for n in needs if n.kind in ("fake", "hand")]
        try:
            app = _rebuild(template, [source], drop)
        except StartupError as error:
            raise SetupError(f"{cls.__name__}.{need.name}: {error}") from None
        node = next(n for n in app._graph.providers if n.source is source)
        if not node.used_by:
            shown = (need.shown if need.shown is not object else need.cls).__name__
            raise SetupError(f"{cls.__name__}.{need.name}: nothing in the app asks for {shown}. "
                             f"Remove the field {need.name}, or use the unit that needs it.")


def _rebuild(template: App, extra: Sequence[object], drop: Sequence[tuple[object, str | None]]) -> App:
    """The template's app again, with `extra` replacements. An app-level replace= of the same provider as a field
    is left out: the field wins. A fake of a unit that is in the app takes the unit's place (it is `provide=`)."""
    units, recipe = template._recipe
    options: dict[str, Any] = dict(recipe)
    kept = []
    for item in recipe["replace"]:
        node = next(n for n in template._graph.providers if n.source is item)
        if not any(node.provides is target and node.label == label for target, label in drop):
            kept.append(item)
    fake_units = {getattr(s, "__vector_fake_unit__") for s in extra if hasattr(s, "__vector_fake_unit__")
                  and getattr(s, "__vector_fake_unit__") in units}
    provided = [s for s in extra if getattr(s, "__vector_fake_unit__", None) in fake_units]
    replaced = [s for s in extra if s not in provided]
    options["provide"] = [*recipe["provide"], *provided]
    return App(*[u for u in units if u not in fake_units], **(options | {"replace": [*kept, *replaced]}))  # type: ignore[arg-type]


def _needs(cls: type, template: App, unit: type | None) -> list[_Need]:
    try:
        hints = typing.get_type_hints(cls, include_extras=True)
    except NameError as error:
        raise SetupError(f"{cls.__name__}: {error}. Import every name that its field types use.") from None
    needs = []
    for name, hint in hints.items():
        origin = typing.get_origin(hint)
        if origin is Fake or origin is Real:
            (inner,) = typing.get_args(hint)
            target, label = _split_label(inner)
            if _is_unit(target):
                if origin is Fake:
                    needs.append(_Need(name, "fake", target, None, "app", target))
                else:
                    needs.append(_Need(name, "real_unit", target, None, "app", target))
                continue
            if origin is Fake:
                _check_target(target, f"{cls.__name__}.{name}")  # the shape first, then the provider
            node = _provider_of(cls, name, template, target, label)
            if origin is Real:
                if node.scope == "request":
                    raise SetupError(f"{cls.__name__}.{name}: {target.__name__} is per request. A test class can "
                                     "only take an app-wide real provider; use Fake[...] for it.")
                needs.append(_Need(name, "real", node.provides, label, node.scope, target, node.source))
            else:
                needs.append(_Need(name, "fake", node.provides, label, node.scope, target))
        elif isinstance(hint, type) and PROVIDER_SCOPE in vars(hint):
            node = _graph_provider(hint)
            if node.scope == "request":
                raise SetupError(f"{cls.__name__}.{name}: {hint.__name__} is per request. A hand-written fake "
                                 "must be app-wide.")
            if node.takes:
                raise SetupError(f"{cls.__name__}.{name}: {hint.__name__} takes constructor parameters. A "
                                 "hand-written fake takes none; write its needs as fields or use Fake[...].")
            _provider_of(cls, name, template, node.provides, node.label)
            needs.append(_Need(name, "hand", node.provides, node.label, node.scope, node.provides, None, hint))
        elif hint is TestApp and unit is None:
            needs.append(_Need(name, "client"))
        elif unit is not None and hint is unit:
            needs.append(_Need(name, "unit"))
        elif hint is TestApp:
            raise SetupError(f"{cls.__name__}.{name}: TestApp needs @app_test. A unit test has no server: "
                             f"declare the unit instead, as {name}: {unit.__name__ if unit else 'the unit'}.")
        else:
            shown = getattr(hint, "__name__", repr(hint))
            raise SetupError(f"{cls.__name__}.{name}: {shown} is not a test field. Write {name}: Fake[{shown}] "
                             "to replace it in the app, a hand-written fake class, or Real[...] for a real one.")
    return needs


def _split_label(inner: object) -> tuple[type, str | None]:
    if typing.get_origin(inner) is Annotated:
        base = typing.get_args(inner)[0]
        label = next((m.name for m in typing.get_args(inner)[1:] if isinstance(m, Named)), None)
        return base, label
    return inner, None  # type: ignore[return-value]


def _provider_of(cls: type, name: str, template: App, target: type, label: str | None) -> Node:
    """The provider that a field stands for. Exactly one provider of this flavor must match, as in replace=."""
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


def _install(cls: type, needs: list[_Need], template: App, *, unit: type | None) -> type:
    """Replace each `async def` with a sync test that pytest runs without any plugin. Methods of base classes
    become tests of this class too, so a shared base can hold fields and tests."""
    seen: set[str] = set()
    for klass in cls.__mro__:
        if klass is object:
            continue
        for name, value in list(vars(klass).items()):
            if name.startswith("_") or name in seen:
                continue
            seen.add(name)
            if getattr(value, "__vector_test__", False):
                continue
            if not inspect.iscoroutinefunction(value):
                if name.startswith("test_") and inspect.isfunction(value):
                    raise SetupError(f"{cls.__name__}.{name} must be async def. Every app test runs in its own "
                                     "event loop.")
                continue
            test_name = name if name.startswith("test_") else f"test_{name}"
            if test_name in vars(cls) and test_name != name:
                raise SetupError(f"{cls.__name__}: {test_name} is already a method. Rename one of them.")
            if klass is cls:
                delattr(cls, name)
            setattr(cls, test_name, _test(needs, template, value, unit))
    if not any(name.startswith("test_") for name in dir(cls)):
        raise SetupError(f"{cls.__name__} has no tests. Add an async def method, such as "
                         "async def checks_the_app(self).")
    return cls


def _test(needs: list[_Need], template: App, method: Callable, unit: type | None) -> Callable:
    @functools.wraps(method)
    def test(self: object, **kwargs: object) -> None:
        run = _run_app if unit is None else functools.partial(_run_unit, unit)
        asyncio.run(run(self, needs, template, method, kwargs), loop_factory=osfs.selector_loop_factory())

    test.__vector_test__ = True  # type: ignore[attr-defined]
    return test


def _handles(needs: list[_Need]) -> dict[str, Fake]:
    """One fresh fake per declared fake field, bound to its target and scope."""
    handles = {}
    for need in needs:
        if need.kind == "fake":
            assert need.target is not None
            handle: Fake = Fake()
            handle._bind(need.target, need.label, need.scope, need.shown)
            handles[need.name] = handle
    return handles


def _problems(handles: list[Fake]) -> list[str]:
    return [error for handle in handles for error in handle._errors]


def _value(app: App, source: object) -> object:
    node = next(n for n in app._graph.providers if n.source is source)
    return app._graph.values[node]


def _is_db(node: Node) -> bool:
    return isinstance(node.provides, type) and issubclass(node.provides, Db)


async def _run_app(instance: object, needs: list[_Need], template: App, method: Callable,
                   kwargs: dict[str, object]) -> None:
    import pytest

    handles = _handles(needs)
    extra: list[object] = [handle._provider for handle in handles.values()]
    extra += [n.cls for n in needs if n.kind == "hand"]
    drop: list[tuple[object, str | None]] = [(n.target, n.label) for n in needs if n.kind in ("fake", "hand")]
    app = _rebuild(template, extra, drop)
    if any(_is_db(node) and node.used_by and node.found != "replaced" for node in app._graph.providers) \
            and _test_database.get() is None:
        pytest.skip("requires vector test --database")  # the same text as the vector_database fixture
    async with TestApp(app) as client:
        for need in needs:
            if need.kind == "client":
                value: object = client
            elif need.kind == "fake":
                value = handles[need.name]
            elif need.kind == "hand":
                value = _value(app, need.cls)
            elif need.kind == "real":
                value = _value(app, need.source)
            elif need.kind == "real_unit":
                value = app._graph.values[app._graph.units[need.target]]
            else:
                continue
            setattr(instance, need.name, value)
        try:
            await method(instance, **kwargs)
        except BaseException as error:
            if problems := _problems(list(handles.values())):
                raise FakeError("; ".join(problems)) from error
            raise
    if problems := _problems(list(handles.values())):
        raise FakeError("; ".join(problems))


def _unit_app(template: App, needs: list[_Need]) -> tuple[App, dict[str, Fake], list[Fake]]:
    """The unit's app, with every undeclared provider that it needs (also indirectly) made a strict fake. A real
    provider's own needs are checked the same way. Stops with an error for an undeclared Db."""
    handles = _handles(needs)
    extra: list[object] = [*(handle._provider for handle in handles.values()),
                           *(n.cls for n in needs if n.kind == "hand")]
    drop: list[tuple[object, str | None]] = [(n.target, n.label) for n in needs if n.kind in ("fake", "hand")]
    real = {n.source for n in needs if n.kind == "real"}
    auto: list[Fake] = []
    while True:
        app = _rebuild(template, extra, drop)
        for node in app._graph.providers:
            if _is_db(node) and node.used_by and node.found != "replaced":
                place = node.used_by[0]
                field = place.split(".")[-1]
                raise SetupError(f"{place} needs Db. Write {field}: Fake[Db] in the test class. A unit test never "
                                 "connects to a database.")
        loose = [n for n in app._graph.providers if n.used_by and n.found != "replaced"
                 and n.kind in ("class", "function") and n.source not in real]
        if not loose:
            return app, handles, auto
        for node in loose:
            handle: Fake = Fake()
            handle._bind(node.provides, node.label, node.scope)
            auto.append(handle)
            extra.append(handle._provider)
            drop.append((node.provides, node.label))


async def _run_unit(unit: type, instance: object, needs: list[_Need], template: App, method: Callable,
                    kwargs: dict[str, object]) -> None:
    app, handles, auto = _unit_app(template, needs)
    everything = [*handles.values(), *auto]
    async with app._graph.running():
        for need in needs:
            if need.kind == "unit":
                value: object = app._graph.values[app._graph.units[unit]]
            elif need.kind == "fake":
                value = handles[need.name]
            elif need.kind == "hand":
                value = _value(app, need.cls)
            elif need.kind == "real":
                value = _value(app, need.source)
            elif need.kind == "real_unit":
                value = app._graph.values[app._graph.units[need.target]]
            else:
                continue
            setattr(instance, need.name, value)
        try:
            await method(instance, **kwargs)
        except BaseException as error:
            if problems := _problems(everything):
                raise FakeError("; ".join(problems)) from error
            raise
    if problems := _problems(everything):
        raise FakeError("; ".join(problems))
