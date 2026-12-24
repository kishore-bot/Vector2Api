"""The wiring of an application: who provides what, who needs it, and the
order in which it starts. Built once, at startup."""

import contextlib
import functools
import inspect
import types
import typing
from collections.abc import (
    AsyncGenerator,
    AsyncIterator,
    Callable,
    Generator,
    Iterable,
    Iterator,
    Sequence,
)
from dataclasses import MISSING, dataclass, field
from typing import Any, Literal

from vector2.config.settings import FILE, Config, section_of
from vector2.core.caching import bind_cached, cached_methods
from vector2.core.contract import contract_of, view_of
lazy from vector2.data.cache import QueryCache
from vector2.data.db import Db, open_db
from vector2.data.repo import is_repo
from vector2.storage import Storage, StorageSettings, open_storage
# The mailer loads only when something asks for it (PEP 810): it needs the email package.
lazy from vector2.mail.send import JOB_NAME as MAIL_JOB, Mailer
from vector2.mail.settings import MailSettings, check as check_mail
from vector2.core.errors import StartupError, Unavailable
from vector2.data.page import pages_of
from vector2.core.types import hints, type_name
from vector2.core.unit import OPERATION_MARK, PROVIDER_SCOPE, UNIT_PATH, Caller
from vector2.jobs.api import BoundJob, Job, jobs_of


@dataclass(eq=False, slots=True)
class Node:
    """One thing that others can ask for by its type."""

    name: str
    kind: Literal["unit", "object", "class", "function", "caller", "settings"]
    provides: type
    scope: Literal["app", "request"]
    # The class, the function or the object itself.
    source: Any
    needs: dict[str, "Node"] = field(default_factory=dict)
    # Places that asked for it, such as `Orders.store`.
    used_by: list[str] = field(default_factory=list)


CALLER = Node("Caller", "caller", Caller, "request", None)


# The `[ai]` classes. Checked by name, so an app without AI never imports them.
_AI_CLASSES = (("vector2.ai.gateway", "AI"), ("vector2.rag", "Rag"), ("vector2.ai.memory", "Memory"))


