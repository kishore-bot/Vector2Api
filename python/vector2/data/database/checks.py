"""The limits and checks of the calls of `Db`, the same for every database."""

from typing import TYPE_CHECKING, Any

from vector2.core.errors import Invalid
from vector2.data.model import Meta, Model, meta_of
from vector2.data.select import Column, Condition, Select
from vector2.data.view import root_of

if TYPE_CHECKING:
    from vector2.data.db import Db


# Without a limit a query may give so many rows. More is an error, because a
# table grows, and one day the answer would be too large.
UNLIMITED = 1000

# Rows that one `set_many` changes. Bigger dicts are split by the caller.
SET_MANY_LIMIT = 1000

# Rows that one `add_all` may store. Bigger lists are split by the caller.
ADD_ALL_LIMIT = 1000

# Conditions of one `counts`.
MOST_COUNTS = 100


def counted(select: Select[Any], conditions: tuple[Any, ...]) -> tuple[Select[Any], tuple[Condition, ...]]:
    """The checks of `counts`, the same for every database."""
    if select.locking:
        raise TypeError("counts() takes no lock. Lock the rows with db.all(...)")
    if not 1 <= len(conditions) <= MOST_COUNTS:
        raise TypeError(f"counts() takes 1 to {MOST_COUNTS} conditions. For one number use db.count(...)")
    return select, Select(select.model).where(*conditions).conditions


def _kind(column: Column) -> str:
    return next(field.shape.kind for field in meta_of(column.model)._read[0] if field.name == column.name)


def _unique_key(meta: Meta, columns: tuple[Column, ...]) -> tuple[str, ...]:
    """The database columns of the unique key that stands on exactly these fields."""
    if columns and all(isinstance(column, Column) and column.model is meta.cls for column in columns):
        wanted = {column.name for column in columns}
        for fields, declared in meta.unique_keys.items():
            if set(declared) == wanted:
                return fields
    raise TypeError(
        f"save_by needs the columns of one unique key of {meta.cls.__name__}, not {list(columns)!r}. "
        "Declare Unique() on the field or unique=[(...)] on the model"
    )


def set_many_checks(model: type[Model], column: Column, values: dict, keep_version: bool) -> Meta:
    """The rules of `set_many`, the same for every database. Returns the model's meta."""
    meta = meta_of(model)
    if column.model is not model:
        raise TypeError(f"{column!r} does not belong to {model.__name__}")
    if column.name in (meta.key.name, meta.tenant_name, meta.version_name):
        raise Invalid(f"{column.name}: set_many cannot change the key, the tenant or the version")
    field = meta.columns[column.name]
    if field.ref and meta.target(field).tenant_name:
        raise Invalid(f"{column.name}: use db.update() to set a tenant reference")
    if meta.version_name and not keep_version:
        raise TypeError(
            f"{meta.cls.__name__} has a version. Say keep_version=True to set these rows without "
            "a new version, which readers that saw the old version will not notice"
        )
    if not values:
        raise TypeError("say what to set: db.set_many(Item, Item.position, {id: 1})")
    if len(values) > SET_MANY_LIMIT:
        raise Invalid(f"set_many changes up to {SET_MANY_LIMIT} rows at a time. Split the dict")
    return meta


def in_lock_order(values: dict[object, Any]) -> list[tuple[object, Any]]:
    """The same order in every call, so two calls on the same rows wait and do not deadlock."""
    return sorted(values.items(), key=lambda item: str(item[0]))


async def counts_apart(db: Db, ref: Column, key: object, conditions: tuple[Any, ...]) -> list[int]:
    """`counts_of` in two steps, for the other databases."""
    await db.get(root_of(ref, "counts_of").cls, key)
    return await db.counts(Select(ref.model).where(ref == key), *conditions)
