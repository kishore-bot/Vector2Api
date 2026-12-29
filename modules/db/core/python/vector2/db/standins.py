"""Stand-ins: what an `@db` function gets for its arguments and for the results of
its words while it is traced once at startup. Every stand-in refuses the Python
operations that would read a value now (truth, length, iteration, hash, text,
number), with the rule of traps.md. Slots start with `_` so that a user field
called `name`, `value` or `model` is never shadowed."""

import dataclasses
import datetime
import decimal
import enum
import functools
import types
import typing
import uuid
from collections.abc import Callable, Iterator
from typing import Any, Union

from vector2.db.conditions import Compare, Condition, Holds
from vector2.db.column import Arith, Column
from vector2.db.recorder import TraceError, current
from vector2.db.values import Arg, Const, Item, Made, Math, Now, Row, Value

_SCALARS = (
    bool, int, float, str, bytes, decimal.Decimal, datetime.date, datetime.time, datetime.timedelta,
    uuid.UUID, enum.Enum,
)


class _Guards:
    """What a stand-in refuses. Python asks for these when it tests or counts a value."""

    __slots__ = ()

    def __bool__(self) -> bool:
        raise TraceError("plan-bool", "a plan value has no truth value")

    def __iter__(self) -> Iterator[Any]:
        raise TraceError("plan-loop", "a plan value cannot be looped over here")

    def __len__(self) -> int:
        raise TraceError("plan-len", "len() of a plan value is read once at startup")

    def __hash__(self) -> int:
        raise TraceError("plan-hash", "a plan value cannot be hashed or used as a dict key")

    def __eq__(self, other: object) -> bool:  # type: ignore[override]
        # The row itself is not a value: `project == x` would otherwise be False for every request.
        raise TraceError("plan-compare", "a row is compared by its field: use project.id, not project")

    def __ne__(self, other: object) -> bool:  # type: ignore[override]
        raise TraceError("plan-compare", "a row is compared by its field: use project.id, not project")

    def __int__(self) -> int:
        raise TraceError("plan-convert", "int() of a plan value is read once at startup")

    def __float__(self) -> float:
        raise TraceError("plan-convert", "float() of a plan value is read once at startup")

    def __index__(self) -> int:
        raise TraceError("plan-convert", "a plan value cannot index a list at startup")

    def __str__(self) -> str:
        raise TraceError("plan-format", "a plan value in text is read once at startup")

    def __format__(self, spec: str) -> str:
        raise TraceError("plan-format", "a plan value in an f-string is read once at startup")


class Stand(_Guards):
    """A plan value: an argument, a field of a row, or a result of arithmetic."""

    __slots__ = ("_v",)

    def __init__(self, value: Value) -> None:
        self._v = value

    def __repr__(self) -> str:
        return "<plan value>"

    # Defining __eq__ would drop the hash; keep the refusal.
    __hash__ = _Guards.__hash__

    def __eq__(self, other: object) -> Any:  # type: ignore[override]
        if isinstance(other, Column):
            return Compare(other, "equal", self)
        return Holds(self, "equal", other)

    def __ne__(self, other: object) -> Any:  # type: ignore[override]
        if isinstance(other, Column):
            return Compare(other, "not_equal", self)
        return Holds(self, "not_equal", other)

    def __lt__(self, other: object) -> Any:
        return self._order(other, "less", "greater")

    def __le__(self, other: object) -> Any:
        return self._order(other, "less_equal", "greater_equal")

    def __gt__(self, other: object) -> Any:
        return self._order(other, "greater", "less")

    def __ge__(self, other: object) -> Any:
        return self._order(other, "greater_equal", "less_equal")

    def _order(self, other: object, sign: str, flipped: str) -> Any:
        if isinstance(other, Column):
            return Compare(other, flipped, self)
        return Holds(self, sign, other)

    def __add__(self, other: object) -> "Stand":
        return Stand(Math("add", self._v, plain(other)))

    def __radd__(self, other: object) -> "Stand":
        return Stand(Math("add", plain(other), self._v))

    def __sub__(self, other: object) -> "Stand":
        return Stand(Math("sub", self._v, plain(other)))

    def __rsub__(self, other: object) -> "Stand":
        return Stand(Math("sub", plain(other), self._v))

    def __mul__(self, other: object) -> "Stand":
        return Stand(Math("mul", self._v, plain(other)))

    def __rmul__(self, other: object) -> "Stand":
        return Stand(Math("mul", plain(other), self._v))


class ListStand(Stand):
    """A list argument. A comprehension over it inside `add(...)` gets one item
    stand-in and marks the list in the recorder; `add` takes the mark. Any other
    loop is refused by the source check before this is reached."""

    __slots__ = ("_item",)

    def __init__(self, value: Value, item: object) -> None:
        super().__init__(value)
        self._item = item

    def __iter__(self) -> Iterator[Any]:
        recorder = current("add")
        if not isinstance(self._v, Arg):
            raise TraceError("plan-loop", "only a list argument can be looped over in add([...])")
        if recorder.iterated is not None:
            raise TraceError("plan-loop", "only one list can be looped over in one add([...])")
        recorder.iterated = self._v
        return iter((self._item,))