class Graph:
    def __init__(
        self,
        units: Sequence[type],
        provide: Iterable[object],
        boundaries: bool = True,
        config: Config | None = None,
        *,
        relay=None,
    ):
        self._config = config or Config({})
        for cls in units:
            if not isinstance(cls, type) or UNIT_PATH not in vars(cls):
                raise StartupError(f"{type_name(cls)} is not a unit. Add @unit above the class.")
        if len(set(units)) != len(units):
            raise StartupError("a unit is listed more than once")
        self.units = {cls: Node(cls.__name__, "unit", cls, "app", cls) for cls in units}
        self.providers = [_provider(source) for source in provide]
        self._nodes = [*self.providers, *self.units.values()]
        _refuse_twins(self._nodes)
        # A copy, because settings are added when something asks for them.
        for node in list(self._nodes):
            for name, wanted in _wants(node).items():
                node.needs[name] = self.find(wanted, f"{node.name}.{name}", node.scope)
        # The database that the engine uses for pages.
        self.pages_db: Node | None = None
        # The database that keeps the answers of idempotent commands.
        self.keys_db: Node | None = None
        for cls, node in self.units.items():
            for name, _ in pages_of(cls):
                self.pages_db = self.find(Db, f"{node.name}.{name}", "app")
            for name, member in vars(cls).items():
                mark = getattr(member, OPERATION_MARK, None)
                if mark is not None and getattr(mark, "idempotent", False):
                    self.keys_db = self.find(Db, f"{node.name}.{name}", "app")
        self.jobs_db: Node | None = None
        self.jobs: dict[str, BoundJob] = {}
        self.job_offset = 0.0
        from vector2.events.bus import EventBus, RelaySettings

        relay_settings = RelaySettings() if relay is None else self._config.read("relay", RelaySettings)
        self.events = EventBus.build(units, relay, settings=self._config.events, relay_settings=relay_settings)
        declarations = []
        for cls, node in self.units.items():
            for name, method, mark in jobs_of(cls):
                place = f"{node.name}.{name}"
                self.jobs_db = self.find(Db, place, "app")
                declarations.append((node, name, place, method, mark))
                if len(declarations) > 256:
                    raise StartupError("An app can declare up to 256 jobs. Split large queues into apps.")
        if self.events is not None and self.events.needs_db and self.jobs_db is None:
            self.jobs_db = self.find(Db, "durable event listeners", "app")
        self.order = _in_order(self._nodes)
        # What exists now. Functions of the app add theirs when it starts.
        self.values: dict[Node, object] = {}
        for node in self.order:
            if node.kind in ("unit", "class"):
                _refuse_arguments(node)
            if node.scope == "app" and node.kind != "function":
                ready = node.kind in ("object", "settings")
                self.values[node] = node.source if ready else node.source()
        for node, name, place, method, mark in declarations:
            if place in self.jobs:
                raise StartupError(f"More than one job is named {place}. Give the units distinct names.")
            unit = self.values[node]
            job = BoundJob(place, method, mark, unit, self._job_queue)
            try:
                setattr(unit, name, Job(job.enqueue))
            except AttributeError:
                raise StartupError(f"{place}: the unit needs writable attributes to bind its jobs.") from None
            self.jobs[place] = job
        if self.events is not None:
            listeners = self.events.bind(self._job_queue, {cls: self.values[node] for cls, node in self.units.items()})
            if listeners.keys() & self.jobs.keys():
                raise StartupError("Job and listener names overlap. Give them distinct names.")
            self.jobs.update(listeners)
            if len(self.jobs) > 256:
                raise StartupError("An app can declare up to 256 jobs and listeners. Split large queues into apps.")
        self.job_aliases = {}
        for item in self.jobs.values():
            for alias in item.aliases:
                if alias in self.jobs or alias in self.job_aliases:
                    raise StartupError(f"Job alias {alias} overlaps another job, listener or alias.")
                self.job_aliases[alias] = item
        if len(self.job_aliases) > 256:
            raise StartupError("Declare up to 256 job and listener aliases per app.")
        self.cache: QueryCache | None = None
        self.cached_methods = {}
        for cls, node in self.units.items():
            for name, method, mark in cached_methods(cls):
                where = f"{node.name}.{name}"
                if where in self.cached_methods or len(self.cached_methods) == 256:
                    raise StartupError("Declare up to 256 cached methods with distinct qualified names.")
                settings = self._config.database
                maximum = settings.cache_max_ttl if settings is not None else 300
                if mark.ttl > maximum:
                    raise StartupError(f"{where}: set the cache TTL at or below {maximum:g}s.")
                unit = self.values[node]
                bound = bind_cached(where, method, mark, unit, self._method_cache, self.events)
                try:
                    setattr(unit, name, bound)
                except AttributeError:
                    raise StartupError(f"{where}: the unit needs writable attributes to bind cached methods.") from None
                self.cached_methods[where] = mark
        self.contracts = {cls: contract_of(cls) for cls in self.units}
        # What others get. A unit shows them only its contract.
        self._shown = dict(self.values)
        if boundaries:
            for cls, node in self.units.items():
                self._shown[node] = view_of(self.values[node], self.contracts[cls], self.events)
        for node in self.values:
            self._fill(node)
        self._running = False

    def find(self, wanted: type, place: str, scope: str) -> Node:
        """The one node that provides `wanted`."""
        need = f"{place} needs {type_name(wanted)}"
        if wanted is Caller:
            found = [CALLER]
        elif is_repo(wanted):
            # Exact match only: a custom repo must not stand in for Repo[Model].
            found = [node for node in self._nodes if node.provides is wanted] or [self._repo(wanted, need)]
        else:
            found = [node for node in self._nodes if _is_a(node.provides, wanted, need)]
        if not found and (section := section_of(wanted)):
            found = [Node(wanted.__name__, "settings", wanted, "app", self._read(section, wanted, need))]
            self._add(found[0])
        if not found and wanted is Db:
            found = [self._database(need)]
            self._add(found[0])
        if not found and wanted is Storage:
            found = [self._storage(need)]
            self._add(found[0])
        if not found and _is_class(wanted, "vector2.ai.connect", "Connections"):
            found = [self._connections(need)]
            self._add(found[0])
        if not found and _is_class(wanted, "vector2.mail.send", "Mailer") and wanted is Mailer:
            found = [self._mailer(need)]
            self._add(found[0])
        if not found and any(_is_class(wanted, module, name) for module, name in _AI_CLASSES):
            found = [self._ai_part(wanted, need)]
            self._add(found[0])
        if not found:
            raise StartupError(f"{need}, but nothing provides it. Add it to App(..., provide=[...]).")
        if len(found) > 1:
            names = ", ".join(node.name for node in found)
            raise StartupError(f"{need}, but there is more than one: {names}.")
        (node,) = found
        if scope == "app" and node.scope == "request":
            raise StartupError(
                f"{need}, which exists only during one request, but {place.split('.')[0]} is shared "
                "by all requests. Take it as a handler parameter instead."
            )
        if node is not CALLER:
            node.used_by.append(place)
        return node

    def _add(self, node: Node) -> None:
        """Registers a provider made on demand.

        Handlers are compiled after the graph is built, so a handler can be
        the first to ask for something. Such a node joins the start order and,
        unless it opens at start, the value tables, like one found at build.
        """
        self._nodes.append(node)
        self.providers.append(node)
        if not hasattr(self, "_shown"):
            return
        if self._running:
            raise StartupError(f"{node.name} is asked for after the app started. Ask for it at startup.")
        self.order.append(node)
        if node.scope == "app" and node.kind != "function":
            ready = node.kind in ("object", "settings")
            self.values[node] = self._shown[node] = node.source if ready else node.source()
            self._fill(node)

    def _repo(self, wanted: type, need: str) -> Node:
        """A repository class that nobody listed: the app makes it, with the Db."""
        node = Node(wanted.__name__, "class", wanted, "app", wanted)
        node.needs["db"] = self.find(Db, need, "app")
        self._add(node)
        return node

    def _storage(self, need: str) -> Node:
        """The `[storage]` provider of vector.toml. It holds no open resources."""
        settings = self._read("storage", StorageSettings, need)
        return Node(
            "Storage", "object", Storage, "app",
            open_storage(settings, self._config.folder, flavor=self._config.flavor),
        )

    def _connections(self, need: str) -> Node:
        """The `[connect]` remote services. Checked here, at startup; nothing is sent until a call."""
        from vector2.ai.connect import Connections, read_connections

        specs = read_connections(self._config.raw("connect"))
        tokens = {}
        for spec in specs:
            if spec.token_name is not None and spec.token_name not in tokens:
                found = self._config.secret(spec.token_name)
                if found is not None:
                    tokens[spec.token_name] = found
        return Node("Connections", "object", Connections, "app", Connections(specs, tokens=tokens))

    def _mailer(self, need: str) -> Node:
        """The `[mail]` relay. Sending stores a job for `MailOutbox`, which the app must list in its units."""
        settings = self._read("mail", MailSettings, need)
        check_mail(settings, self._config.flavor)
        graph = self

        async def enqueue(payload: str, *, after: str | float = 0) -> str:
            job = graph.jobs.get(MAIL_JOB)
            if job is None:
                raise Unavailable("mail is not sent: add MailOutbox to the app's units")
            return await job.enqueue((payload,), {}, after)

        return Node("Mailer", "object", Mailer, "app", Mailer(settings, enqueue))

    def _database(self, need: str) -> Node:
        settings, folder = self._config.database, self._config.folder
        if settings is None:
            raise StartupError(f"{need}, so {FILE} needs [database] with name and user")

        async def database() -> AsyncIterator[Db]:
            async with open_db(settings, folder) as db:
                yield db

        return Node("Db", "function", Db, "app", database)

    def _ai_part(self, wanted: type, need: str) -> Node:
        """The gateway, RAG or memory of `[ai]`. It is read and checked when a unit first asks."""
        from vector2.ai import settings as ai_settings
        from vector2.ai.gateway import AI

        found = self._read("ai", ai_settings.AiSettings, need)
        db = self.find(Db, need, "app")
        if wanted is AI:
            # Settings are checked now, so a wrong value stops the app before it serves.
            models = ai_settings.models(found, self._config.flavor)
            node = Node("AI", "function", AI, "app", lambda db: ai_settings.gateway(found, db, models))
            node.needs["db"] = db
            return node
        gateway = self.find(AI, need, "app")
        make = ai_settings.rag if _is_class(wanted, "vector2.rag", "Rag") else ai_settings.memory
        node = Node(wanted.__name__, "function", wanted, "app", lambda db, ai: make(found, db, ai))
        node.needs.update(db=db, ai=gateway)
        return node

    def _read(self, section: str, wanted: type, need: str) -> object:
        try:
            return self._config.read(section, wanted)
        except StartupError as e:
            e.add_note(need)
            raise

    def provider_of(self, hint: object) -> Node | None:
        """The provider whose type is exactly `hint`."""
        return next((node for node in self._nodes if node.provides is hint), None)

    @contextlib.asynccontextmanager
    async def running(self) -> AsyncIterator[None]:
        """Opens what functions provide, in order. Closes it in reverse order."""
        if self._running:
            raise StartupError("this app is already running")
        self._running = True
        try:
            async with contextlib.AsyncExitStack() as stack:
                for node in self.order:
                    if node.kind != "function" or node.scope != "app":
                        continue
                    try:
                        opened = await _open(stack, node, self._arguments(node, {}))
                        self.values[node] = self._shown[node] = opened
                    except BaseException as e:
                        e.add_note(f"while starting {node.name}, used by {_list(node.used_by)}")
                        raise
                    for user in self.order:
                        if node in user.needs.values():
                            self._fill(user)
                if self.cached_methods:
                    database = next(((node, value) for node, value in self.values.items()
                                     if isinstance(value, Db)), None)
                    self.cache = QueryCache(self._config.database) if database is None else self._bind_cache(database[1])
                    stack.push_async_callback(self._close_cache, database)
                    for name, mark in self.cached_methods.items():
                        if mark.ttl > self.cache.maximum:
                            raise StartupError(f"{name}: set the cache TTL at or below {self.cache.maximum:g}s.")
                yield
        finally:
            self.cache = None
            self._running = False

    def _method_cache(self) -> QueryCache | None:
        return self.cache

    def _db_query_cache(self) -> QueryCache | None:
        return next((db._cache for db in self.values.values()
                     if isinstance(db, Db) and db._cache is not None), None)

    def _bind_cache(self, db: Db) -> QueryCache:
        if db._cache is None:
            db._cache = QueryCache(self._config.database)
        return db._cache

    async def _close_cache(self, database) -> None:
        cache = self.cache
        assert cache is not None
        await cache.aclose()
        if database is not None:
            node, db = database
            if node.kind == "object" and db._cache is cache:
                db._cache = QueryCache(types.SimpleNamespace(
                    cache_entries=cache.limit, cache_bytes=cache.budget, cache_max_ttl=cache.maximum,
                ))

    def _job_queue(self) -> tuple[Db, float]:
        if not self._running or self.jobs_db not in self.values:
            raise StartupError("Start the app before calling later().")
        return self.values[self.jobs_db], self.job_offset

    def _fill(self, node: Node) -> None:
        """Sets the attributes whose values exist by now."""
        if node.kind in ("unit", "class") and node in self.values:
            for name, needed in node.needs.items():
                if needed in self._shown:
                    setattr(self.values[node], name, self._shown[needed])

    def _arguments(self, node: Node, made: dict[Node, object]) -> dict[str, object]:
        return {
            name: made[needed] if needed in made else self._shown[needed]
            for name, needed in node.needs.items()
        }

    def bind(
        self, where: str, call: Callable, is_async: bool, slots: list[int | Node], caller_at: int | None
    ) -> tuple[Callable, bool]:
        """Wraps a handler that asks for injected parameters.

        A slot is the position of a value that Rust passes, or the node that
        provides it. Returns the new handler and whether it must be awaited.
        """
        order = [node for node in _in_order([s for s in slots if isinstance(s, Node)])]
        order = [node for node in order if node.scope == "request" and node is not CALLER]

        def values_for(args, made):
            return [
                args[slot]
                if not isinstance(slot, Node)
                else made[slot]
                if slot in made
                else self._shown[slot]
                for slot in slots
            ]

        def begin(args) -> dict[Node, object]:
            return {} if caller_at is None else {CALLER: args[caller_at]}

        if not is_async and all(node.kind == "class" or _is_plain(node.source) for node in order):

            @functools.wraps(call)
            def plain(*args):
                made = begin(args)
                for node in order:
                    made[node] = _make(node, self._arguments(node, made))
                return call(*values_for(args, made))

            return plain, False

        @functools.wraps(call)
        async def waiting(*args):
            made = begin(args)
            async with contextlib.AsyncExitStack() as stack:
                for node in order:
                    made[node] = await _open(stack, node, self._arguments(node, made))
                result = call(*values_for(args, made))
                return await result if is_async else result
            # Only reached when a provider caught the error and stayed silent.
            raise RuntimeError(f"a provider of {where} swallowed an error. It must raise it again.")

        return waiting, True


