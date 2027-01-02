"""The catalog entry of a model: field kinds, rules and references, checked at
startup with the messages of 1.0.0. Built once per model, never per request."""

import dataclasses
import functools
import sys
import types
import typing
from dataclasses import dataclass
from typing import Any, Union

from vector2.db.kinds import kind_and_nullable, shape_of, unwrap_hint
from vector2.db.markers import Encrypted, Index, NotPersonal, Person, Personal, Ref, Searchable, SoftDelete, Sorted, Unique
from vector2.db.model import ModelDecl, Model, decl_of
from vector2.errors import StartupError
from vector2.fields import MaxLen

_OUR_RULES = (Ref, Unique, Index, Searchable, Encrypted, Sorted, SoftDelete, Person, Personal, NotPersonal)
# The end of the name of the hidden column of `Sorted()`, as `SORTED` of the core.
SORTED = "_sorted1"
# The most a `bytes` field may name, as `MAX_FIELD_BYTES` of the core.
_MOST_BYTES = 8 << 20


@dataclass(frozen=True, slots=True, eq=False)
class FieldSpec:
    name: str
    kind: str
    nullable: bool
    made: str | None
    default: object
    refers: type | None
    on_delete: str
    encrypted: bool
    # An encrypted field with a hash column for `==`.
    search: bool
    searchable: bool
    # A hidden column holds its order.
    sorted: bool
    unique: bool
    across_tenants: bool
    index: bool
    soft: bool
    # What a JSON field holds, for the core; None for every other kind.
    shape: object
    # The most bytes of a `bytes` field, else 0.
    max_bytes: int
    # The marks of personal data: (word, erase, reason), sent beside the catalog.
    marks: tuple[tuple[str, str, str], ...] = ()


@dataclass(frozen=True, slots=True, eq=False)
class ModelSpec:
    cls: type
    name: str
    table: str
    fields: tuple[FieldSpec, ...]
    key: str
    tenant: str | None
    deleted: str | None
    version: str | None
    unique: tuple[tuple[tuple[str, ...], bool], ...]
    index: tuple[tuple[str, ...], ...]

    def field(self, name: str) -> FieldSpec:
        for found in self.fields:
            if found.name == name:
                return found
        raise StartupError(f"{self.name} has no field {name!r}")


@functools.cache
def spec_of(cls: type) -> ModelSpec:
    """The catalog entry of `cls`. Raises StartupError with the rule that is broken."""
    decl = decl_of(cls)
    hints = typing.get_type_hints(cls, include_extras=True)
    fields = tuple(_field(cls, found, hints[found.name], decl) for found in dataclasses.fields(cls))
    names = {found.name for found in fields}
    for group in (*decl.unique, *decl.index):
        for name in group:
            if name not in names:
                raise StartupError(f"{cls.__name__} has no field {name!r} for unique= or index=")
    keys = [found.name for found in fields if found.made == "key"]
    if len(keys) != 1:
        raise StartupError(f"{cls.__name__} needs exactly one key, such as `id: int = key()`")
    spec = ModelSpec(
        cls=cls,
        name=cls.__name__,
        table=decl.table,
        fields=fields,
        key=keys[0],
        tenant=_tenant_column(cls, decl.tenant, fields),
        deleted=_one(cls, [found.name for found in fields if found.soft], "Deleted"),
        version=_one(cls, [found.name for found in fields if found.made == "version"], "version()"),
        unique=_unique(fields, decl),
        index=_index(fields, decl),
    )
    _check_encrypted(spec)
    _check_sorted(spec)
    _check_personal(spec)
    return spec


