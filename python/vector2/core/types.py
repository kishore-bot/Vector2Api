"""Turns type hints into shapes that Rust compiles into validators."""

import dataclasses
import enum
import inspect
import math
import types
import typing
from dataclasses import dataclass
from datetime import date, datetime
from decimal import Decimal
from typing import Annotated, Any, Literal
from uuid import UUID

from vector2.core.errors import StartupError
from vector2.config.secret import Secret
from vector2.core.unit import MaxLen, MinLen, Pattern, Range, Schemes, _EmailText

INT64 = Range(-(2**63), 2**63 - 1)
FLOAT = Range(-math.inf, math.inf)
# Limits that apply when a type names none.
# A str without MaxLen holds at most this many characters.
MAX_TEXT = 4096
# The longest MaxLen a str may have, in characters: 4 bytes each is 1 MiB.
MAX_TEXT_CHARS = 262144
MAX_TEXT_BYTES = 1 << 20
MAX_ITEMS = 1000
# A str with a format and no MaxLen.
MAX_EMAIL, MAX_URL = 254, 2048

# Kinds written as text in JSON, and what turns the text into an object.
_FROM_TEXT: dict[type, tuple[str, Any]] = {
    date: ("date", date.fromisoformat),
    datetime: ("datetime", datetime.fromisoformat),
    UUID: ("uuid", UUID),
    Decimal: ("decimal", Decimal),
}
_SUPPORTED = (
    "int, float, str, Secret, bool, date, datetime, UUID, Decimal, an Enum, a Literal, "
    "a dataclass, a list of these, one of them with `| None`, or a union of them"
)
# The kind of JSON value that each shape reads. A union may have one member of each kind.
_JSON_KIND = {
    "bool": "bool", "int": "number", "float": "number", "str": "text", "secret": "text",
    "date": "text", "datetime": "text", "uuid": "text", "decimal": "text", "list": "list",
    "object": "object",
}


@dataclass(frozen=True, slots=True)
class Shape:
    """Read by the Rust side."""

    kind: str
    min: Any = None
    max: Any = None
    nullable: bool = False
    # Turns the checked value into the Python object. A dict for a choice.
    build: Any = None
    item: "Shape | None" = None
    fields: "tuple[FieldShape, ...]" = ()
    # The members of a union, each for its own kind of JSON value.
    members: "tuple[Shape, ...]" = ()
    # What a str must look like: "email" or "url" with its schemes, and a regex.
    format: str = ""
    schemes: tuple[str, ...] = ()
    pattern: str = ""

    @property
    def is_body(self) -> bool:
        return self.kind in ("object", "list")


@dataclass(frozen=True, slots=True)
class FieldShape:
    name: str
    shape: Shape
    required: bool


def hints(target: Any, where: str) -> dict[str, Any]:
    try:
        return typing.get_type_hints(target, include_extras=True)
    except NameError as e:
        raise StartupError(f"{where}: cannot resolve a type ({e})") from e


def type_name(value: Any) -> str:
    return value.__name__ if isinstance(value, type) else str(value)


def shape_of(hint: Any, here: str, inside: tuple[type, ...] = ()) -> Shape:
    """The shape of a type hint. `inside` holds the dataclasses around it."""
    rules: list[Any] = []
    nullable = False
    union: list[Any] = []
    while True:
        if isinstance(hint, typing.TypeAliasType):
            hint = hint.__value__
        elif typing.get_origin(hint) is Annotated:
            hint, *found = typing.get_args(hint)
            rules += found
        elif isinstance(hint, types.UnionType) or typing.get_origin(hint) is typing.Union:
            members = [m for m in typing.get_args(hint) if m is not types.NoneType]
            nullable = nullable or len(members) != len(typing.get_args(hint))
            if len(members) != 1:
                union = members
                break
            hint = members[0]
        else:
            break
    if union:
        used = _Rules(rules, here)
        used.refuse_unused(hint)
        return dataclasses.replace(_union(union, here, inside), nullable=nullable)
    used = _Rules(rules, here)
    shape = _base(hint, here, used, inside)
    used.refuse_unused(hint)
    return dataclasses.replace(shape, nullable=nullable)


