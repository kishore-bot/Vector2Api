"""The wiring of an application: who provides what, who needs it, and the
order in which it starts. Built once, at startup."""

import contextlib
import dataclasses
import functools
import importlib
import inspect
import sys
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
from typing import Annotated, Any, Literal

from vector2.config.settings import FILE, Config, section_of
from vector2.core.caching import bind_cached, cached_methods
from vector2.core.contract import contract_of, view_of
from vector2.core.errors import StartupError, Unavailable
from vector2.core.types import hints, type_name
from vector2.core.unit import (
    OPERATION_MARK,
    PROVIDER_FLAVORS,
    PROVIDER_GIVES,
    PROVIDER_NAME,
    PROVIDER_SCOPE,
    UNIT_PATH,
    Caller,
    Named,
)
from vector2.core.parts import is_class, loaded
lazy from vector2.data.db import Db, open_db
lazy from vector2.data.page import pages_of
lazy from vector2.data.repo import is_repo
lazy from vector2.events.bus import EventBus, RelaySettings
lazy from vector2.jobs.api import BoundJob, Job, jobs_of
lazy from vector2.mail.settings import MailSettings
lazy from vector2.mail.settings import check as check_mail
lazy from vector2.storage import Storage, StorageSettings, open_storage
lazy from vector2.data.cache import QueryCache

# The mailer loads only when something asks for it (PEP 810): it needs the email package.
lazy from vector2.mail.send import JOB_NAME as MAIL_JOB
lazy from vector2.mail.send import Mailer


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
    # The @provider(name=...) text, or None for an unnamed provider.
    label: str | None = None
    # "listed" (App provide/replace), "automatic" (a @provider found in a module) or "built".
    found: str = "listed"
    # Where an automatic provider is: "module:line".
    origin: str | None = None
    # The constructor parameters of a provided class, which are passed when it is made.
    takes: tuple[str, ...] = ()
    # True for the node that gives every provider of a type, as a list.
    collects: bool = False
    # The flavors where it is used. None: every flavor.
    flavors: tuple[str, ...] | None = None