# Reading providers


def _provider(source: object) -> Node:
    if isinstance(source, type):
        if UNIT_PATH in vars(source):
            raise StartupError(f"{source.__name__} is a unit. List it as App({source.__name__}, ...).")
        scope = vars(source).get(PROVIDER_SCOPE, "app")
        return Node(source.__name__, "class", source, scope, source)
    if inspect.isfunction(source) or inspect.ismethod(source):
        scope = getattr(source, PROVIDER_SCOPE, "app")
        return Node(source.__name__, "function", _returned(source), scope, source)
    return Node(type(source).__name__, "object", type(source), "app", source)


def _returned(function: Callable) -> type:
    """What a provider function returns, or yields."""
    name = function.__name__
    if inspect.isgeneratorfunction(function):
        wrappers, example = (Iterator, Generator), "Iterator[Db]"
    elif inspect.isasyncgenfunction(function):
        wrappers, example = (AsyncIterator, AsyncGenerator), "AsyncIterator[Db]"
    else:
        wrappers, example = None, "Db"
    hint = hints(function, name).get("return")
    if wrappers is not None:
        hint = typing.get_args(hint)[0] if typing.get_origin(hint) in wrappers else None
    if not isinstance(hint, type) or hint is type(None):
        raise StartupError(f"{name} must say what it provides, such as `-> {example}`")
    if hint is Caller:
        raise StartupError(f"{name} cannot provide a Caller. It comes from the login.")
    return hint


