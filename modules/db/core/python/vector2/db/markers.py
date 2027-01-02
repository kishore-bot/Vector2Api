"""What a model field or a model class says about its table. Each marker is read
once, at startup, by `schema.py`. Names and rules are those of 1.0.0.

    class Order(Model, tenant=True, unique=[("customer_id", "product")]):
        id: int = key()
        customer_id: Annotated[int, Ref(Customer)]
        product: Annotated[str, Index()]
        created: datetime = now()
"""

from dataclasses import dataclass
from datetime import datetime
from typing import Annotated, Any, Literal

from vector2.db.recorder import active
from vector2.db.values import Made, Now
from vector2.db.standins import Stand


@dataclass(frozen=True, slots=True)
class Ref:
    """The key of another model. The database refuses one that does not exist.
    Name the class as text when it comes later in the file."""

    model: "type | str"
    on_delete: Literal["restrict", "cascade", "set_null"] = "restrict"


@dataclass(frozen=True, slots=True, kw_only=True)
class Unique:
    """Distinct values within each tenant. `across_tenants=True` for the whole table."""

    across_tenants: bool = False


@dataclass(frozen=True, slots=True)
class Searchable:
    """Makes a text findable by its words, with `.search(...)`."""


@dataclass(frozen=True, slots=True)
class Encrypted:
    """Stores a text sealed (AES-256-GCM), bound to its tenant, table, field and row.
    The key is the secret `db.encryption_key`. It cannot be sorted or unique.

    `search=True` stores a keyed hash beside it, so `==` and `!=` work. Whoever
    reads the database then sees which rows of a tenant hold the same text."""

    search: bool = False


@dataclass(frozen=True, slots=True)
class Index:
    """Makes searching and sorting by this column fast."""


@dataclass(frozen=True, slots=True)
class Sorted:
    """`order=` on this text goes as people order words (apple, Zebra), the same on
    every database. A hidden column with its index holds the order, so a write is a
    little slower."""


@dataclass(frozen=True, slots=True)
class SoftDelete:
    """Marks the field that holds the time of a soft delete. Use `Deleted`."""


type Deleted = Annotated[datetime | None, SoftDelete()]
"""A soft-delete field: `deleted_at: Deleted = None`. `remove` sets it instead of
deleting the row, and reads skip the rows where it is set."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Person:
    """Says whose row this is: the field holds the user id, or is a `Ref` to a row
    of that person. `erase` says what an erase does with the row: "delete" removes
    it, "blank" empties this field and the `Personal()` fields (all need `| None`),
    "keep" leaves it and needs `reason`, such as reason="tax law"."""

    erase: Literal["delete", "blank", "keep"]
    reason: str = ""


@dataclass(frozen=True, slots=True)
class Personal:
    """A field that `erase="blank"` empties."""


@dataclass(frozen=True, slots=True)
class NotPersonal:
    """A field that only looks like it names a person: no warning for it."""


def key() -> Any:
    """The primary key. An `int` is counted by the database, a `UUID` is made from the
    time, and a `str` must be given."""
    return Made("key")


def now() -> Any:
    """Inside an `@db` function: the time of the request. On a model field: the time
    at which the row was stored. The same word, two places."""
    if active():
        return Stand(Now())
    return Made("now")


def version() -> Any:
    """Counts the changes of a row. `save` refuses a version that is older."""
    return Made("version")
