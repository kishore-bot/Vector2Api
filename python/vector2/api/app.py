"""Builds and runs an application."""

import asyncio
import contextlib
import dataclasses
import logging
import os
import signal
import sys
import typing
from collections.abc import AsyncIterator, Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path

from vector2.core import osfs
from vector2 import _native
from vector2.config.flags import Flags
from vector2.config.flags import use as flags_use
from vector2.config.settings import FILE, Config, Source, openapi_on
lazy from vector2.mail.settings import read_mail
lazy from vector2.files.routes import file_units
lazy from vector2.events.mail import InboundMail
from vector2.web.routes import extra_routes, openapi_clash, openapi_route
from vector2.web.settings import read_web, security_headers, with_cors
from vector2.web.wiring import wire
from vector2.core.errors import StartupError, VectorError
from vector2.core.graph import Graph
from vector2.core.lifecycle import running_hooks
from vector2.core.middleware import Middleware, apply_middleware
from vector2.core.plan import Operation, compile_units
from vector2.core.unit import AGENT_ROUTE_MARK, Caller
from vector2.config.oidc import provider
from vector2.runtime.watch import Watchdog
from vector2.runtime.workers import Seat, on_signals, own_seat, supervise
from vector2.runtime.pulse import _trace

if typing.TYPE_CHECKING:
    from vector2.events.api import EventRelay
    from vector2.jobs.runner import Runner

log = logging.getLogger("vector2")

# How long cut off handlers may run their cleanup code.
_CLEANUP_SECONDS = 2


@dataclass(frozen=True, slots=True, kw_only=True)
class Limits:
    """Hard limits. Times are in seconds, sizes in bytes, None means no limit.

    A request over a limit gets 503, over a `tenant_` limit 429. Routes marked
    `essential` still work when the others are refused because of
    `max_inflight`, `max_wait` or `max_memory`.
    """

    # QUIC (HTTP/3) connections. TCP is limited by this too, and by the two below: the smallest wins.
    max_connections: int = 10_000
    # Open TCP connections (HTTP/1.1, HTTP/2, WebSocket, SSE) in all, and from
    # one address. A stream of server-sent events keeps its connection open, and
    # a reverse proxy sends all its users from one address, so the defaults are
    # high. The process may need a higher `ulimit -n`: each connection is a file.
    tcp_connections: int = 1_024
    tcp_connections_per_address: int = 256
    max_streams_per_connection: int = 100
    max_inflight: int = 1_024
    # Live connections at once: server-sent events, WebSocket and WebTransport. Each kind counts
    # its own. One tenant gets a quarter of them, one caller or anonymous address a sixteenth.
    max_live: int = 64
    max_queue: int = 4_096
    # A request that waited longer than this for Python is not started any more.
    max_wait: float = 5
    max_memory: int | None = None
    # For every tenant on its own: requests at the same time, requests per
    # second, and how many of those may come at once.
    tenant_inflight: int | None = None
    tenant_rate: float | None = None
    tenant_burst: int = 20
    max_header_bytes: int = 16 * 1024
    max_body_bytes: int = 1024 * 1024
    handshake_timeout: float = 10
    idle_timeout: float = 30
    request_deadline: float = 30
    write_timeout: float = 10
    drain: float = 10
    # A call that holds up all other requests for longer is reported in the
    # log. 0 turns this off.
    slow_step: float = 0.1

    def __post_init__(self) -> None:
        for field in dataclasses.fields(self):
            value = getattr(self, field.name)
            if value is None and field.default is None:
                continue
            # Counts and sizes are at least 1. A time may be 0.
            is_count = int in (field.type, *typing.get_args(field.type))
            never = field.name == "tenant_rate" and value == 0
            if never or not value >= (1 if is_count else 0):
                raise ValueError(f"Limits.{field.name} cannot be {value}")


@dataclass(frozen=True, slots=True)
class Stats:
    in_flight: int
    served: int
    shed: int
    cancelled: int
    refused_connections: int