def _wants(node: Node) -> dict[str, type]:
    if node.kind == "object":
        return {}
    wants = {}
    if node.kind == "function":
        found = hints(node.source, node.name)
        for param in inspect.signature(node.source).parameters.values():
            place = f"{node.name}.{param.name}"
            if param.default is not param.empty:
                continue
            if param.kind in (param.POSITIONAL_ONLY, param.VAR_POSITIONAL, param.VAR_KEYWORD):
                raise StartupError(f"{place}: use plain parameters, without *, ** or /")
            if param.name not in found:
                raise StartupError(f"{place} needs a type, such as {param.name}: Settings")
            wants[param.name] = found[param.name]
    else:
        for name, hint in hints(node.source, node.name).items():
            if not _has_default(node.source, name) and typing.get_origin(hint) is not typing.ClassVar:
                wants[name] = hint
    for name, hint in wants.items():
        if not isinstance(hint, type):
            raise StartupError(f"{node.name}.{name} must name a class, not {type_name(hint)}")
    return wants


def _has_default(cls: type, name: str) -> bool:
    if (entry := getattr(cls, "__dataclass_fields__", {}).get(name)) is not None:
        return entry.default is not MISSING or entry.default_factory is not MISSING
    return not isinstance(getattr(cls, name, MISSING), types.MemberDescriptorType | type(MISSING))


