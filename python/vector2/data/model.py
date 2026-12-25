"""Tables as classes.

    class Order(Model):
        id: int = key()
        customer_id: Annotated[int, Ref(Customer)]
        product: Annotated[str, MaxLen(80), Index()]
        state: Literal["open", "done"] = "open"
        created: datetime = now()

A model is a frozen dataclass with keyword arguments. What the database fills
in stands as a default, rules stand in `Annotated`.
"""

import dataclasses
import re
import sys
import typing
import zlib
from dataclasses import dataclass
from datetime import datetime
from functools import cached_property
from typing import Annotated, Any, Literal, Self, dataclass_transform

from vector2 import _native
from vector2.core.errors import StartupError
from vector2.data.select import Column
from vector2.core.types import FieldShape, Shape, hints, shape_of
from vector2.core.unit import MaxLen, MinLen, Range

# PostgreSQL cuts longer names without an error.
_LONGEST_NAME = 63
_SQL_TYPES = {
    "bool": "boolean",
    "int": "bigint",
    "float": "double precision",
    "str": "text",
    "date": "date",
    "datetime": "timestamptz",
    "uuid": "uuid",
    "decimal": "numeric",
    "list": "jsonb",
    "object": "jsonb",
}


@dataclass(frozen=True, slots=True)
class _Made:
    """A default that is not known before the row is stored."""

    by: Literal["key", "now", "version"]


@dataclass(frozen=True, slots=True)
class SoftDelete:
    """Marks the field that holds the time of a soft delete. Use `Deleted`."""


type Deleted = Annotated[datetime | None, SoftDelete()]
"""A soft-delete field: `deleted_at: Deleted = None`. `db.delete` sets it instead
of removing the row, and reads skip the rows where it is set. See
vector2.data.soft for `with_deleted()` and `restore()`."""


def key() -> Any:
    """The primary key. The database counts an `int`, a `UUID` is made from the
    time (version 7), and a `str` must be given."""
    return _Made("key")


def now() -> Any:
    """The time at which the row was stored."""
    return _Made("now")


def version() -> Any:
    """Counts the changes of a row: `version: int = version()`. Then
    `db.update` and `db.delete` raise `Conflict` when somebody else changed
    the row since it was read, instead of overwriting that change."""
    return _Made("version")


@dataclass(frozen=True, slots=True)
class Ref:
    """The key of another model: `Annotated[int, Ref(Customer)]`. The database
    refuses one that does not exist. Use the name of the class as text when it
    comes later in the file.

    `on_delete` says what happens when the other row goes: `restrict` refuses
    that, `cascade` deletes this one too, `set_null` empties this column.
    """

    model: "type[Model] | str"
    on_delete: Literal["restrict", "cascade", "set_null"] = "restrict"


@dataclass(frozen=True, slots=True, kw_only=True)
class Unique:
    """Require distinct values within each tenant on a tenant model.

    `across_tenants=True` requires distinct values across the whole table.
    A duplicate error can then reveal whether another tenant used a value.
    For a group of columns use `unique=[("customer_id", "product")]`.
    """

    across_tenants: bool = False


@dataclass(frozen=True, slots=True)
class Searchable:
    """Makes a text findable by its words: `note: Annotated[str, Searchable()]`,
    then `Select(Order).where(Order.note.search("red bike"))`."""


@dataclass(frozen=True, slots=True)
class Encrypted:
    """Stores a text encrypted: `number: Annotated[str, Encrypted()]`. It cannot be
    searched, sorted or unique. See `vector2.data.crypt`."""


@dataclass(frozen=True, slots=True)
class Index:
    """Makes searching and sorting by this column fast. For several columns
    together use `class Order(Model, index=[("state", "created")])`."""