class Server:
    """A running server. Comes from `App.serve`."""

    def __init__(self, native: _native.Server, host: str, port: int, stopped: asyncio.Future[int],
                 pulse=None, database=None, *, cache_stats=None, cached_methods=None,
                 webtransport_port=None):
        self._native = native
        self._final_stats: Stats | None = None
        self._stopped = stopped
        self.host = host
        self.port = port
        self.webtransport_port = webtransport_port
        self._pulse = pulse
        self._jobs: Runner | None = None
        self._database = database
        self._cache_stats = cache_stats
        self._final_cache = None
        self._cached_methods = cached_methods

    def stop(self) -> None:
        """Finishes running requests and takes no new ones. A second call cuts
        off what is left."""
        if self._jobs is not None and self._native is not None:
            self._jobs.stop_claiming()
        if native := self._native:
            native.stop()

    async def finished(self) -> int:
        """Waits for the end. Returns how many requests were cut off."""
        return await asyncio.shield(self._stopped)

    def stats(self) -> Stats:
        if self._final_stats is not None:
            return self._final_stats
        return Stats(*self._native.stats())

    def transport_activity(self) -> tuple[int, int]:
        """Current HTTP/3 connections and live network runtime tasks."""
        return self._native.transport_activity() if self._native is not None else (0, 0)

    def _release(self) -> None:
        self._final_stats = self.stats()
        if self._cache_stats is not None:
            self._final_cache = self._cache_stats()
            self._cache_stats = None
        self._native = None
        self._jobs = None

    def pulse_snapshot(self) -> dict:
        """Read recent Pulse records, dropped counts and current worker state."""
        ring = self._pulse.snapshot() if self._pulse else {"records": [], "dropped": 0, "overwritten": 0}
        snapshot = {**ring, "runtime": dataclasses.asdict(self.stats()),
                    "pool": self._database.pool_stats() if self._database is not None else None}
        cache = self._cache_stats() if self._cache_stats is not None else self._final_cache
        if cache is not None:
            snapshot["cache"] = dict(cache)
        if self._cached_methods:
            snapshot["cached_methods"] = [
                {"name": name, "ttl_seconds": method.ttl, "tags": list(method.tags)}
                for name, method in sorted(self._cached_methods.items())
            ]
        return snapshot