@dataclass(frozen=True, slots=True)
class Want:
    """One thing a unit, class or provider function asks for."""

    wanted: type
    label: str | None = None
    # `list[X]`: every provider of X, in order.
    many: bool = False
    # A parameter or field with a default: it may get nothing.
    optional: bool = False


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
        replace: Iterable[object] = (),
    ):
        self._config = config or Config({})
        for cls in units:
            if not isinstance(cls, type) or UNIT_PATH not in vars(cls):
                raise StartupError(f"{type_name(cls)} is not a unit. Add @unit above the class.")
        if len(set(units)) != len(units):
            raise StartupError("a unit is listed more than once")
        self.units = {cls: Node(cls.__name__, "unit", cls, "app", cls) for cls in units}
        # Providers found in modules, by their source. One source is one node.
        self._described: dict[object, Node] = {}
        self._excluded: set[object] = set()
        self.providers = [_provider(source) for source in provide]
        # A listed class or function may be marked too. It is still one provider.
        self._excluded.update(node.source for node in self.providers if node.kind in ("class", "function"))
        self._nodes = [*self.providers, *self.units.values()]
        self._replace(list(replace))
        for node in self.providers:
            if node.found == "listed" and node.flavors is not None and self._config.flavor not in node.flavors:
                raise StartupError(
                    f"{node.name} is for the flavor {', '.join(node.flavors)}, not {self._config.flavor!r}. "
                    "Remove it from provide=[...], or use replace=[...] in a test."
                )
        _refuse_twins(self._nodes)
        # A copy, because settings are added when something asks for them.
        for node in list(self._nodes):
            self._wire(node)
        # The database that the engine uses for pages.
        self.pages_db: Node | None = None
        # The database that keeps the answers of idempotent commands.
        self.keys_db: Node | None = None
        for cls, node in self.units.items():
            for name, _ in pages_of(cls) if loaded("data.select") else ():
                self.pages_db = self.find(Db, f"{node.name}.{name}", "app")
            for name, member in vars(cls).items():
                mark = getattr(member, OPERATION_MARK, None)
                if mark is not None and getattr(mark, "idempotent", False):
                    self.keys_db = self.find(Db, f"{node.name}.{name}", "app")
        self.jobs_db: Node | None = None
        self.jobs: dict[str, BoundJob] = {}
        self.job_offset = 0.0
        self.events: EventBus | None = None
        if relay is not None or loaded("events.api"):
            relay_settings = RelaySettings() if relay is None else self._config.read("relay", RelaySettings)
            self.events = EventBus.build(units, relay, settings=self._config.events, relay_settings=relay_settings)
        declarations = []
        for cls, node in self.units.items():
            for name, method, mark in jobs_of(cls) if loaded("jobs.api") else ():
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
            if node.kind == "unit":
                _refuse_arguments(node)
            if node.scope == "app" and node.kind != "function" and not node.takes:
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
        # What `Access` says, once the routes are compiled. See `vector2.authz.guard`.
        self.policy: Any = None
        # The database and the sender of each `@webhook` route, filled when the routes are compiled.
        self.webhooks: list[tuple[Node, Node]] = []

    def find(
        self, wanted: type, place: str, scope: str, label: str | None = None, home: str | None = None
    ) -> Node:
        """The one node that provides `wanted`, and `label` if one is given.

        `home` is the module of the class or function that asks. Without it the
        module is worked out from the unit's name in `place`.
        """
        need = f"{place} needs {_named(wanted, label)}"
        if wanted is Caller:
            found = [CALLER]
        elif loaded("data.repo") and is_repo(wanted):
            # Exact match only: a custom repo must not stand in for Repo[Model].
            found = [node for node in self._nodes if node.provides is wanted] or [self._repo(wanted, need)]
        else:
            found = self._choose(wanted, label, self._home_of(place) if home is None else home, need)
        if label is None and not found and (section := section_of(wanted)):
            found = [Node(wanted.__name__, "settings", wanted, "app", self._read(section, wanted, need))]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.data.db", "Db"):
            found = [self._database(need)]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.storage.api", "Storage"):
            found = [self._storage(need)]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.ai.connect", "Connections"):
            found = [self._connections(need)]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.mail.send", "Mailer") and wanted is Mailer:
            found = [self._mailer(need)]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.notify.sms", "Sms"):
            found = [self._notifier(wanted, "TwilioSms", "SmsOutbox.deliver", need)]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.notify.push", "Push"):
            found = [self._notifier(wanted, "FcmPush", "PushOutbox.deliver", need)]
            self._add(found[0])
        if label is None and not found and is_class(wanted, "vector2.userdata.service", "UserData"):
            found = [self._user_data(wanted, need)]
            self._add(found[0])
        if label is None and not found and any(is_class(wanted, module, name) for module, name in _AI_CLASSES):
            found = [self._ai_part(wanted, need)]
            self._add(found[0])
        if not found:
            raise StartupError(self._missing(wanted, label, home or self._home_of(place), need))
        if len(found) > 1:
            names = ", ".join(_title(node) for node in found)
            hint = ""
            if any(node.found == "automatic" for node in found):
                hint = (f" Give them names with @provider(name=...), and ask with Annotated[{type_name(wanted)}, "
                        "Named(...)].")
            raise StartupError(f"{need}, but there is more than one: {names}.{hint}")
        (node,) = found
        if scope == "app" and node.scope == "request":
            raise StartupError(
                f"{need}, which exists only during one request, but {place.split('.')[0]} is shared "
                "by all requests. Take it as a handler parameter instead."
            )
        if node.found == "automatic" and node not in self._nodes:
            self._adopt(node)
        if node is not CALLER:
            node.used_by.append(place)
        return node

    def ask(self, hint: object, place: str, home: str) -> Node:
        """What a handler parameter `Inject[hint]` gets: a class, a named one, or a list."""
        want = _want(hint, place)
        if want.many:
            node = self._collect(want, place, "request", home)
            assert node is not None  # only a want with a default may get nothing
            return node
        return self.find(want.wanted, place, "request", label=want.label, home=home)

    def _choose(self, wanted: type, label: str | None, home: str | None, need: str) -> list[Node]:
        """Providers that match. Listed ones win over the ones found in modules."""
        pool = [node for node in self._pool(wanted, home) if node.label == label and _accepts(node, wanted, need)]
        replaced = [node for node in pool if node.found == "replaced"]
        if replaced:
            return replaced
        listed = [node for node in pool if node.found != "automatic"]
        # An explicit value wins over unflavored ones found in modules. A flavored match is never
        # chosen over another provider by guess: two matches stay two, and the caller refuses them.
        if listed and all(node.flavors is None for node in pool):
            return listed
        return pool

    def _pool(self, wanted: type, home: str | None, every: bool = False) -> list[Node]:
        """Every provider that may be `wanted`: the listed ones, then the marked
        ones of the visible modules. Only the active flavor's, unless `every`.
        A replacement counts in every flavor."""
        listed = [node for node in self._nodes if node.found != "automatic" and not node.collects]
        pool = listed + [node for node in self._visible(wanted, home) if node not in listed]
        if every:
            return pool
        return [node for node in pool if node.flavors is None or node.found == "replaced"
                or self._config.flavor in node.flavors]

    def _visible(self, wanted: type, home: str | None) -> list[Node]:
        """The marked classes and functions in the asker's module (`home`, or all
        unit modules) and in the module that defines the wanted type."""
        modules = [home] if home is not None else []
        if home is None or home.startswith("vector2."):
            # A ready unit of the framework, such as AiUsage, uses the providers the app wrote.
            modules += [cls.__module__ for cls in self.units]
        return self._scan([*modules, getattr(wanted, "__module__", None) or ""])

    def _scan(self, names: Iterable[str]) -> list[Node]:
        """The marked classes and functions of these modules, as nodes not yet in the graph."""
        found = []
        for name in dict.fromkeys(names):
            for source in _marked(name):
                if source in self._excluded:
                    continue
                if (node := self._described.get(source)) is None:
                    node = _provider(source)
                    node.found = "automatic"
                    node.origin = _origin(source)
                    self._described[source] = node
                if node not in found:  # imported in one of these modules and defined in another
                    found.append(node)
        return found

    def _home_of(self, place: str) -> str | None:
        head = place.split(".")[0]
        return next((cls.__module__ for cls in self.units if cls.__name__ == head), None)

    def _missing(self, wanted: type, label: str | None, home: str | None, need: str) -> str:
        if _is_protocol(wanted):
            return (f"{need}, but no provider says it gives {type_name(wanted)}. Add gives={type_name(wanted)} "
                    "to its @provider, or return it from a provider function. A protocol matches only its exact "
                    "type. Use a normal base class if subclasses should match.")
        # Nothing matched in the active flavor, so a match limited to other flavors is the reason.
        elsewhere = [node for node in self._pool(wanted, home, every=True)
                     if node.flavors is not None and node.label == label and _accepts(node, wanted, need)]
        if elsewhere:
            flavors = ", ".join(sorted({flavor for node in elsewhere for flavor in node.flavors or ()})) or "none"
            return (f"{need}, but there is no provider in the flavor {self._config.flavor!r}. Providers exist "
                    f"for: {flavors}. Add one for {self._config.flavor!r} with @provider(flavor=...).")
        names = sorted({node.label for node in self._pool(wanted, home)
                        if node.label is not None and _accepts(node, wanted, need)})
        shown = ", ".join(names) or "none"
        if label is not None:
            return f"{need}, but nothing provides it with that name. Names of {type_name(wanted)}: {shown}."
        if names:
            return (f"{need}, but nothing provides an unnamed {type_name(wanted)}. Names here: {shown}. "
                    f"Ask with Annotated[{type_name(wanted)}, Named(...)].")
        if unseen := _unseen(wanted, need):
            return (f"{need}, but nothing it can see provides it. {unseen} does: import it in {home}, or put it in "
                    f"{wanted.__module__}, next to {type_name(wanted)}.")
        return f"{need}, but nothing provides it. Mark a class or function with @provider, or pass provide=[...]."

    def _wire(self, node: Node) -> None:
        """Finds what the node asks for. Automatic providers found on the way join the graph."""
        wants, takes = _needs_of(node)
        node.takes = takes
        home = getattr(node.source, "__module__", None)
        for name, want in wants.items():
            place = f"{node.name}.{name}"
            if want.many:
                needed = self._collect(want, place, node.scope, home)
            else:
                needed = self.find(want.wanted, place, node.scope, label=want.label, home=home)
            if needed is not None:
                node.needs[name] = needed

    def _collect(self, want: Want, place: str, scope: str, home: str | None) -> Node | None:
        """Every provider of `want.wanted` (or its subclasses), in order, as a list."""
        need = f"{place} needs every {type_name(want.wanted)}"
        members = [node for node in self._pool(want.wanted, home) if _accepts(node, want.wanted, need)]
        if not members:
            if want.optional:
                return None
            raise StartupError(f"{need}, but nothing provides it. Mark a class or function with @provider, or "
                               "pass provide=[...]. To allow none, give the parameter a default, such as = []")
        for member in members:
            if scope == "app" and member.scope == "request":
                raise StartupError(f"{need}: {_title(member)} exists only during one request, but "
                                   f"{place.split('.')[0]} is shared by all requests.")
        for member in members:
            if member.found == "automatic" and member not in self._nodes:
                self._adopt(member)
            member.used_by.append(place)
        keys = [f"_{index}" for index in range(len(members))]
        node = Node(f"every {type_name(want.wanted)}", "function", list, scope, _collector(keys),
                    needs=dict(zip(keys, members)), collects=True)
        self._adopt(node)
        return node

    def _adopt(self, node: Node) -> None:
        """Registers an automatic provider or a list, and finds what it needs. Once the app is
        built, the order and the values are updated too."""
        self._nodes.append(node)
        if not node.collects:
            self.providers.append(node)
            self._wire(node)
        if not hasattr(self, "_shown"):
            return
        if self._running:
            raise StartupError(f"{node.name} is asked for after the app started. Ask for it at startup.")
        self.order = _in_order(self._nodes)
        if node.scope == "app" and node.kind != "function" and not node.takes:
            ready = node.kind in ("object", "settings")
            self.values[node] = self._shown[node] = node.source if ready else node.source()
            self._fill(node)

    def _replace(self, replacements: list[object]) -> None:
        """Each `replace=` item takes the place of the one provider it stands for: the one with its
        type, or that its class extends, or that extends the type it gives. Names must be equal.
        Anything else is an error, so a typo is never silent. The replaced provider never opens."""
        units = [cls.__module__ for cls in self.units]
        for source in replacements:
            new = _provider(source)
            new.found = "replaced"
            lineage = new.provides.__mro__[:-1]  # without `object`
            if new.kind in ("class", "function"):
                # The replacement is listed once; its own module-level copy must not be found too.
                self._excluded.add(source)
            pool = [node for node in self._nodes if node.kind != "unit" and not node.collects]
            pool += self._scan([*units, *(cls.__module__ for cls in (type(source), *lineage)),
                                getattr(source, "__module__", None) or ""])
            pool = [node for node in pool if node.label == new.label]
            found = ([node for node in pool if node.provides is new.provides]
                     or [node for node in pool if node.provides in lineage]
                     or [node for node in pool if new.provides in node.provides.__mro__])
            active = [node for node in found if node.flavors is None or self._config.flavor in node.flavors]
            # Providers of other flavors only: none of them is used now, so there is nothing to take out.
            if len(active) > 1 or not found:
                named = f" named {new.label!r}" if new.label else ""
                which = ": " + ", ".join(_title(node) for node in active) if active else ""
                raise StartupError(f"replace={new.name} matches {len(active)} providers of "
                                   f"{type_name(new.provides)}{named}{which}. It must match exactly one. Extend "
                                   "the class it replaces, or say what it gives with @provider(gives=...).")
            for target in active:
                if target in self._nodes:
                    self._nodes.remove(target)
                    self.providers.remove(target)
                else:
                    self._excluded.add(target.source)
            if found[0].provides in lineage:
                new.provides = found[0].provides
            self._nodes.append(new)
            self.providers.append(new)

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

    def _user_data(self, cls: type, need: str) -> Node:
        """`UserData` with the personal tables of all models that are imported."""
        from vector2.data.model import Model
        from vector2.userdata.plan import plan_of

        for file in sorted(self._config.folder.glob("features/*/models.py")):
            if file.parent.name.isidentifier():
                importlib.import_module(f"features.{file.parent.name}.models")
        tables = plan_of(Model.__subclasses__())
        db = self.find(Db, need, "app")
        data = cls(lambda: self.values[db], tables, lambda: self.policy and self.policy.access)
        return Node("UserData", "object", cls, "app", data, {"db": db})

    def _notifier(self, wanted: type, real: str, job: str, need: str) -> Node:
        """The sender of `[sms]` or `[push]`. With its outbox in the units, `send` queues a job."""
        module = sys.modules[wanted.__module__]
        section = getattr(module, f"{wanted.__name__}Settings")
        sender = getattr(module, real)(self._read(section_of(section), section, need))
        sender._job = lambda: self.jobs.get(job)
        return Node(wanted.__name__, "object", wanted, "app", sender)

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
        make = ai_settings.rag if is_class(wanted, "vector2.rag", "Rag") else ai_settings.memory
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
        """A provider of `hint`. An `Annotated[X, ...]` hint counts X. A `list[X]` hint
        counts any provider of X or a subclass, so a body can never send them."""
        hint = _strip(hint)
        many = typing.get_origin(hint) is list
        if many:
            (item,) = typing.get_args(hint)
            hint = _strip(item)
        if not isinstance(hint, type):
            return None
        pool = self._pool(hint, None, every=True)
        if many:
            return next((node for node in pool if _accepts(node, hint, "")), None)
        return next((node for node in pool if node.provides is hint and not node.collects), None)

    @contextlib.asynccontextmanager
    async def running(self) -> AsyncIterator[None]:
        """Opens what functions provide, in order. Closes it in reverse order."""
        if self._running:
            raise StartupError("this app is already running")
        self._running = True
        try:
            async with contextlib.AsyncExitStack() as stack:
                for node in self.order:
                    if node.scope != "app" or (node.kind != "function" and not node.takes):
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
                                     if loaded("data.db") and isinstance(value, Db)), None)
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
                     if loaded("data.db") and isinstance(db, Db) and db._cache is not None), None)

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
            # A dataclass, which may be frozen, already has its constructor parameters.
            made_with = node.takes if dataclasses.is_dataclass(node.source) else ()
            for name, needed in node.needs.items():
                if needed in self._shown and name not in made_with:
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
        marks = vars(source)
        gives = marks.get(PROVIDER_GIVES)
        if gives is not None:
            _check_gives(source, gives)
        return Node(source.__name__, "class", source if gives is None else gives, marks.get(PROVIDER_SCOPE, "app"),
                    source, label=marks.get(PROVIDER_NAME), flavors=marks.get(PROVIDER_FLAVORS))
    if inspect.isfunction(source) or inspect.ismethod(source):
        scope = getattr(source, PROVIDER_SCOPE, "app")
        return Node(source.__name__, "function", _returned(source), scope, source,
                    label=getattr(source, PROVIDER_NAME, None), flavors=getattr(source, PROVIDER_FLAVORS, None))
    return Node(type(source).__name__, "object", type(source), "app", source)