@dataclass_transform(
    frozen_default=True, kw_only_default=True, eq_default=True, field_specifiers=(key, now)
)
class Model:
    """Base of every table. The table of `OrderItem` is `order_items`, or what
    `class OrderItem(Model, table="...")` says."""

    def __init_subclass__(
        cls,
        *,
        table: str | None = None,
        tenant: bool | str = False,
        unique: typing.Iterable[tuple[str, ...]] = (),
        index: typing.Iterable[tuple[str, ...]] = (),
    ) -> None:
        super().__init_subclass__()
        if cls.__mro__[1] is not Model:
            raise StartupError(f"{cls.__name__} must come directly from Model, without other bases")
        made = {name: value.by for name, value in vars(cls).items() if isinstance(value, _Made)}
        tenant_name = None
        if tenant is not False:
            tenant_name = "tenant_id" if tenant is True else tenant
            if not isinstance(tenant_name, str) or not tenant_name:
                raise StartupError(f"{cls.__name__}: use tenant=True or name the tenant column")
            if tenant_name in vars(cls):
                raise StartupError(f"{cls.__name__}.{tenant_name}: the server supplies the tenant")
            setattr(cls, tenant_name, None)
        for name in made:
            setattr(cls, name, None)
        dataclass(frozen=True, kw_only=True)(cls)
        meta = Meta(cls, table or _plural(cls.__name__), made, unique, index, tenant_name)
        if tenant_name:
            field = next((f for f in dataclasses.fields(cls) if f.name == tenant_name), None)
            if field is None:
                raise StartupError(f"{cls.__name__} needs a tenant column {tenant_name}: str")
            column = meta.columns[tenant_name]
            shape = next(f.shape for f in meta._read[0] if f.name == tenant_name)
            if column.nullable or shape.kind != "str" or column.ref:
                raise StartupError(f"{cls.__name__}.{tenant_name} must be a non-null str")
            from vector2.data.tenant import register
            register(meta)
        cls.__vector_model__ = meta
        for field in dataclasses.fields(cls):
            # Objects do not see this, because their own values come first.
            setattr(cls, field.name, Column(cls, field.name))

    @classmethod
    def of(cls, source: object, **more: Any) -> Self:
        """Makes one from another dataclass, such as a request body. Every field
        of it must exist here too. `more` wins."""
        if not dataclasses.is_dataclass(source) or isinstance(source, type):
            raise TypeError(f"{cls.__name__}.of needs an object of a dataclass")
        values = {field.name: getattr(source, field.name) for field in dataclasses.fields(source)}
        return cls(**(values | more))


@dataclass(frozen=True, slots=True)
class ColumnMeta:
    name: str
    sql_type: str
    nullable: bool
    made: Literal["key", "now", "version"] | None
    # What the database checks, as SQL.
    checks: tuple[str, ...]
    unique: Unique | None
    index: bool
    ref: Ref | None
    soft: bool = False
    # The same limits as `checks`, as Python values: ("min", 0), ("max_chars", 10),
    # ("choice", ("a", "b")). The ports that check in Python read these.
    limits: tuple[tuple[str, Any], ...] = ()
    searchable: bool = False
    encrypted: bool = False

    @property
    def is_json(self) -> bool:
        return self.sql_type == "jsonb"


class Meta:
    """What the engine knows about a model. Types are read at the first use,
    when all classes of the file exist."""

    def __init__(
        self,
        cls: type[Model],
        table: str,
        made: dict[str, Any],
        unique: typing.Iterable[tuple[str, ...]],
        index: typing.Iterable[tuple[str, ...]],
        tenant_name: str | None,
    ):
        self.cls = cls
        self.tenant_name = tenant_name
        self.table = _checked_name(table, f"the table of {cls.__name__}")
        self._made = made
        self.unique = _groups(unique, cls, "unique")
        self.index = _groups(index, cls, "index")

    @cached_property
    def _read(self) -> tuple[list[FieldShape], dict[str, ColumnMeta]]:
        cls = self.cls
        found = hints(cls, cls.__name__)
        shapes, columns = [], {}
        for field in dataclasses.fields(cls):
            here = f"{cls.__name__}.{field.name}"
            shape = shape_of(found[field.name], here)
            rules = _rules(found[field.name])
            shapes.append(FieldShape(field.name, shape, True))
            columns[field.name] = _column(field.name, shape, rules, self._made.get(field.name), here)
        for group in (*self.unique, *self.index):
            for name in group:
                if name not in columns:
                    raise StartupError(f"{cls.__name__} has no field {name!r} for unique= or index=")
        _check_encrypted(cls, self.tenant_name, columns)
        return shapes, columns

    @property
    def columns(self) -> dict[str, ColumnMeta]:
        return self._read[1]

    @cached_property
    def unique_keys(self) -> dict[tuple[str, ...], tuple[str, ...]]:
        """Database key columns mapped to the columns declared by the model."""
        keys = {}
        declared = [((c.name,), c.unique) for c in self.columns.values() if c.unique]
        for columns, rule in [*declared, *((group, None) for group in self.unique)]:
            fields = columns
            if self.tenant_name and (rule is None or not rule.across_tenants):
                fields = (self.tenant_name, *(name for name in columns if name != self.tenant_name))
            keys.setdefault(fields, columns)
        return keys

    @cached_property
    def key(self) -> ColumnMeta:
        keys = [column for column in self.columns.values() if column.made == "key"]
        if len(keys) != 1:
            raise StartupError(f"{self.cls.__name__} needs exactly one key, such as `id: int = key()`")
        return keys[0]

    @cached_property
    def encrypted(self) -> tuple[str, ...]:
        """The fields that are stored encrypted."""
        return tuple(column.name for column in self.columns.values() if column.encrypted)

    @cached_property
    def soft_name(self) -> str | None:
        """The `Deleted` field, if the model has one. Reads skip rows where it is set."""
        found = [column.name for column in self.columns.values() if column.soft]
        if len(found) > 1:
            raise StartupError(f"{self.cls.__name__} has more than one Deleted field")
        return found[0] if found else None

    @cached_property
    def version_name(self) -> str | None:
        """The field of `version()`, if there is one."""
        found = [column.name for column in self.columns.values() if column.made == "version"]
        if len(found) > 1:
            raise StartupError(f"{self.cls.__name__} has more than one version()")
        return found[0] if found else None

    @cached_property
    def reader(self) -> _native.Reader:
        return _native.Reader(self.cls, self._read[0], True)

    @cached_property
    def names(self) -> str:
        """All columns, in the order of the reader."""
        return ", ".join(map(quoted, self.columns))

    def target(self, column: ColumnMeta) -> "Meta":
        """The model that a `Ref` points to."""
        assert column.ref
        found = column.ref.model
        if found == self.cls.__name__:
            found = self.cls
        elif isinstance(found, str):
            found = getattr(sys.modules[self.cls.__module__], found, None)
        here = f"{self.cls.__name__}.{column.name}"
        if not isinstance(found, type) or not issubclass(found, Model) or found is Model:
            raise StartupError(f"{here}: {column.ref.model!r} is not a model")
        other = meta_of(found)
        from vector2.data.tenant import check_mapping
        check_mapping(other)
        if other.tenant_name and not self.tenant_name:
            raise StartupError(f"{here}: a global model cannot reference a tenant model")
        if self.tenant_name and not other.tenant_name and column.ref.on_delete != "restrict":
            raise StartupError(f"{here}: a reference to a global model needs on_delete='restrict'")
        if other.key.sql_type != column.sql_type:
            raise StartupError(
                f"{here} is {column.sql_type}, but the key of {found.__name__} is {other.key.sql_type}"
            )
        return other