def _field(cls: type, found: dataclasses.Field, hint: Any, decl: ModelDecl) -> FieldSpec:
    name = found.name
    here = f"{cls.__name__}.{name}"
    rules = _rules(hint)
    for rule in rules:
        if isinstance(rule, type) and rule in _OUR_RULES:
            raise StartupError(f"{here}: write {rule.__name__}(...) with brackets")
        if not isinstance(rule, (*_OUR_RULES, MaxLen)):
            raise StartupError(
                f"{here}: {rule!r} is not a column rule in the catalog yet. Check the value in the request class."
            )
    kind, nullable = kind_and_nullable(hint, here)
    made = decl.made.get(name)
    _check_made(here, kind, nullable, made)
    max_bytes = _byte_limit(here, kind, rules, found.default)
    refs = [rule for rule in rules if isinstance(rule, Ref)]
    if len(refs) > 1:
        raise StartupError(f"{here} has more than one Ref")
    if refs and refs[0].on_delete == "set_null" and not nullable:
        raise StartupError(f"{here}: on_delete='set_null' needs a type with `| None`")
    soft = any(isinstance(rule, SoftDelete) for rule in rules)
    if soft and (kind != "time" or not nullable or made is not None):
        raise StartupError(f"{here}: Deleted is a datetime with `| None`, and nothing else")
    searchable = any(isinstance(rule, Searchable) for rule in rules)
    if searchable and (kind != "text" or made is not None):
        raise StartupError(f"{here}: Searchable() suits a str that is not the key")
    uniques = [rule for rule in rules if isinstance(rule, Unique)]
    if any(type(rule.across_tenants) is not bool for rule in uniques):
        raise StartupError(f"{here}: Unique(across_tenants=...) needs True or False")
    indexed = any(isinstance(rule, Index) for rule in rules)
    encrypted = any(isinstance(rule, Encrypted) for rule in rules)
    search = any(isinstance(rule, Encrypted) and rule.search for rule in rules)
    ordered = any(isinstance(rule, Sorted) for rule in rules)
    if ordered and encrypted:
        raise StartupError(f"{here} is Encrypted() and Sorted(): the order would give the text away. Remove one of them.")
    if ordered and (kind != "text" or made is not None or refs):
        raise StartupError(f"{here}: Sorted() suits a plain str: no key or Ref")
    if encrypted and found.default is not dataclasses.MISSING and found.default is not None:
        raise StartupError(f"{here}: an encrypted field has no default, which would stand open in a migration file")
    if encrypted and (kind != "text" or made is not None or refs or searchable or uniques or indexed):
        raise StartupError(f"{here}: Encrypted() suits a plain str: no key, Ref, Unique, Index or Searchable")
    default = None if found.default is dataclasses.MISSING or made is not None else found.default
    return FieldSpec(
        name=name,
        kind=kind,
        nullable=nullable,
        made=made,
        default=default,
        refers=_target(cls, name, refs[0], here) if refs else None,
        on_delete=refs[0].on_delete if refs else "restrict",
        encrypted=encrypted,
        search=search,
        searchable=searchable,
        sorted=ordered,
        unique=bool(uniques),
        across_tenants=bool(uniques) and uniques[-1].across_tenants,
        # The migration makes the index of a Ref by itself, without the tenant in front.
        index=indexed,
        soft=soft,
        # A column that may be empty says so itself; the shape is of what it holds.
        shape=shape_of(unwrap_hint(hint)[0], here) if kind == "json" else None,
        max_bytes=max_bytes,
        marks=_person_marks(here, rules),
    )


def _person_marks(here: str, rules: list[Any]) -> tuple[tuple[str, str, str], ...]:
    found: list[tuple[str, str, str]] = []
    for rule in rules:
        if isinstance(rule, Person):
            if type(rule.erase) is not str or type(rule.reason) is not str:
                raise StartupError(f'{here}: write Person(erase="delete"), "blank" or "keep", and reason as a text')
            found.append(("person", rule.erase, rule.reason))
        elif isinstance(rule, Personal):
            found.append(("personal", "", ""))
        elif isinstance(rule, NotPersonal):
            found.append(("not_personal", "", ""))
    if len({word for word, _, _ in found}) != len(found) or len(found) > 1 and any(w == "not_personal" for w, _, _ in found):
        raise StartupError(f"{here}: keep one of Person(), Personal() and NotPersonal(), or Person() with Personal()")
    return tuple(found)


def _byte_limit(here: str, kind: str, rules: list[Any], default: object) -> int:
    limits = [rule for rule in rules if isinstance(rule, MaxLen)]
    if kind != "bytes":
        if limits:
            raise StartupError(f"{here}: MaxLen is a column rule for bytes only. Check the value in the request class.")
        return 0
    if len(limits) != 1 or type(limits[0].max) is not int or not 1 <= limits[0].max <= _MOST_BYTES:
        raise StartupError(f"{here}: bytes need one size limit from 1 to {_MOST_BYTES}: Annotated[bytes, MaxLen(65536)]")
    if default is not dataclasses.MISSING and default is not None:
        raise StartupError(f"{here}: bytes have no default value. Write `| None`, or give the value in add(...)")
    return limits[0].max


def _check_made(here: str, kind: str, nullable: bool, made: str | None) -> None:
    if made == "key" and (nullable or kind not in ("int", "uuid", "text")):
        raise StartupError(f"{here}: a key is an int, a UUID or a str")
    if made == "now" and (nullable or kind != "time"):
        raise StartupError(f"{here}: now() suits a datetime")
    if made == "version" and (nullable or kind != "int"):
        raise StartupError(f"{here}: version() suits an int")


