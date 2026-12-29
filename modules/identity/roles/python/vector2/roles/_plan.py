"""What the rules of one route need, worked out once at startup. The engine calls
`route` for each route that has a permission with a rule."""

import dataclasses
import inspect
import re
import sys
import typing
from typing import Any

from vector2 import Caller
from vector2.errors import StartupError


def route(where: str, permission: str, rules: tuple, path: list, body: type | None, address: str,
          fresh: bool = False) -> tuple:
    """`rules` are the rule classes of the permission, `path` is (name, type) for
    each path parameter of the handler, `body` the class of its body or None,
    `address` the whole path of the route, such as "/orders/{id}".

    Gives `(spec, keys)`: `keys` are the places in `path` of the ids that load a
    row, in the order in which `_guard.check` gets them. `spec` is
    `(where, asks, rows, fresh)`: `fresh` is the permission when it is asked in the
    database, else None. An ask is (rule place, rule name, places of the
    values), and a row is (rule place, locked loader, unlocked loader).
    The values are: the caller, the rows, then the body."""
    models: list[type] = []
    keys: list[int] = []
    rows: list[tuple[int, str, str]] = []
    asks = []
    wanted_of = [_wanted(where, permission, cls, path, body, address) for cls in rules]
    for at, (cls, wanted) in enumerate(zip(rules, wanted_of)):
        for kind, model, key in wanted:
            if kind == "row" and model not in models:
                models.append(model)
                keys.append(key)
                rows.append((at, *_attach(where, cls, model, path[key][1])))
    body_at = 1 + len(models)
    for at, (cls, wanted) in enumerate(zip(rules, wanted_of)):
        if not hasattr(cls, "allow"):
            continue
        places = tuple(0 if kind == "caller" else 1 + models.index(model) if kind == "row" else body_at
                       for kind, model, _ in wanted)
        asks.append((at, cls.__name__, places))
    return (where, tuple(asks), tuple(rows), permission if fresh else None), keys


def use(access: object) -> None:
    """Loads the rule sets of `only` of this app's `Access` (None: it has none), at
    every start and before the plans: another app of the process may have had others."""
    found = _row_rules(access)
    if found or "vector2.db.rules" in sys.modules:
        from vector2.db import rules

        rules.use(found.items())


def sets(access: object, permission: str | None) -> tuple[int, ...]:
    """The rule sets of a route or of work with `allow=permission`. The number of a
    set is its place in what `use` loads, read from the app's own `Access`: another
    app that starts meanwhile cannot change the answer."""
    found = list(_row_rules(access))
    return (found.index(permission),) if permission in found else ()


def _row_rules(access: object) -> dict[str, list[type]]:
    """The classes with `only` for each permission, in the order of `Access(rules=...)`."""
    found: dict[str, list[type]] = {}
    for cls in () if access is None else access.rules:
        if hasattr(cls, "only"):
            for permission in cls.__vector_rule__:
                found.setdefault(permission, []).append(cls)
    return found


def _wanted(where: str, permission: str, cls: type, path: list, body: type | None, address: str) -> list:
    """`(kind, model, place in path)` for each parameter of `allow`."""
    allow = inspect.getattr_static(cls, "allow", None)
    # A rule with `only` alone is in the plans of the database: nothing to ask.
    if allow is None and hasattr(cls, "only"):
        return []
    if not inspect.isfunction(allow):
        raise StartupError(f"{cls.__name__} needs a method allow(self, user: Caller, ...) -> bool")
    hints = typing.get_type_hints(allow)
    found: list = []
    seen: set[type] = set()
    for param in list(inspect.signature(allow).parameters.values())[1:]:
        here = f"{cls.__name__}.allow({param.name})"
        if param.kind is not param.POSITIONAL_OR_KEYWORD:
            raise StartupError(f"{here}: use plain parameters, without *, ** or /")
        hint = hints.get(param.name)
        if not isinstance(hint, type):
            raise StartupError(f"{here} needs a type: Caller, a model such as Order, or the class of the body")
        if hint in seen:
            raise StartupError(f"{here}: there is one {hint.__name__} already")
        seen.add(hint)
        if hint is Caller:
            found.append(("caller", None, None))
        elif "__vector_model__" in vars(hint):
            found.append(("row", hint, _key_place(where, permission, cls, hint, path, address)))
        elif hint is body:
            found.append(("body", None, None))
        else:
            raise StartupError(f"{where} needs {permission!r}, whose rule {cls.__name__} decides with a "
                               f"{hint.__name__}, but the body of the route is another class, or there is none")
    return found