def meta_of(model: object) -> Meta:
    found = vars(model).get("__vector_model__") if isinstance(model, type) else None
    if found is None:
        raise TypeError(f"{model!r} is not a model. Use a class that comes from Model")
    return found


def quoted(name: str) -> str:
    """A name in SQL. Always in quotes, because `order` and `user` are words of
    the language."""
    return f'"{name}"'


def constraint(table: str, columns: typing.Iterable[str], kind: str) -> str:
    """`orders_customer_id_fkey`. Too long ones end with a checksum, so two of
    them stay different."""
    name = "_".join((table, *columns, kind))
    if len(name) <= _LONGEST_NAME:
        return name
    return f"{name[: _LONGEST_NAME - 9]}_{zlib.crc32(name.encode()):08x}"


def _checked_name(name: str, what: str) -> str:
    if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name) or len(name) > _LONGEST_NAME:
        raise StartupError(
            f"{what} cannot be called {name!r}. Use up to {_LONGEST_NAME} letters, digits and _"
        )
    return name


def _groups(groups: typing.Iterable, cls: type, word: str) -> tuple[tuple[str, ...], ...]:
    found = tuple(groups)
    if any(isinstance(group, str) or not group for group in found):
        raise StartupError(f'{cls.__name__}: write {word}=[("one", "two")], a list of tuples')
    return tuple(map(tuple, found))


def _plural(name: str) -> str:
    words = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", name).lower()
    if re.search(r"[^aeiou]y$", words):
        return words[:-1] + "ies"
    return words + ("es" if re.search(r"(s|x|z|ch|sh)$", words) else "s")


def _rules(hint: Any) -> list[Any]:
    """Everything that stands in an `Annotated`, also around and inside `| None`."""
    if isinstance(hint, typing.TypeAliasType):
        return _rules(hint.__value__)
    if typing.get_origin(hint) is Annotated:
        inner, *found = typing.get_args(hint)
        return [*_rules(inner), *found]
    if type(None) in typing.get_args(hint):
        return [rule for member in typing.get_args(hint) for rule in _rules(member)]
    return []


def _check_encrypted(cls: type, tenant_name: str | None, columns: dict[str, ColumnMeta]) -> None:
    """A sealed value is bound to its row, so the key must be known before the insert."""
    found = [column.name for column in columns.values() if column.encrypted]
    if not found:
        return
    if tenant_name in found:
        raise StartupError(f"{cls.__name__}.{tenant_name}: the tenant cannot be Encrypted()")
    if any(column.made == "key" and column.sql_type == "bigint" for column in columns.values()):
        raise StartupError(f"{cls.__name__}: a model with Encrypted() fields needs a UUID or str key, not an int")


def column_type(shape: Shape) -> str:
    """The SQL type that holds a value of this shape."""
    if shape.kind == "choice":
        return "bigint" if all(type(value) is int for value in shape.build) else "text"
    if shape.kind not in _SQL_TYPES:
        raise TypeError(f"a {shape.kind} cannot be read from a column")
    return _SQL_TYPES[shape.kind]