class App:
    """An application made of units.

    `provide` lists what units ask for by type: objects, classes, or functions
    that return or yield one. A class or function marked with `@provider` is found
    without being listed. `replace` swaps in a fake for one provider, in tests. A function may be async. What comes after its
    `yield` runs when the app stops. `tokens` maps bearer tokens to callers. It
    is for development and tests only. Configure [auth] for provider tokens.

    A unit sees only the contract of another unit: its queries, its commands
    and its `@contract` methods. A small app can turn this off with
    `boundaries=False`.

    `config` is the settings file or, in a test, a dict in its place. It is the
    `vector.toml` next to the file that creates the app. `[limits]` there wins
    over `limits` here.
    """

    def __init__(
        self,
        *units: type,
        provide: Iterable[object] = (),
        tokens: Mapping[str, Caller] | None = None,
        limits: Limits = Limits(),
        boundaries: bool = True,
        config: Source | None = None,
        relay: "EventRelay | None" = None,
        middleware: Iterable[Middleware] = (),
        replace: Iterable[object] = (),
    ):
        if config is None:
            # Next to the file that creates the app, wherever that is run from.
            file = sys._getframe(1).f_globals.get("__file__")
            config = Path(file).with_name(FILE) if file else {}
        # What `vector2.testing` needs to build this app again with other `replace=` items.
        # Kept as given, before the file routes are added below.
        provide, middleware, replace = tuple(provide), tuple(middleware), tuple(replace)
        self._recipe = (units, {"provide": provide, "tokens": tokens, "limits": limits, "boundaries": boundaries,
                                "config": config, "relay": relay, "middleware": middleware, "replace": replace})
        self._config = Config(config)
        if tokens and (self._config.flavor != "dev" or self._config.auth is not None):
            raise StartupError("Remove fixed tokens. They require dev without [auth].")
        # File routes (WebDAV, uploads, links) come from [files]. None is added unless it is on.
        units = (*units, *(file_units(self._config) if "files" in self._config.sections else ()))
        self._graph = Graph(units, provide, boundaries, self._config, relay=relay, replace=replace)
        self._compiled = apply_middleware(compile_units(self._graph), self._graph, middleware)
        # The ready login, when something asks for `Accounts`. It signs its own tokens.
        self._login = None
        if "vector2.login.accounts" in sys.modules:
            from vector2.login.accounts import Accounts

            self._login = next((node for node in self._graph.providers if node.provides is Accounts), None)
        if self._login is not None and (tokens or self._config.auth is not None):
            raise StartupError("The app has its own login. Remove [auth] and the fixed tokens")
        # `@agent_route` methods: their tools are checked against these operations now, so a wrong name fails here.
        if any(hasattr(value, AGENT_ROUTE_MARK) for cls in self._graph.units for value in vars(cls).values()):
            from vector2.ai.agent_route import bind_agent_routes

            bind_agent_routes(self._graph, self._compiled)
        # Documentation and MCP read `_operations`, which leaves out the raw routes.
        self._operations = [operation for operation in self._compiled if not operation.raw]
        self._tokens = dict(tokens or {})
        self._limits = self._config.change(limits)
        self._job_settings = None
        # The server of the last `serve`, read by `/metrics` for the runtime counters.
        self._live: Server | None = None
        if self._graph.jobs:
            from vector2.jobs.runner import JobSettings

            self._job_settings = self._config.read("jobs", JobSettings)
        # [flags]: feature flag defaults, read here so that refuse_unused accepts the section.
        self.flags: Flags | None = None
        if "flags" in self._config.sections:
            self.flags = Flags(self._config.raw("flags"))
            flags_use(self.flags)
        # [cors], [session], [compression], [uploads], [http_client], [metrics]. See vector2.web.
        self.web = read_web(self._config)
        policy = self._graph.policy
        if policy is not None and policy.access._cors is not None:
            if "cors" in self._config.sections:
                raise StartupError("Both Access(cors=...) and vector.toml [cors] are set. Keep one")
            self.web = with_cors(self.web, policy.access._cors._policy, self._config.flavor)
        # What the engine serves: the operations with the web settings applied. Only configured parts add anything.
        classes = {cls.__name__: cls for cls in self._graph.units}
        self._served = wire(self._compiled, self.web, classes=classes, sections=self._config.sections)
        # [mail]: checked at startup, so release refuses an unsafe relay before serving. See vector2.mail.
        mail = read_mail(self._config) if "mail" in self._config.sections else None
        # `/metrics` and the inbound mail route, when their sections are on. See vector2.web.routes.
        # A method named `publishes` is not a declaration, as in vector2.events.bus.
        publisher = None if mail is None else next(
            (cls for cls in self._graph.units
             if isinstance(published := getattr(cls, "publishes", ()), tuple) and InboundMail in published), None)
        self._served = [*self._served, *extra_routes(
            self.web, mail, stats=self._runtime_stats, events=self._graph.events,
            publisher=publisher, served=self._served)]
        # GET /openapi.json, from `[server] openapi`. The document is made when the app is served.
        self._openapi = openapi_on(self._config)
        if self._openapi:
            openapi_clash(self._served)
        self._config.refuse_unused()
        closed = next((o for o in self._compiled if not o.public), None)
        if closed and not self._tokens and self._config.auth is None and self._login is None:
            raise StartupError(
                f"{closed.name} needs a known caller, but the app has no tokens. "
                "Configure [auth], pass tokens in dev or set public=True on it."
            )

    def _routes(self) -> list[Operation]:
        """What the engine serves: `_served`, and `/openapi.json` when it is on."""
        served = list(self._served)
        if self.web.etag.enabled:
            served = [_tagged(operation) for operation in served]
        if not self._openapi:
            return served
        from vector2.api.openapi import openapi
        from vector2.api.export import json_bytes

        try:
            # The bytes of `vector export openapi`.
            document = json_bytes(openapi(self))
        except Exception as error:  # noqa: BLE001 - the default of dev must not stop the app
            if self._config.server.openapi:
                raise
            log.warning("GET /openapi.json is off: the document cannot be made (%s: %s). "
                        "`vector export openapi` shows the same error", type(error).__name__, error)
            return served
        return [*served, openapi_route(document)]

    def _runtime_stats(self) -> dict[str, int]:
        """The runtime counters of the last server, for `/metrics`. Empty before the first `serve`."""
        return dataclasses.asdict(self._live.stats()) if self._live is not None else {}

    def serve(
        self,
        host: str = "127.0.0.1",
        port: int = 0,
        *,
        cert: str | os.PathLike[str],
        key: str | os.PathLike[str],
        persist_pulse: bool = True,
    ) -> contextlib.AbstractAsyncContextManager[Server]:
        """Serve HTTP/3 until the block ends. Port 0 picks a free port.

        Set persist_pulse=False to keep any Pulse records in memory only.
        """
        return self._serve(host, port, cert, key, None, persist_pulse=persist_pulse)

    @contextlib.asynccontextmanager
    async def _serve(
        self,
        host: str,
        port: int,
        cert: str | os.PathLike[str],
        key: str | os.PathLike[str],
        seat: Seat | None,
        *,
        persist_pulse: bool = True,
        manual_jobs: bool = False,
        query_observer=None,
    ) -> AsyncIterator[Server]:
        from vector2.data.query_observer import observing

        settings = self._config.pulse
        pulse = _native.Pulse(settings.capacity, settings.sample_every, settings.slow_ms) if settings.enabled else None
        async with (
            observing(query_observer),
            self._graph.running(),
            provider(self._config) as oidc,
            contextlib.AsyncExitStack() as runtime,
        ):
            policy = self._graph.policy
            roles = None
            if policy is not None and policy.strict:
                roles = await runtime.enter_async_context(
                    policy.access._running(None if policy.db is None else self._graph.values[policy.db]))
            login = None
            if self._login is not None:
                login = await runtime.enter_async_context(self._graph.values[self._login]._running(self._config))
            await runtime.enter_async_context(running_hooks(self._graph))
            loop = asyncio.get_running_loop()
            osfs.check_selector_loop(loop)
            if osfs.WINDOWS and pulse is not None and settings.persist:
                log.warning("Pulse history is not saved on Windows. Its local store needs Linux.")
            stopped: asyncio.Future[int] = loop.create_future()
            database = self._pages_database()
            pulse_database = self._pulse_database(database) if pulse is not None else None
            routes = self._routes()
            if seat and any(route.rate is not None for route in routes) and not seat.rate_fds:
                raise StartupError("Caller rate limits need shared worker counters. Restart the whole server.")
            if seat:
                for fd in seat.rate_fds:
                    runtime.callback(os.close, fd)
            native = _native.Server(
                routes,
                list(self._tokens.items()),
                self._limits,
                public_error=VectorError,
                on_error=_log_failure,
                on_stopped=stopped.set_result,
                database=database,
                oidc=oidc if login is None else login.verifier,
                api_keys=None if login is None else login.api_keys,
                cookie=None if login is None else login.cookie,
                caller_type=Caller,
                pulse=pulse,
                trace_context=_trace if pulse is not None else None,
                problem_details=self._config.server.errors == "problem",
                query_observer=query_observer.native_postgres if query_observer else None,
                rate_fds=seat.rate_fds if seat and seat.rate_fds else None,
                roles=roles,
                headers=security_headers(self.web.security, self._config.flavor),
                proxies=(self.web.proxy.trusted, self.web.proxy.header) if self.web.proxy.trusted else None,
            )
            place = (seat.fd, seat.index, seat.count) if seat else None
            network = self._config.server
            protocols = None
            if network.grpc:
                from vector2.api.grpc import grpc_contracts

                contract = grpc_contracts(self)
                protocols = (contract.descriptor, contract.methods)
            graphql = None
            if network.graphql:
                from vector2.api.graphql import graphql_contracts

                if any(operation.path == "/graphql" for operation in self._operations):
                    raise StartupError("Choose another path for operations at /graphql.")
                graphql = graphql_contracts(self, introspection=network.graphql_introspection)
            port, webtransport_port = native.start(
                loop, _address(host, port), cert, key, place,
                websocket_origins=network.websocket_origins, webtransport_port=network.webtransport_port,
                http_tcp=network.http_tcp, tcp_socket=seat.tcp if seat else None,
                grpc=protocols,
                graphql=graphql,
            )
            cache_stats = None
            if pulse is not None and (self._graph.cache is not None or self._graph._db_query_cache() is not None):
                cache_stats = self._cache_metrics
            server = Server(native, host, port, stopped, pulse, pulse_database, cache_stats=cache_stats,
                            cached_methods=self._graph.cached_methods if pulse is not None else None,
                            webtransport_port=webtransport_port)
            self._live = server
            runtime.callback(server._release)
            fd = native.fileno()
            reading = False
            runner = None
            try:
                loop.add_reader(fd, native.drain)
                reading = True
                if pulse is not None and settings.persist and persist_pulse and not osfs.WINDOWS:
                    from vector2.runtime.pulse_live import LiveMetrics
                    from vector2.runtime.pulse_store import storage
                    await runtime.enter_async_context(storage(
                        self._config.folder.absolute(), pulse.records, settings.retention,
                        sampler=LiveMetrics(server, cache_stats=cache_stats),
                    ))
                if self._job_settings is not None:
                    runner = await runtime.enter_async_context(self._run_jobs(pulse, manual=manual_jobs))
                    server._jobs = runner
                with Watchdog(loop, self._limits.slow_step):
                    yield server
            finally:
                if runner is not None:
                    runner.stop_claiming()
                # Flow listeners end after what they hold, so the drain does not wait for them.
                from vector2.runtime.flow_shared import end_streams

                end_streams()
                handlers_settled = False
                try:
                    if reading:
                        if not stopped.done():
                            server.stop()
                        await server.finished()
                        if tasks := native.tasks():
                            await asyncio.wait(tasks, timeout=_CLEANUP_SECONDS)
                            if left := native.tasks():
                                log.error("%d handlers ignored their cancellation", len(left))
                    handlers_settled = True
                finally:
                    if reading:
                        loop.remove_reader(fd)
                    pending = () if handlers_settled else native.tasks()
                    for task in pending:
                        if not task.cancelling():
                            task.cancel()
                    cut_off = native.close()
                    if not stopped.done():
                        stopped.set_result(cut_off or 0)
                    del native
                    if pending:
                        # Let handler finalizers use providers that are still open.
                        _, unfinished = await asyncio.wait(pending, timeout=_CLEANUP_SECONDS)
                        if unfinished:
                            log.error("%d handlers ignored their cancellation", len(unfinished))

    @contextlib.asynccontextmanager
    async def _run_jobs(self, pulse, *, manual: bool) -> AsyncIterator["Runner"]:
        from vector2.jobs.runner import Runner

        node = self._graph.jobs_db
        assert node is not None and self._job_settings is not None
        runner = Runner(self._graph.values[node], self._graph.jobs, self._job_settings,
                        pulse=pulse, events=self._graph.events, aliases=self._graph.job_aliases,
                        cache=self._graph.cache)
        try:
            async with runner.running(manual=manual, cleanup=_CLEANUP_SECONDS):
                yield runner
        finally:
            self._graph.job_offset = 0.0

    @contextlib.asynccontextmanager
    async def serve_jobs(self, *, manual: bool = False, persist_pulse: bool = True) -> AsyncIterator["Runner"]:
        """Run the app's jobs without opening an HTTP listener."""
        if self._job_settings is None:
            raise StartupError("Declare at least one @job before running jobs.")
        settings = self._config.pulse
        pulse = _native.Pulse(settings.capacity, settings.sample_every, settings.slow_ms) if settings.enabled else None
        async with self._graph.running(), contextlib.AsyncExitStack() as runtime:
            await runtime.enter_async_context(running_hooks(self._graph))
            if pulse is not None and settings.persist and persist_pulse and not osfs.WINDOWS:
                from vector2.runtime.pulse_store import storage

                await runtime.enter_async_context(storage(self._config.folder.absolute(), pulse.records, settings.retention))
            async with self._run_jobs(pulse, manual=manual) as runner:
                yield runner

    def _pages_database(self) -> _native.Database | None:
        node = self._graph.pages_db
        if node is None:
            return None
        found = getattr(self._graph.values[node], "_native", None)
        if not isinstance(found, _native.Database):
            pages = ", ".join(o.name for o in self._operations if o.native)
            raise StartupError(
                f"{pages} run in the engine, so they need the real database of [database], "
                f"not {node.name}"
            )
        return found

    def _pulse_database(self, native):
        if native is None:
            from vector2.data.db import Db
            for value in self._graph.values.values():
                if isinstance(value, Db):
                    return value._native
        return native

    def _cache_metrics(self):
        from vector2.data.db import Db
        from vector2.runtime.pulse_live import CACHE_FIELDS

        caches = {value._cache for value in self._graph.values.values()
                  if isinstance(value, Db) and value._cache is not None}
        if self._graph.cache is not None:
            caches.add(self._graph.cache)
        if not caches:
            return None
        snapshots = [cache.stats() for cache in caches]
        return {name: sum(stats[name] for stats in snapshots) for name in CACHE_FIELDS}

    def run(
        self,
        host: str = "127.0.0.1",
        port: int = 8443,
        *,
        cert: str | os.PathLike[str],
        key: str | os.PathLike[str],
        workers: int = 1,
    ) -> None:
        """Serves until SIGTERM or Ctrl+C, then finishes running requests. A
        second signal stops at once. Exits with 1 if requests were cut off.

        Python runs on one CPU core. `workers` starts that many processes, which
        share the port. Each runs this program from the top, has its own objects
        and tracks its own concurrency. Caller rates are shared across workers.
        One that dies is replaced."""
        if not 1 <= workers <= 64:
            raise ValueError(f"workers must be 1 to 64, not {workers}")
        if workers > 1 and (self._config.server.websocket_origins is not None
                            or self._config.server.webtransport_port is not None):
            raise StartupError("WebSocket and WebTransport need one worker.")
        seat = own_seat()
        if workers > 1 and not seat:
            supervise(_address(host, port), host, workers, tcp=self._config.server.http_tcp,
                      caller_rates=any(route.rate is not None for route in self._served))

        async def main() -> int:
            async with self._serve(host, port, cert, key, seat) as server:
                loop = asyncio.get_running_loop()
                if seat:
                    on_signals(loop, server.stop)
                    seat.ready()
                else:
                    for sig in (signal.SIGTERM, signal.SIGINT):
                        try:
                            loop.add_signal_handler(sig, server.stop)
                        except NotImplementedError:  # Windows loops cannot watch signals
                            pass
                    if osfs.WINDOWS:
                        # Ctrl+C and Ctrl+Break drain like SIGINT and SIGTERM. Asyncio
                        # would raise KeyboardInterrupt and cut the requests off instead.
                        for sig in (signal.SIGINT, signal.SIGBREAK):
                            signal.signal(sig, lambda *_: loop.call_soon_threadsafe(server.stop))
                        asyncio.ensure_future(osfs.wake_for_signals())
                    print(f"listening on https://{_address(host, server.port)}", flush=True)
                    if server.webtransport_port is not None:
                        print(f"WebTransport on {_address(host, server.webtransport_port)}", flush=True)
                return await server.finished()

        try:
            running = asyncio.get_running_loop()
        except RuntimeError:
            running = None
        if running is not None and osfs.WINDOWS and not isinstance(running, asyncio.SelectorEventLoop):
            raise StartupError("On Windows, serve() needs a SelectorEventLoop. Call it from synchronous code, "
                               "not from a Proactor loop.")
        cut_off = asyncio.run(main(), loop_factory=osfs.selector_loop_factory(self._config.server.loop))
        name = f"worker {seat.index} " if seat else ""
        print(f"{name}stopped, {cut_off} requests cut off", flush=True)
        if cut_off:
            sys.exit(1)


def _tagged(operation: Operation) -> Operation:
    """`[etag] enabled`: an ETag for each GET query. A stream and a raw route set their own."""
    if operation.method != "GET" or operation.streams or operation.raw:
        return operation
    return dataclasses.replace(operation, etag=True)


def _address(host: str, port: int) -> str:
    return f"[{host}]:{port}" if ":" in host else f"{host}:{port}"


def _log_failure(handler: str, error: BaseException) -> None:
    log.error("%s failed", handler, exc_info=error)