class RecordStand(_Guards):
    """A dataclass argument, or a dataclass item of a list. Its fields are stand-ins."""

    __slots__ = ("_cls", "_at", "_prefix")

    def __init__(self, cls: type, at: Callable[[tuple[int, ...]], Value], prefix: tuple[int, ...]) -> None:
        self._cls = cls
        self._at = at
        self._prefix = prefix

    def __getattr__(self, name: str) -> Any:
        cls = object.__getattribute__(self, "_cls")
        names = [field.name for field in dataclasses.fields(cls)]
        if name not in names:
            raise AttributeError(f"{cls.__name__} has no field {name}")
        index = names.index(name)
        prefix = object.__getattribute__(self, "_prefix") + (index,)
        return make_stand(_hints(cls)[name], object.__getattribute__(self, "_at"), prefix)


class RowStand(_Guards):
    """The row that a word gave: its fields are plan values of that row."""

    __slots__ = ("_step", "_model", "_into")

    def __init__(self, step: int, model: type, into: type | None = None) -> None:
        self._step = step
        self._model = model
        self._into = into

    def __getattr__(self, name: str) -> Stand:
        model = object.__getattribute__(self, "_model")
        if name not in [field.name for field in dataclasses.fields(model)]:
            raise AttributeError(f"{model.__name__} has no field {name}")
        return Stand(Row(object.__getattribute__(self, "_step"), model, name))


class RowsRef(_Guards):
    """The list that `find` or `page` gave, as the answer of the function."""

    __slots__ = ("_step", "_model", "_into")

    def __init__(self, step: int, model: type, into: Any = None) -> None:
        self._step = step
        self._model = model
        # `find(into=View)`: the view; `page(into=TaskPage)`: an `into.PageInto`.
        self._into = into


class PageRef(RowsRef):
    """The page that `page` gave: items and the next cursor."""

    __slots__ = ()


class GroupRef(_Guards):
    """The groups that `group` gave, as the result class."""

    __slots__ = ("_step", "_cls", "_names")

    def __init__(self, step: int, cls: type, names: tuple[str, ...]) -> None:
        self._step = step
        self._cls = cls
        self._names = names


class ViewStand(_Guards):
    """What `load` gave: the answer of the function, made of its parts."""

    __slots__ = ("_cls", "_parts")

    def __init__(self, cls: type, parts: tuple[tuple[str, Any], ...]) -> None:
        self._cls = cls
        self._parts = parts


class SelfStand(_Guards):
    """`self` while an `@db` function is traced. Only the `@db` methods of the same
    class can be called; each call is traced inline into the same plan."""

    __slots__ = ("_names", "_call")

    def __init__(self, names: frozenset[str], call: Callable[..., Any]) -> None:
        self._names = names
        self._call = call

    def __getattr__(self, name: str) -> Any:
        if name in object.__getattribute__(self, "_names"):
            call = object.__getattribute__(self, "_call")
            return lambda *args, **kwargs: call(name, args, kwargs)
        raise TraceError(
            "plan-self",
            f"self.{name} is read once at startup. Pass it as an argument, or use a module constant.",
        )


@functools.cache
def _hints(cls: type) -> dict[str, Any]:
    return typing.get_type_hints(cls, include_extras=True)


def unwrap(hint: Any) -> Any:
    """The type under `Annotated`, `type X = ...` and `| None`."""
    while True:
        if isinstance(hint, typing.TypeAliasType):
            hint = hint.__value__
        elif typing.get_origin(hint) is typing.Annotated:
            hint = typing.get_args(hint)[0]
        elif typing.get_origin(hint) in (Union, types.UnionType):
            members = [member for member in typing.get_args(hint) if member is not type(None)]
            if len(members) != 1:
                return hint
            hint = members[0]
        else:
            return hint


def make_stand(hint: Any, at: Callable[[tuple[int, ...]], Value], prefix: tuple[int, ...]) -> Any:
    """The stand-in for a value of type `hint`, whose plan value is `at(prefix)`."""
    hint = unwrap(hint)
    if isinstance(hint, type) and dataclasses.is_dataclass(hint):
        return RecordStand(hint, at, prefix)
    if typing.get_origin(hint) in (list, set, frozenset) or hint in (list, set, frozenset):
        args = typing.get_args(hint)
        element = args[0] if args else object
        return ListStand(at(prefix), make_stand(element, lambda rest: Item(rest), ()))
    return Stand(at(prefix))


def plain(value: object) -> Value:
    """The plan value of something a word got: a stand-in, a constant, now()."""
    if isinstance(value, Stand):
        return value._v
    if isinstance(value, _Guards):
        raise TypeError(
            f"{type(value).__name__} is not a value. Use a field of it, such as project.id, or a word."
        )
    if isinstance(value, Made):
        if value.by == "now":
            return Now()
        raise TypeError(f"{value.by}() is a default of a model field, not a value of a plan")
    if isinstance(value, Column):
        raise TypeError(f"{value!r} is a column. Use it in where=[...], not as a value")
    if isinstance(value, Condition | Arith):
        raise TypeError("a condition or a change is not a value. Use it in where=[...] or check(...)")
    if value is None or isinstance(value, (*_SCALARS, datetime.datetime)):
        return Const(value)
    if isinstance(value, list | tuple) and all(isinstance(item, _SCALARS) or item is None for item in value):
        return Const(tuple(value))
    raise TypeError(f"{type(value).__name__} cannot be used in a plan. Use a number, text, date, bool or None")