def _column(name: str, shape: Shape, rules: list[Any], made: Any, here: str) -> ColumnMeta:
    _checked_name(name, here)
    if shape.kind == "secret":
        raise StartupError(f"{here}: a Secret cannot be stored yet")
    if shape.kind == "union":
        raise StartupError(f"{here}: a union cannot be a column. Write the one type that the column holds")
    sql_type = column_type(shape)
    if made == "key" and (shape.nullable or shape.kind not in ("int", "uuid", "str")):
        raise StartupError(f"{here}: a key is an int, a UUID or a str")
    if made == "now" and (shape.nullable or shape.kind != "datetime"):
        raise StartupError(f"{here}: now() suits a datetime")
    if made == "version" and (shape.nullable or shape.kind != "int"):
        raise StartupError(f"{here}: version() suits an int")
    for rule in rules:
        if rule in (Ref, Unique, Index, Searchable, Encrypted):
            raise StartupError(f"{here}: write {rule.__name__}(...) with brackets")
    refs = [rule for rule in rules if isinstance(rule, Ref)]
    if len(refs) > 1:
        raise StartupError(f"{here} has more than one Ref")
    if refs and refs[0].on_delete == "set_null" and not shape.nullable:
        raise StartupError(f"{here}: on_delete='set_null' needs a type with `| None`")
    unique = [rule for rule in rules if isinstance(rule, Unique)]
    if any(type(rule.across_tenants) is not bool for rule in unique):
        raise StartupError(f"{here}: Unique(across_tenants=...) needs True or False")
    soft = any(isinstance(rule, SoftDelete) for rule in rules)
    if soft and (shape.kind != "datetime" or not shape.nullable or made is not None):
        raise StartupError(f"{here}: Deleted is a datetime with `| None`, and nothing else")
    searchable = any(isinstance(rule, Searchable) for rule in rules)
    if searchable and (shape.kind != "str" or made is not None):
        raise StartupError(f"{here}: Searchable() suits a str that is not the key")
    encrypted = any(isinstance(rule, Encrypted) for rule in rules)
    if encrypted and (shape.kind != "str" or made is not None or refs or unique or searchable
                      or any(isinstance(rule, Index) for rule in rules)):
        raise StartupError(f"{here}: Encrypted() suits a plain str: no key, Ref, Unique, Index or Searchable")
    return ColumnMeta(
        encrypted=encrypted,
        searchable=searchable,
        soft=soft,
        name=name,
        sql_type=sql_type,
        nullable=shape.nullable,
        made=made,
        checks=() if encrypted else tuple(_checks(quoted(name), shape, rules)),
        limits=_limits(shape, rules),
        unique=max(unique, key=lambda rule: rule.across_tenants, default=None),
        index=bool(refs) or any(isinstance(rule, Index) for rule in rules),
        ref=refs[0] if refs else None,
    )


def _checks(column: str, shape: Shape, rules: list[Any]) -> typing.Iterator[str]:
    """Only the limits that somebody wrote down."""
    if shape.kind == "choice":
        yield f"{column} IN ({', '.join(map(_literal, shape.build))})"
    if shape.kind not in ("int", "float", "str"):
        return  # JSON is checked when it is written
    size = f"char_length({column})" if shape.kind == "str" else column
    for rule in rules:
        if isinstance(rule, Range | MinLen) and rule.min is not None:
            yield f"{size} >= {_literal(rule.min)}"
        if isinstance(rule, Range | MaxLen) and rule.max is not None:
            yield f"{size} <= {_literal(rule.max)}"


def _limits(shape: Shape, rules: list[Any]) -> tuple[tuple[str, Any], ...]:
    """What `_checks` says, as Python values. Strings count characters, as char_length does."""
    if shape.kind == "choice":
        return (("choice", tuple(shape.build)),)
    if shape.kind not in ("int", "float", "str"):
        return ()
    text = shape.kind == "str"
    found: list[tuple[str, Any]] = []
    for rule in rules:
        if isinstance(rule, Range | MinLen) and rule.min is not None:
            found.append(("min_chars" if text else "min", rule.min))
        if isinstance(rule, Range | MaxLen) and rule.max is not None:
            found.append(("max_chars" if text else "max", rule.max))
    return tuple(found)


def _literal(value: object) -> str:
    """A value that a programmer wrote into a type, never one from outside."""
    if isinstance(value, str):
        if "\0" in value:
            raise StartupError(f"{value!r} cannot be stored in PostgreSQL")
        return "'" + value.replace("'", "''") + "'"
    if isinstance(value, float):
        return f"'{value!r}'::double precision"
    return str(value)