def _rules(hint: Any) -> list[Any]:
    """Everything that stands in an `Annotated`, also inside `| None` and in a `type` alias."""
    if isinstance(hint, typing.TypeAliasType):
        return _rules(hint.__value__)
    if typing.get_origin(hint) is typing.Annotated:
        inner, *found = typing.get_args(hint)
        return [*_rules(inner), *found]
    if typing.get_origin(hint) in (Union, types.UnionType):
        return [rule for member in typing.get_args(hint) for rule in _rules(member)]
    return []


def _target(cls: type, name: str, rule: Ref, here: str) -> type:
    found = rule.model
    if found == cls.__name__:
        found = cls
    elif isinstance(found, str):
        found = getattr(sys.modules[cls.__module__], found, None)
    if not isinstance(found, type) or not issubclass(found, Model) or found is Model:
        raise StartupError(f"{here}: {rule.model!r} is not a model")
    own, other = decl_of(cls), decl_of(found)
    if other.tenant and not own.tenant:
        raise StartupError(f"{here}: a global model cannot reference a tenant model")
    if own.tenant and not other.tenant and rule.on_delete != "restrict":
        raise StartupError(f"{here}: a reference to a global model needs on_delete='restrict'")
    own_kind = _kind_of_hint(cls, name, here)
    their_kind = _key_kind(found)
    if own_kind != their_kind:
        raise StartupError(f"{here} is {own_kind}, but the key of {found.__name__} is {their_kind}")
    return found


def _key_kind(cls: type) -> str:
    """The kind of the key of `cls`, read without building its whole spec (no cycle with Refs)."""
    decl = decl_of(cls)
    key = next((name for name, made in decl.made.items() if made == "key"), None)
    if key is None:
        raise StartupError(f"{cls.__name__} needs exactly one key, such as `id: int = key()`")
    return _kind_of_hint(cls, key, f"{cls.__name__}.{key}")


def _kind_of_hint(cls: type, name: str, here: str) -> str:
    hint = typing.get_type_hints(cls, include_extras=True)[name]
    return kind_and_nullable(hint, here)[0]


def _tenant_column(cls: type, tenant: str | None, fields: tuple[FieldSpec, ...]) -> str | None:
    if tenant is None:
        return None
    found = next((item for item in fields if item.name == tenant), None)
    if found is None:
        raise StartupError(f"{cls.__name__} needs a tenant column {tenant}: str")
    if found.nullable or found.kind != "text" or found.refers is not None:
        raise StartupError(f"{cls.__name__}.{tenant} must be a non-null str")
    return tenant


def _one(cls: type, found: list[str], word: str) -> str | None:
    if len(found) > 1:
        raise StartupError(f"{cls.__name__} has more than one {word} field")
    return found[0] if found else None


def _unique(fields: tuple[FieldSpec, ...], decl: ModelDecl) -> tuple[tuple[tuple[str, ...], bool], ...]:
    columns = [((found.name,), found.across_tenants) for found in fields if found.unique]
    return (*columns, *((tuple(group), False) for group in decl.unique))


def _index(fields: tuple[FieldSpec, ...], decl: ModelDecl) -> tuple[tuple[str, ...], ...]:
    columns = [(found.name,) for found in fields if found.index]
    return (*columns, *(tuple(group) for group in decl.index))


def _check_personal(spec: ModelSpec) -> None:
    """The database module refuses this too, but only when it opens: here `vector2 check` sees it."""
    blank = any(mark[:2] == ("person", "blank") for found in spec.fields for mark in found.marks)
    for found in spec.fields:
        if blank or not any(mark[0] == "personal" for mark in found.marks):
            continue
        raise StartupError(f'{spec.name}.{found.name}: Personal() fields are emptied by erase="blank"; '
                           f"{spec.name} has no Person() of that kind")


def _check_encrypted(spec: ModelSpec) -> None:
    sealed = [found.name for found in spec.fields if found.encrypted]
    if not sealed:
        return
    for found in spec.fields:
        if found.search and any(other.name == f"{found.name}_blind" for other in spec.fields):
            raise StartupError(f"{spec.name}.{found.name}_blind: this name is the hash column of {found.name}. Rename the field")
    if spec.tenant in sealed:
        raise StartupError(f"{spec.name}.{spec.tenant}: the tenant cannot be Encrypted()")
    if any(found.made == "key" and found.kind == "int" for found in spec.fields):
        raise StartupError(f"{spec.name}: a model with Encrypted() fields needs a UUID or str key, not an int")


def _check_sorted(spec: ModelSpec) -> None:
    names = {found.name for found in spec.fields}
    for found in spec.fields:
        if not found.sorted:
            continue
        if found.name == spec.tenant:
            raise StartupError(f"{spec.name}.{found.name}: the tenant cannot be Sorted()")
        hidden = f"{found.name}{SORTED}"
        if hidden in names:
            raise StartupError(f"{spec.name}.{hidden}: this name is the sort column of {found.name}. Rename the field")