def _check_gives(cls: type, gives: type) -> None:
    """A class that says it gives an interface must have its members. Nothing is guessed."""
    if _is_protocol(gives):
        missing = [name for name in typing.get_protocol_members(gives) if not _has_member(cls, name)]
        if missing:
            raise StartupError(f"{cls.__name__} says it gives {gives.__name__}, but has no "
                               f"{', '.join(missing)}. Add them, or fix gives=.")
    elif not issubclass(cls, gives):
        raise StartupError(f"{cls.__name__} says it gives {gives.__name__}, but does not extend it.")


def _has_member(cls: type, name: str) -> bool:
    return hasattr(cls, name) or name in inspect.get_annotations(cls)


def _is_protocol(hint: object) -> bool:
    return getattr(hint, "_is_protocol", False) is True


def _marked(name: str) -> list[object]:
    """The classes and functions marked with @provider that a module has, defined or imported.
    A module is read only if it is already imported: nothing is loaded by the framework."""
    module = sys.modules.get(name)
    if module is None:
        return []
    found: list[object] = []
    for value in list(vars(module).values()):
        if isinstance(value, type) and UNIT_PATH in vars(value):
            continue
        marked = (isinstance(value, type) or inspect.isfunction(value)) and PROVIDER_SCOPE in vars(value)
        if marked and not any(value is other for other in found):
            found.append(value)
    return found