def _union(hints_: list[Any], here: str, inside: tuple[type, ...]) -> Shape:
    """A union reads each JSON kind with one member. Two members of one kind are refused,
    because a JSON value could be either of them."""
    members: list[tuple[str, Shape]] = []
    for hint in hints_:
        shape = shape_of(hint, f"{here}, in the union", inside)
        if shape.nullable:
            raise StartupError(f"{here}: write `| None` once, at the end of the union, and not in a member")
        if shape.kind == "union":
            members += [(type_name(hint), member) for member in shape.members]
        else:
            members.append((type_name(hint), shape))
    taken: dict[str, str] = {}
    for name, shape in members:
        kind = _json_kind(shape)
        if kind in taken:
            raise StartupError(f"{here}: {taken[kind]} and {name} both take JSON {kind} values, so a "
                               f"value cannot tell them apart. {_pick(kind, taken[kind], name)}")
        taken[kind] = name
    return Shape("union", members=tuple(shape for _, shape in members))


def _json_kind(shape: Shape) -> str:
    if shape.kind == "choice":
        return "number" if all(type(value) is int for value in shape.build) else "text"
    return _JSON_KIND[shape.kind]


def _pick(kind: str, first: str, second: str) -> str:
    names = {first, second}
    if kind == "number" and "float" in names:
        return "Write float alone: it takes whole numbers too."
    if kind == "text" and "str" in names:
        return "Write str alone and turn the text into the other type in your code."
    return "Write one of them alone."


def accepts(shape: Shape, value: Any) -> bool:
    """Whether a default written in Python keeps the rules of its own type."""
    if value is None:
        return shape.nullable
    match shape.kind:
        case "bool":
            return type(value) is bool
        case "int":
            return type(value) is int and shape.min <= value <= shape.max
        case "float":
            return type(value) in (int, float) and shape.min <= value <= shape.max
        case "union":
            return any(accepts(member, value) for member in shape.members)
        case "str":
            return (type(value) is str and shape.min <= len(value) <= shape.max and len(value.encode()) <= MAX_TEXT_BYTES
                    and (not (shape.format or shape.pattern) or _fits(shape, value)))
        case "choice":
            return any(type(c) is type(value) and c == value for c in shape.build.values())
        case "datetime":
            return type(value) is datetime and value.tzinfo is not None
        case kind:
            return any(type(value) is t for t, (name, _) in _FROM_TEXT.items() if name == kind)


def _fits(shape: Shape, value: str) -> bool:
    from vector2 import _native

    return _native.text_fits(shape.format, list(shape.schemes), shape.pattern, value)


class _Rules:
    """The rules of one `Annotated`. Each must fit the type it stands on."""

    def __init__(self, rules: list[Any], here: str):
        self._rules = [r for r in rules if isinstance(r, Range | MinLen | MaxLen | Pattern | Schemes | _EmailText)]
        self._here = here

    def _take(self, kind: type) -> Any:
        found = [r for r in self._rules if type(r) is kind]
        if len(found) > 1:
            raise StartupError(f"{self._here} has more than one {kind.__name__}")
        self._rules = [r for r in self._rules if type(r) is not kind]
        return found[0] if found else None

    def range(self, limit: Range) -> tuple[Any, Any]:
        rule = self._take(Range) or Range()
        low = limit.min if rule.min is None else rule.min
        high = limit.max if rule.max is None else rule.max
        return self._check(low, high, limit.min, limit.max)

    def length(self, longest: int) -> tuple[int, int]:
        low, high = self._take(MinLen), self._take(MaxLen)
        low = low.min if low else 0
        # An explicit minimum may be above the usual limit.
        high = high.max if high else max(low, longest)
        return self._check(low, high, 0, INT64.max)

    def _check(self, low: Any, high: Any, lowest: Any, highest: Any) -> tuple[Any, Any]:
        if not lowest <= low <= high <= highest:
            raise StartupError(f"{self._here}: no value can be between {low} and {high}")
        return low, high

    def text(self) -> tuple[str, tuple[str, ...], str]:
        """The format, its schemes and the pattern."""
        email, url, pattern = self._take(_EmailText), self._take(Schemes), self._take(Pattern)
        if email and url:
            raise StartupError(f"{self._here}: a str is an e-mail address or a URL, not both")
        if pattern and not pattern.regex:
            raise StartupError(f"{self._here}: Pattern needs a regular expression")
        if url and not url.names:
            raise StartupError(f'{self._here}: Schemes needs a scheme, such as Schemes("https")')
        kind = "email" if email else "url" if url else ""
        return kind, url.names if url else (), pattern.regex if pattern else ""

    def refuse_unused(self, hint: Any) -> None:
        if self._rules:
            raise StartupError(
                f"{self._here}: {type(self._rules[0]).__name__} does not apply to {type_name(hint)}"
            )


