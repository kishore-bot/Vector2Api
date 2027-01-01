"""Startup of the `@db` methods of the units, services and repos of the app (corrections 2 and 4).

`prepare(units)` runs at every start (`vector2._loop.on_open`). Each method is traced
once; its plan is kept. Every start loads the plans again, per database entry, and
the engine gives back the plan numbers. Only `@db` methods of those classes and
of their bases are loaded. A refusal names the function."""

from collections.abc import Iterable
from typing import Any

from vector2 import _engine, _rights
from vector2.db import build, decorator, encode, promised, referring, rules, steps, trace
from vector2.db.decorator import DIRECT_ATTR, Declared, hint_of
from vector2.errors import StartupError


def prepare(units: Iterable[type] = ()) -> None:
    units = tuple(units)
    group = _declared_of(units)
    for item in group:
        if item.plan is None:
            same = {
                other.name: other.function
                for other in group
                if other.owner == item.owner and (other.database or "") == (item.database or "")
            }
            item.plan = trace.trace(item.function, same)
            item.hint = hint_of(item.function)
        if item.replica and (
            item.plan.writes or item.seconds is not None
            or any(isinstance(step, steps.Get | steps.Find) and step.lock for step in item.plan.steps)
        ):
            raise StartupError(f"vector2: {item.function.__qualname__}: replica=True needs an uncached read-only @db method")
    audited = False
    routes = promised.pages(units, [item.hint for item in group])
    for entry in dict.fromkeys(item.database or "" for item in group):
        audited |= _load_entry(entry, [item for item in group if (item.database or "") == entry], routes)
    # With it the engine says the caller of each request, for the audit log.
    _rights.audited[0] = audited


def databases(units: Iterable[type]) -> tuple[str, ...]:
    """The database entries that `prepare` loads for these classes."""
    return tuple(dict.fromkeys(item.database or "" for item in _declared_of(units)))


def _declared_of(units: Iterable[type]) -> list[Declared]:
    """The `@db` methods of these classes (units, services, repos) and of their bases, each once, in definition order."""
    found: dict[int, Declared] = {}
    for unit in units:
        for cls in unit.__mro__:
            for value in vars(cls).values():
                item = getattr(value, decorator.DECLARED_ATTR, None)
                if isinstance(item, Declared):
                    found.setdefault(id(item), item)
    return list(found.values())


def _load_entry(entry: str, group: list[Declared], routes: tuple[tuple[str, tuple[str, ...]], ...]) -> bool:
    """True when the database has audited models."""
    ids = encode.Ids()
    plans: list[Any] = []
    tenanted: list[bool] = []
    for item in group:
        ids.seen.clear()
        # Named with its class, for the messages of the startup.
        plans.append((item.function.__qualname__, *encode.plan(item.plan, ids)[1:]))
        tenanted.append(encode.uses_tenant(ids))
    try:
        # "" says that these are the models of the app; a module gives its own name.
        ruled = rules.arguments(ids)
        catalog = ids.catalog()
        # `[place in plans, seconds]` for each `@cached`; the rules stand before it.
        kept = tuple((place, item.seconds) for place, item in enumerate(group) if item.seconds is not None)
        # The marks of personal data are last: the database erases by them.
        audited = ids.audited()
        replicas = tuple(
            item.function.__qualname__ for item, tenant in zip(group, tenanted, strict=True) if item.replica and tenant
        )
        rules_of = ruled[0] if ruled else None
        arguments = (entry, catalog, tuple(plans), "", rules_of, kept, ids.marks(), audited, replicas, routes)
        # Models that no function uses and that point to one that does: a database
        # without links of its own looks there before a remove. No table is made.
        if unused := referring.models(ids.classes()):
            try:
                for cls in unused:
                    ids.of(cls)
                arguments = (*arguments, ids.catalog())
            except Exception as error:
                # Only a database that looks at these models refuses the start for it.
                arguments = (*arguments, str(error))
        numbers = _engine.module_call("db.load/1", arguments, None, entry)
    except Exception as error:
        names = ", ".join(item.function.__qualname__ for item in group)
        raise StartupError(f"vector2: the engine refused the @db functions {names}: {error}") from error
    if len(numbers) != len(group):
        raise StartupError(f"vector2: the engine gave {len(numbers)} plan numbers for {len(group)} @db functions")
    for item, number, needs_tenant in zip(group, numbers, tenanted, strict=True):
        item.number = number
        item.made = build.maker(item.plan.answer, item.hint)
        item.needs_tenant = needs_tenant
        item.writer = item.function.__qualname__ if item.plan.writes else None
        item.audited = bool(audited) and item.plan.writes
        direct = (item.wrapper, "db.run/1", entry, number, needs_tenant, item.plan.writes)
        # A seventh item only for a write that the audit log needs the caller of.
        if item.replica:
            direct = (*direct, False, True)
        elif item.audited:
            direct = (*direct, True)
        setattr(item.wrapper, DIRECT_ATTR, direct)
    return bool(audited)