def _unseen(wanted: type, need: str) -> str | None:
    """A marked provider of `wanted` in another loaded module. Only for the error message."""
    for name in list(sys.modules):
        for source in _marked(name):
            try:
                node = _provider(source)
                if _accepts(node, wanted, need):
                    return f"{node.name} at {_origin(source)}"
            except StartupError:
                continue  # a broken provider of another module is not this error
    return None


def _origin(source: object) -> str:
    line = getattr(getattr(source, "__code__", None), "co_firstlineno", None)
    if line is None:
        try:
            line = inspect.getsourcelines(source)[1]
        except (OSError, TypeError):
            line = "?"
    return f"{getattr(source, '__module__', '?')}:{line}"


def _title(node: Node) -> str:
    text = node.name if node.label is None else f"{node.name} named {node.label!r}"
    return f"{text} at {node.origin}" if node.origin else text


def _named(wanted: type, label: str | None) -> str:
    return type_name(wanted) if label is None else f"{type_name(wanted)} named {label!r}"


def _accepts(node: Node, wanted: type, need: str) -> bool:
    """The provider's type is `wanted`, or a subclass of it. A protocol takes only its exact type."""
    if node.provides is wanted:
        return True
    if _is_protocol(wanted):
        return False
    return _is_a(node.provides, wanted, need)