def _text(kind: str, rules: _Rules, here: str, build: Any = None) -> Shape:
    """A `str` or `Secret`. A pattern is compiled here, so a bad one stops the start."""
    form, schemes, pattern = rules.text()
    longest = {"email": MAX_EMAIL, "url": MAX_URL}.get(form, MAX_TEXT)
    low, high = rules.length(longest)
    if high > MAX_TEXT_CHARS:
        raise StartupError(f"{here}: MaxLen is at most {MAX_TEXT_CHARS} characters, which is 1 MiB of UTF-8")
    shape = Shape(kind, low, high, build=build, format=form, schemes=schemes, pattern=pattern)
    if form or pattern:
        try:
            _fits(shape, "")
        except ValueError as e:
            raise StartupError(f"{here}: {e}") from None
    return shape


def _base(hint: Any, here: str, rules: _Rules, inside: tuple[type, ...]) -> Shape:
    if hint is bool:
        return Shape("bool")
    if hint is int:
        return Shape("int", *rules.range(INT64))
    if hint is float:
        return Shape("float", *map(float, rules.range(FLOAT)))
    if hint is str:
        return _text("str", rules, here)
    if hint is Secret:
        return _text("secret", rules, here, Secret)
    if hint in _FROM_TEXT:
        kind, build = _FROM_TEXT[hint]
        return Shape(kind, build=build)
    if typing.get_origin(hint) is Literal:
        return _choice({value: value for value in typing.get_args(hint)}, hint, here)
    if isinstance(hint, type) and issubclass(hint, enum.Enum):
        return _choice({member.value: member for member in hint}, hint, here)
    if typing.get_origin(hint) is list:
        low, high = rules.length(MAX_ITEMS)
        (item,) = typing.get_args(hint)
        return Shape("list", low, high, item=shape_of(item, f"{here}, in the list", inside))
    if isinstance(hint, type) and dataclasses.is_dataclass(hint):
        return Shape("object", build=hint, fields=_fields(hint, here, inside))
    origin = typing.get_origin(hint)
    if isinstance(origin, type) and dataclasses.is_dataclass(origin):
        # A generic dataclass such as Page[Order].
        bound = dict(zip(origin.__type_params__, typing.get_args(hint), strict=True))
        return Shape("object", build=origin, fields=_fields(origin, here, inside, bound))
    raise _unsupported(hint, here)


def _choice(members: dict[Any, Any], hint: Any, here: str) -> Shape:
    kinds = {type(value) for value in members}
    if kinds not in ({str}, {int}):
        raise StartupError(
            f"{here}: the values of {type_name(hint)} must be all str or all int, and not empty"
        )
    if kinds == {int} and not all(INT64.min <= value <= INT64.max for value in members):
        raise StartupError(f"{here}: a value of {type_name(hint)} does not fit in 64 bits")
    return Shape("choice", build=members)


def _bound(hint: Any, bound: dict[Any, Any]) -> Any:
    """The hint with the type parameters of its class filled in."""
    if hint in bound:
        return bound[hint]
    if parameters := getattr(hint, "__parameters__", ()):
        return hint[tuple(bound.get(parameter, parameter) for parameter in parameters)]
    return hint


def _fields(cls: type, here: str, inside: tuple[type, ...], bound: dict | None = None) -> tuple[FieldShape, ...]:
    if cls in inside:
        raise StartupError(f"{here}: {cls.__name__} contains itself, which is not supported yet")
    types_ = hints(cls, cls.__name__)
    fields = [f for f in dataclasses.fields(cls) if f.init]
    # The constructor must work with exactly these fields.
    parameters = inspect.signature(cls).parameters.values()
    names = {f.name for f in fields}
    for parameter in parameters:
        if parameter.name not in names and parameter.default is parameter.empty:
            raise StartupError(
                f"{here}: {cls.__name__} cannot be built, because {parameter.name!r} is not a field"
            )
    if missing := names - {p.name for p in parameters}:
        raise StartupError(f"{here}: {cls.__name__}(...) does not take {sorted(missing)[0]!r}")
    return tuple(
        FieldShape(
            name=f.name,
            shape=shape_of(_bound(types_[f.name], bound or {}), f"{cls.__name__}.{f.name}", (*inside, cls)),
            required=f.default is dataclasses.MISSING and f.default_factory is dataclasses.MISSING,
        )
        for f in fields
    )


def _unsupported(hint: Any, here: str) -> StartupError:
    return StartupError(f"{here}: {type_name(hint)} is not supported yet. Use {_SUPPORTED}.")
