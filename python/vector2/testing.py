"""Scenario helpers for testing an app through its HTTP/3 interface."""

import asyncio
import inspect
import json
import tempfile
from collections.abc import Callable, Coroutine, Mapping
from contextlib import AsyncExitStack
from dataclasses import dataclass, field
from functools import wraps
from pathlib import Path
from typing import Any, Self

from vector2 import _native
from vector2.api.app import App
from vector2.api.certificate import dev_certificate
from vector2.cli.call import find, target
from vector2.core import osfs
from vector2.core.errors import CliError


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