def _is_class(wanted: object, module: str, name: str) -> bool:
    """Whether `wanted` can be that class. It reads names only, so a lazy
    import of the class stays unloaded for an app that does not use it."""
    return getattr(wanted, "__module__", None) == module and getattr(wanted, "__qualname__", None) == name


def _is_a(provided: type, wanted: type, need: str) -> bool:
    try:
        return issubclass(provided, wanted)
    except TypeError as e:
        raise StartupError(
            f"{need}, but it cannot be compared with the providers ({e}). Use a normal base class."
        ) from e


def _refuse_twins(nodes: list[Node]) -> None:
    seen: dict[type, Node] = {}
    for node in nodes:
        if other := seen.get(node.provides):
            raise StartupError(
                f"{type_name(node.provides)} is provided more than once: by {other.name} and "
                f"{node.name}. Keep one, or give one of them its own type."
            )
        seen[node.provides] = node


def _in_order(nodes: Iterable[Node]) -> list[Node]:
    """Everything the nodes need, then the nodes. Refuses circles."""
    order: dict[Node, None] = {}

    def visit(node: Node, path: list[Node]) -> None:
        if node in path:
            names = [n.name for n in [*path[path.index(node) :], node]]
            raise StartupError(
                f"these need each other in a circle: {' -> '.join(names)}. "
                "Move the shared part into a third one."
            )
        if node not in order:
            for needed in node.needs.values():
                visit(needed, [*path, node])
            order[node] = None

    for node in nodes:
        visit(node, [])
    return list(order)