def _key_place(where: str, permission: str, cls: type, model: type, path: list, address: str) -> int:
    """Which path parameter is the key of `model`: `{order_id}`, `{order}`, or `{id}`
    when the address is about the model, such as `/orders/{id}`."""
    snake = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", model.__name__).lower()
    names = ("id", f"{snake}_id", snake)
    fits = [at for at, (name, _) in enumerate(path) if name in names]
    if len(fits) != 1:
        raise StartupError(f"{where} needs {permission!r}, whose rule {cls.__name__} decides with a "
                           f"{model.__name__}, so its path needs exactly one of {{id}}, {{{snake}_id}} or "
                           f"{{{snake}}}. It has {len(fits)}")
    # `/customers/{id}` with a rule on Order would ask about the order that has the
    # number of the customer, and could say yes to the wrong thing.
    if path[fits[0]][0] == "id" and not _about(address, snake):
        raise StartupError(f"{where} needs {permission!r}, whose rule {cls.__name__} decides with a "
                           f"{model.__name__}, but {{id}} in {address} may be the key of something else. "
                           f"Write {{{snake}_id}}")
    return fits[0]


def _about(address: str, snake: str) -> bool:
    """Whether the part before `{id}` names the model, in the singular or the plural."""
    parts = address.strip("/").split("/")
    at = parts.index("{id}")
    before = parts[at - 1].replace("-", "_").lower() if at else ""
    plural = snake[:-1] + "ies" if snake.endswith("y") else snake
    return before in (snake, snake + "s", snake + "es", plural)


def _attach(where: str, cls: type, model: type, given: object) -> tuple[str, str]:
    """Puts two `@db` functions on the rule class that read one row by its key, one
    that locks it for a command, and gives their names. The database module reads
    them with all the others when the app starts."""
    from vector2.db import decorator, steps as s
    from vector2.db.schema import spec_of
    from vector2.db.values import Arg

    spec = spec_of(model)
    fields = tuple(one.name for one in dataclasses.fields(model))
    hint = typing.get_type_hints(model)[spec.key]
    if _base(hint) is not _base(given):
        raise StartupError(f"{where}: the path value is {_name(given)}, but the key of {model.__name__} is "
                           f"{_name(hint)}. Give the parameter the type of the key")
    names = []
    for lock in (True, False):
        name = f"_vector_row_{model.__name__}_{id(model)}_{'locked' if lock else 'open'}"
        names.append(name)
        if name in vars(cls):
            continue

        def load(self: Any, key: Any) -> Any:
            raise NotImplementedError

        load.__name__ = name
        load.__qualname__ = f"{cls.__qualname__}.{name}"
        load.__module__ = cls.__module__
        wrapper = decorator.db(load)
        declared = getattr(wrapper, decorator.DECLARED_ATTR)
        # Set here, so it is not traced from a source: the plan is made already.
        declared.hint = model
        declared.plan = s.Plan(load.__qualname__, (s.ArgSpec("key", hint),), (s.Get(model, Arg(0), lock),),
                               s.Rows(0, model, fields, True), False)
        setattr(cls, name, wrapper)
    return names[0], names[1]


def _base(hint: object) -> object:
    """`int` of `Annotated[int, ...]` and of a `type` alias."""
    while True:
        if isinstance(hint, typing.TypeAliasType):
            hint = hint.__value__
        elif typing.get_origin(hint) is typing.Annotated:
            hint = typing.get_args(hint)[0]
        else:
            return hint


def _name(hint: object) -> str:
    return getattr(_base(hint), "__name__", str(hint))
