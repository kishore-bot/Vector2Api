"""Tables as classes. A model is a frozen dataclass with keyword arguments; the
database fills what it defaults, and rules stand in `Annotated`. Column checks
that need the field types run at startup, in `schema.py`."""

import dataclasses
import re
from dataclasses import dataclass
from typing import Any, Self, dataclass_transform

from vector2.db.column import Column
from vector2.db.markers import key, now, version
from vector2.db.values import Made
from vector2.errors import StartupError

_LONGEST_NAME = 63  # PostgreSQL cuts longer names without an error.


@dataclass(frozen=True, slots=True)
class ModelDecl:
    """What the class statement said. `schema.spec_of` turns it into the catalog entry."""

    table: str
    made: dict[str, str]
    tenant: str | None
    unique: tuple[tuple[str, ...], ...]
    index: tuple[tuple[str, ...], ...]
    # `audit=True`: every change of a row goes to the audit log.
    audit: bool = False


@dataclass_transform(kw_only_default=True, field_specifiers=(key, now, version))
class Model:
    """Base of every table. The table of `OrderItem` is `order_items`, or what
    `class OrderItem(Model, table="...")` says."""

    def __init_subclass__(
        cls,
        *,
        table: str | None = None,
        tenant: bool | str = False,
        unique: Any = (),
        index: Any = (),
        audit: bool = False,
    ) -> None:
        super().__init_subclass__()
        if cls.__mro__[1] is not Model:
            raise StartupError(f"{cls.__name__} must come directly from Model, without other bases")
        made = {name: value.by for name, value in vars(cls).items() if isinstance(value, Made)}
        tenant_name = _tenant_name(cls, tenant)
        if tenant_name is not None:
            setattr(cls, tenant_name, None)
        for name in made:
            setattr(cls, name, None)
        dataclass(frozen=True, kw_only=True)(cls)
        for found in dataclasses.fields(cls):
            if found.default_factory is not dataclasses.MISSING:
                raise StartupError(
                    f"{cls.__name__}.{found.name}: a default_factory runs once for each row made at startup. "
                    "Use key(), now() or version() for a value that the database gives."
                )
        cls.__vector_model__ = ModelDecl(
            table=_checked_name(table or _plural(cls.__name__), f"the table of {cls.__name__}"),
            made=made,
            tenant=tenant_name,
            unique=_groups(unique, cls, "unique"),
            index=_groups(index, cls, "index"),
            audit=_audit(cls, audit, tenant_name),
        )
        for found in dataclasses.fields(cls):
            setattr(cls, found.name, Column(cls, found.name))

    @classmethod
    def of(cls, source: object, **more: Any) -> Self:
        """Makes one from another dataclass, such as a request body. `more` wins."""
        if not dataclasses.is_dataclass(source) or isinstance(source, type):
            raise TypeError(f"{cls.__name__}.of needs an object of a dataclass")
        values = {found.name: getattr(source, found.name) for found in dataclasses.fields(source)}
        return cls(**(values | more))


def decl_of(model: object) -> ModelDecl:
    found = vars(model).get("__vector_model__") if isinstance(model, type) else None
    if found is None:
        raise TypeError(f"{model!r} is not a model. Use a class that comes from Model")
    return found


def _tenant_name(cls: type, tenant: object) -> str | None:
    if tenant is False:
        return None
    name = "tenant_id" if tenant is True else tenant
    if not isinstance(name, str) or not name:
        raise StartupError(f"{cls.__name__}: use tenant=True or name the tenant column")
    if name in vars(cls):
        raise StartupError(f"{cls.__name__}.{name}: the server supplies the tenant, so it cannot have a default")
    return name


def _audit(cls: type, audit: object, tenant: str | None) -> bool:
    if type(audit) is not bool:
        raise StartupError(f"{cls.__name__}: write audit=True or leave audit out")
    if audit and tenant is None:
        raise StartupError(
            f"{cls.__name__}: audit=True needs tenant=True, because each tenant has its own chain of entries"
        )
    return audit


def _checked_name(name: str, what: str) -> str:
    if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name) or len(name) > _LONGEST_NAME:
        raise StartupError(f"{what} cannot be called {name!r}. Use up to {_LONGEST_NAME} letters, digits and _")
    return name


def _groups(groups: Any, cls: type, word: str) -> tuple[tuple[str, ...], ...]:
    found = tuple(groups)
    if any(isinstance(group, str) or not group for group in found):
        raise StartupError(f'{cls.__name__}: write {word}=[("one", "two")], a list of tuples')
    return tuple(tuple(group) for group in found)


def _plural(name: str) -> str:
    words = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", name).lower()
    if re.search(r"[^aeiou]y$", words):
        return words[:-1] + "ies"
    return words + ("es" if re.search(r"(s|x|z|ch|sh)$", words) else "s")