def _collector(keys: list[str]) -> Callable[..., list]:
    def collect(**items: object) -> list:
        return [items[key] for key in keys]

    return collect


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


def _needs_of(node: Node) -> tuple[dict[str, Want], tuple[str, ...]]:
    """What a node asks for, and the constructor parameters that are passed when it is made."""
    if node.kind == "object":
        return {}, ()
    if node.kind == "function":
        return _function_wants(node), ()
    wants = {}
    for name, hint in hints(node.source, node.name).items():
        if typing.get_origin(hint) is typing.ClassVar:
            continue
        optional = _has_default(node.source, name)
        if optional and not _is_list(hint):
            continue
        wants[name] = _want(hint, f"{node.name}.{name}", optional)
    if node.kind != "class":
        return wants, ()
    init = _init_wants(node)
    wants.update(init)
    return wants, tuple(init)


def _function_wants(node: Node) -> dict[str, Want]:
    found = hints(node.source, node.name)
    wants = {}
    for param in inspect.signature(node.source).parameters.values():
        place = f"{node.name}.{param.name}"
        optional = param.default is not param.empty
        if optional and not _is_list(found.get(param.name)):
            continue
        if param.kind in (param.POSITIONAL_ONLY, param.VAR_POSITIONAL, param.VAR_KEYWORD):
            raise StartupError(f"{place}: use plain parameters, without *, ** or /")
        if param.name not in found:
            raise StartupError(f"{place} needs a type, such as {param.name}: Settings")
        wants[param.name] = _want(found[param.name], place, optional)
    return wants


