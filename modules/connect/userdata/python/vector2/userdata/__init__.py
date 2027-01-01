"""Export and erase the data of one person. Declarations only: the module
`userdata`, in Rust, does the work.

A model says whose rows it holds with a mark on a field (`vector2.db`), and the
database module shows and erases them:

    owner: Annotated[str, Person(erase="delete")]

Marked methods are for files and outside systems:

    @person_export("orders")
    async def export_orders(self, user: str, after: str = "") -> OrdersOfUser: ...

    @person_erase("orders")
    async def erase_orders(self, user: str, after: str = "") -> Erased: ...

    plan = await self.userdata.plan(user_id)
    request = await self.userdata.erase(user_id, plan.digest)

The tenant is the one of the verified caller. A user asks for their own data;
for another user the caller needs the permission `[userdata] permission`
("userdata:others"). Put `allow=` on your route as usual.

The marked methods are the app's own work: they run for the tenant, with no user
and no rights, and no rule of `only` counts for them. Filter by `user` yourself.
"""

import sys
from collections.abc import Callable, Iterable
from dataclasses import dataclass

from vector2 import StartupError, _loop
from vector2._engine import module_ask, module_call
from vector2.declare import starts_alone

__all__ = [
    "Block",
    "Erased",
    "Plan",
    "PlanTable",
    "Status",
    "Table",
    "Userdata",
    "person_erase",
    "person_export",
]


@dataclass(frozen=True, slots=True)
class Erased:
    """What a `@person_erase` method returns: the rows it removed now, and a
    `next` that is not empty while more may be left. Remove the first rows that
    are there, so a method that runs again after a crash removes nothing twice."""

    count: int
    next: str = ""


@dataclass(frozen=True, slots=True)
class Table:
    """The rows of one table in a block of an export, each as a JSON object."""

    table: str
    kept: str
    rows: list[str]


@dataclass(frozen=True, slots=True)
class Block:
    """One block of an export. Ask with `next` until it is None."""

    tables: list[Table]
    next: str | None


@dataclass(frozen=True, slots=True)
class PlanTable:
    table: str
    rows: int
    # "" for rows that the erase removes, else why they stay.
    kept: str


@dataclass(frozen=True, slots=True)
class Plan:
    """What an erase would do. `notes` names what it cannot reach."""

    digest: str
    tables: list[PlanTable]
    notes: list[str]


@dataclass(frozen=True, slots=True)
class Status:
    # "running" or "done".
    state: str
    # The report as JSON: each table with its counts, and the notes.
    report: str


@dataclass(frozen=True, slots=True)
class _Mark:
    kind: str
    name: str
    keep: str


def _mark[F: Callable](kind: str, name: str, keep: str) -> Callable[[F], F]:
    if not isinstance(name, str) or not name or len(name) > 100:
        raise StartupError(f'@person_{kind} needs the name of its data, such as @person_{kind}("orders")')

    def leave(fn: F) -> F:
        if getattr(fn, "__vector_work__", None) is not None:
            raise StartupError(f"{fn.__qualname__} has two marks for work. Keep one, and call a shared method")
        fn.__vector_work__ = ("userdata", _Mark(kind, name, keep))
        return starts_alone(f"@person_{kind}", fn)

    return leave


def person_export[F: Callable](name: str, *, keep: str = "") -> Callable[[F], F]:
    """A method `(self, user: str, after: str = "")` of a unit or service. It
    returns a class of yours with `rows: list[..]` and `next: str`. `keep` says
    why an erase leaves these rows; without it a `@person_erase` of the same
    name is needed."""
    return _mark("export", name, keep)


def person_erase[F: Callable](name: str) -> Callable[[F], F]:
    """A method `(self, user: str, after: str = "") -> Erased`."""
    return _mark("erase", name, "")


class Userdata:
    """Ask for it by type, in a route with a signed-in caller."""

    async def _ask(self, service: str, *values):
        return await module_ask(f"userdata.{service}/1", (_loop.asker.get(), *values), None, "")

    async def export(self, user: str, *, after: str | None = None) -> Block:
        """One block of the data of `user`."""
        tables, following = await self._ask("export", user, after)
        return Block([Table(*table) for table in tables], following)

    async def plan(self, user: str) -> Plan:
        digest, tables, notes = await self._ask("plan", user)
        return Plan(digest, [PlanTable(*table) for table in tables], list(notes))

    async def erase(self, user: str, digest: str) -> str:
        """Starts the erase of exactly the plan with this `digest`, as a job, and
        gives the id of the request. A changed plan is refused."""
        return await self._ask("erase", user, digest)

    async def status(self, request: str) -> Status:
        return Status(*await self._ask("status", request))

    # Tells the engine that this class calls a module.
    export.__vector_direct__ = None


def _databases(units: Iterable[type]) -> None:
    """Says at the start which databases hold models, so every one is asked."""
    load = sys.modules.get("vector2.db.load")
    entries = () if load is None else load.databases(units)
    module_call("userdata.databases/1", (entries,))


_loop.on_open.append(_databases)
