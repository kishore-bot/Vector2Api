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
from vector2.db.markers import Encrypted, Index, Ref, Searchable, SoftDelete, Unique
from vector2.db.model import ModelDecl, Model, decl_of
from vector2.errors import StartupError

_OUR_RULES = (Ref, Unique, Index, Searchable, Encrypted, SoftDelete)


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
    searchable: bool
    unique: bool
    across_tenants: bool
    index: bool
    soft: bool
    # What a JSON field holds, for the core; None for every other kind.
    shape: object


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
    return spec


def _field(cls: type, found: dataclasses.Field, hint: Any, decl: ModelDecl) -> FieldSpec:
    name = found.name
    here = f"{cls.__name__}.{name}"
    rules = _rules(hint)
    for rule in rules:
        if isinstance(rule, type) and rule in _OUR_RULES:
            raise StartupError(f"{here}: write {rule.__name__}(...) with brackets")
        if not isinstance(rule, _OUR_RULES):
            raise StartupError(
                f"{here}: {rule!r} is not a column rule in the catalog yet. Check the value in the request class."
            )
    kind, nullable = kind_and_nullable(hint, here)
    made = decl.made.get(name)
    _check_made(here, kind, nullable, made)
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
    if encrypted and (kind != "text" or made is not None or refs or searchable or uniques or indexed):
        raise StartupError(f"{here}: Encrypted() suits a plain str: no key, Ref, Unique, Index or Searchable")
    if encrypted:
        raise StartupError(f"{here}: encrypted fields are not available yet (nothing seals them). Keep a plain str until sealing exists")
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
        searchable=searchable,
        unique=bool(uniques),
        across_tenants=bool(uniques) and uniques[-1].across_tenants,
        # The migration makes the index of a Ref by itself, without the tenant in front.
        index=indexed,
        soft=soft,
        # A column that may be empty says so itself; the shape is of what it holds.
        shape=shape_of(unwrap_hint(hint)[0], here) if kind == "json" else None,
    )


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


def _check_encrypted(spec: ModelSpec) -> None:
    sealed = [found.name for found in spec.fields if found.encrypted]
    if not sealed:
        return
    if spec.tenant in sealed:
        raise StartupError(f"{spec.name}.{spec.tenant}: the tenant cannot be Encrypted()")
    if any(found.made == "key" and found.kind == "int" for found in spec.fields):
        raise StartupError(f"{spec.name}: a model with Encrypted() fields needs a UUID or str key, not an int")