def _init_wants(node: Node) -> dict[str, Want]:
    """The required parameters of a provided class's constructor, which need a type."""
    cls = node.source
    if cls.__init__ is object.__init__:
        return {}
    try:
        params = inspect.signature(cls).parameters.values()
    except (TypeError, ValueError):
        return {}
    found = hints(cls.__init__, f"{node.name}.__init__")
    wants = {}
    for param in params:
        if param.kind in (param.VAR_POSITIONAL, param.VAR_KEYWORD) or param.default is not param.empty:
            continue
        place = f"{node.name}.{param.name}"
        if param.kind is param.POSITIONAL_ONLY:
            raise StartupError(f"{place}: use plain parameters, without /")
        if param.name not in found:
            raise StartupError(f"cannot create {node.name}: provided classes take no arguments unless each "
                               f"has a type, such as {param.name}: Settings. {place} needs one.")
        wants[param.name] = _want(found[param.name], place)
    return wants


def _strip(hint: object) -> object:
    return typing.get_args(hint)[0] if typing.get_origin(hint) is Annotated else hint


def _is_list(hint: object) -> bool:
    return typing.get_origin(_strip(hint)) is list


def _want(hint: object, where: str, optional: bool = False) -> Want:
    """Reads a type hint: `Pool`, `Annotated[Pool, Named("reports")]` or `list[HealthCheck]`."""
    label = None
    if typing.get_origin(hint) is Annotated:
        base, *extra = typing.get_args(hint)
        names = [item for item in extra if isinstance(item, Named)]
        if len(names) > 1:
            raise StartupError(f"{where}: use one Named, not {len(names)}")
        label = names[0].name if names else None
        hint = base
    if typing.get_origin(hint) is list:
        (item,) = typing.get_args(hint)
        if not isinstance(item, type):
            raise StartupError(f"{where} must be list[SomeClass], not list[{type_name(item)}]")
        return Want(item, None, True, optional)
    if not isinstance(hint, type):
        raise StartupError(f"{where} must name a class, not {type_name(hint)}")
    return Want(hint, label)