# Creating


def _refuse_arguments(node: Node) -> None:
    try:
        inspect.signature(node.source).bind()
    except TypeError as e:
        what = "units" if node.kind == "unit" else "provided classes"
        raise StartupError(f"cannot create {node.name}: {what} take no arguments ({e})") from e


def _is_plain(function: Callable) -> bool:
    return not (
        inspect.iscoroutinefunction(function)
        or inspect.isgeneratorfunction(function)
        or inspect.isasyncgenfunction(function)
    )


def _make(node: Node, arguments: dict[str, object]) -> object:
    """Creates a value that needs no waiting and no closing."""
    if node.kind == "class":
        made = node.source()
        for name, value in arguments.items():
            setattr(made, name, value)
        return made
    return _checked(node, node.source(**arguments))


async def _open(
    stack: contextlib.AsyncExitStack, node: Node, arguments: dict[str, object]
) -> object:
    if node.kind == "class" or _is_plain(node.source):
        return _make(node, arguments)
    if inspect.iscoroutinefunction(node.source):
        made = await node.source(**arguments)
    elif inspect.isasyncgenfunction(node.source):
        opened = contextlib.asynccontextmanager(node.source)(**arguments)
        made = await stack.enter_async_context(opened)
    else:
        made = stack.enter_context(contextlib.contextmanager(node.source)(**arguments))
    return _checked(node, made)


def _checked(node: Node, made: object) -> object:
    if not isinstance(made, node.provides):
        raise TypeError(f"{node.name} gave {type(made).__name__}, not {node.provides.__name__}")
    return made


def _list(places: list[str]) -> str:
    return ", ".join(places) or "nothing"
