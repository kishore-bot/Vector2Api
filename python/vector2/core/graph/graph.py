"""The wiring of an application: who provides what, who needs it, and the
order in which it starts. Built once, at startup."""

import contextlib
import dataclasses
import functools
import typing
from collections.abc import Callable, Iterable, AsyncIterator, Sequence
from typing import Any

from vector2.config.settings import Config, section_of
from vector2.core.contract import contract_of, view_of
from vector2.core.errors import StartupError
from vector2.core.graph.nodes import CALLER, Node, Want, in_order
from vector2.core.graph.read import (
    _accepts,
    _collector,
    _is_protocol,
    _marked,
    _named,
    _needs_of,
    _origin,
    _provider,
    _strip,
    _title,
    _unseen,
    _want,
)
from vector2.core.graph.run import _is_plain, _list, _make, _open, _refuse_arguments
from vector2.core.parts import loaded, parts
from vector2.core.types import type_name
from vector2.core.unit import OPERATION_MARK, UNIT_PATH, Caller
lazy from vector2.data.db import Db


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
        # The database that keeps the answers of idempotent commands.
        self.keys_db: Node | None = None
        for cls, node in self.units.items():
            for name, member in vars(cls).items():
                mark = getattr(member, OPERATION_MARK, None)
                if mark is not None and getattr(mark, "idempotent", False):
                    self.keys_db = self.find(Db, f"{node.name}.{name}", "app")
        # Set by the parts that declare them: the database of pages, and of jobs.
        self.pages_db: Node | None = None
        self.jobs_db: Node | None = None
        self.jobs: dict[str, Any] = {}
        self.job_offset = 0.0
        self.job_aliases: dict[str, Any] = {}
        self.events: Any = None
        self.relay = relay
        for part in parts():
            part.declare(self)
        self.order = in_order(self._nodes)
        # What exists now. Functions of the app add theirs when it starts.
        self.values: dict[Node, object] = {}
        for node in self.order:
            if node.kind == "unit":
                _refuse_arguments(node)
            if node.scope == "app" and node.kind != "function" and not node.takes:
                ready = node.kind in ("object", "settings")
                self.values[node] = node.source if ready else node.source()
        self.cache: Any = None
        self.cached_methods: dict[str, Any] = {}
        for part in parts():
            part.start(self)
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
        elif any(part.exact(wanted) for part in parts()):
            # Exact match only: a custom repo must not stand in for Repo[Model].
            found = [node for node in self._nodes if node.provides is wanted] or [self._offer(wanted, need)]
        else:
            found = self._choose(wanted, label, self._home_of(place) if home is None else home, need)
        if label is None and not found and (section := section_of(wanted)):
            found = [Node(wanted.__name__, "settings", wanted, "app", self.read(section, wanted, need))]
            self.add(found[0])
        if label is None and not found and (node := self._offer(wanted, need)) is not None:
            found = [node]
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

    def _offer(self, wanted: type, need: str) -> Node | None:
        """The first part that provides `wanted` unlisted, such as a database. It joins the graph."""
        for part in parts():
            node = part.provide(wanted, self, need)
            if node is not None:
                self.add(node)
                return node
        return None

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
        self.order = in_order(self._nodes)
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

    def add(self, node: Node) -> None:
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

    @property
    def config(self) -> Config:
        return self._config

    @property
    def started(self) -> bool:
        """Whether the app is running: between its start and its stop."""
        return self._running

    def read(self, section: str, wanted: type, need: str) -> object:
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
                for part in parts():
                    part.open(self, stack)
                yield
        finally:
            self.cache = None
            self._running = False

    def _method_cache(self) -> Any:
        return self.cache

    def _db_query_cache(self) -> Any:
        return next((db._cache for db in self.values.values()
                     if loaded("data.db") and isinstance(db, Db) and db._cache is not None), None)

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
        order = [node for node in in_order([s for s in slots if isinstance(s, Node)])]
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



def _refuse_twins(nodes: list[Node]) -> None:
    seen: dict[tuple[type, str | None], Node] = {}
    for node in nodes:
        if other := seen.get((node.provides, node.label)):
            raise StartupError(
                f"{type_name(node.provides)} is provided more than once: by {_title(other)} and "
                f"{_title(node)}. Keep one, or give one of them its own name with @provider(name=...)."
            )
        seen[(node.provides, node.label)] = node