def _has_default(cls: type, name: str) -> bool:
    if (entry := getattr(cls, "__dataclass_fields__", {}).get(name)) is not None:
        return entry.default is not MISSING or entry.default_factory is not MISSING
    return not isinstance(getattr(cls, name, MISSING), types.MemberDescriptorType | type(MISSING))


def _is_a(provided: type, wanted: type, need: str) -> bool:
    try:
        return issubclass(provided, wanted)
    except TypeError as e:
        raise StartupError(
            f"{need}, but it cannot be compared with the providers ({e}). Use a normal base class."
        ) from e


def _refuse_twins(nodes: list[Node]) -> None:
    seen: dict[tuple[type, str | None], Node] = {}
    for node in nodes:
        if other := seen.get((node.provides, node.label)):
            raise StartupError(
                f"{type_name(node.provides)} is provided more than once: by {_title(other)} and "
                f"{_title(node)}. Keep one, or give one of them its own name with @provider(name=...)."
            )
        seen[(node.provides, node.label)] = node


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
        raise StartupError(f"cannot create {node.name}: units take no arguments ({e})") from e


def _is_plain(function: Callable) -> bool:
    return not (
        inspect.iscoroutinefunction(function)
        or inspect.isgeneratorfunction(function)
        or inspect.isasyncgenfunction(function)
    )


def _make(node: Node, arguments: dict[str, object]) -> object:
    """Creates a value that needs no waiting and no closing. A class gets its constructor
    parameters in the constructor, and its other needs as attributes. A dataclass gets all in
    its constructor."""
    if node.kind == "class":
        made = node.source(**{name: arguments[name] for name in node.takes})
        for name, value in arguments.items():
            if not (name in node.takes and dataclasses.is_dataclass(node.source)):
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
    if _is_protocol(node.provides):
        missing = [name for name in typing.get_protocol_members(node.provides) if not hasattr(made, name)]
        if missing:
            raise TypeError(f"{node.name} gave {type(made).__name__}, which has no {', '.join(missing)} "
                            f"of {node.provides.__name__}")
    elif not isinstance(made, node.provides):
        raise TypeError(f"{node.name} gave {type(made).__name__}, not {node.provides.__name__}")
    return made


def _list(places: list[str]) -> str:
    return ", ".join(places) or "nothing"
