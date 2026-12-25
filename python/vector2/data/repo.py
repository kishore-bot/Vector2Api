"""`Repo[T]`: the built-in repository of a model, and `@repo` for custom ones.

    @unit
    class Orders:
        orders: Repo[Order]

        @query(allow="orders:read")
        async def recent(self) -> list[Order]:
            return await self.orders.find(state="open").newest().page(50)

A repository is a thin layer over `Db`. It makes no second data path, so the
tenant filter, permissions, transactions and the SQL guard are the ones of `Db`.
"""

from collections.abc import Iterable
from typing import Any, ClassVar

from vector2.core.errors import Invalid, StartupError
from vector2.data.db import ADD_ALL_LIMIT, Db
from vector2.data.model import Model, meta_of
from vector2.data.select import Column, Select

# Keys per query in Repo.linked.
LINKED_KEYS = 1000


class Repo:
    """The methods of a model's repository. Use `Repo[Order]` in a unit, or
    subclass it with `@repo` to add your own queries. `db` is filled in by the
    app; `model` is set by `Repo[...]`."""

    db: Db
    model: ClassVar[type[Model] | None] = None
    _made: ClassVar[dict[type, type]] = {}

    def __class_getitem__(cls, model: Any) -> type:
        if cls is not Repo:
            raise TypeError(f"{cls.__name__} is already for one model")
        if not isinstance(model, type) or model is Model or not issubclass(model, Model):
            raise TypeError("Repo[...] needs a model, such as Repo[Order]")
        meta_of(model)
        made = Repo._made.get(model)
        if made is None:
            made = type(
                f"Repo[{model.__name__}]", (Repo,),
                {"model": model, "__module__": __name__, "__vector_generated__": True},
            )
            Repo._made[model] = made
        return made

    def _row(self, row: object) -> None:
        if self.model is None:
            raise TypeError("Repo needs a model: write Repo[Order]")
        if not isinstance(row, self.model):
            raise TypeError(f"this repository stores {self.model.__name__}, not {type(row).__name__}")

    async def get(self, key: object, *, lock: bool = False, fresh: bool = False) -> Any:
        """The row with this key. Raises `NotFound` when there is none."""
        return await self.db.get(self.model, key, lock=lock, fresh=fresh)

    def find(self, **fields: Any) -> "Query":
        """Rows whose fields equal these values. It returns a query to refine:
        `repo.find(state="open").newest().page(20)`."""
        meta = meta_of(self.model)
        conditions = []
        for name, value in fields.items():
            if name not in meta.columns:
                raise TypeError(f"{meta.cls.__name__} has no field {name!r}")
            if name == meta.tenant_name:
                raise TypeError(f"{name}: the tenant is taken from the caller, do not filter by it")
            conditions.append(getattr(self.model, name) == value)
        return Query(self, Select(self.model).where(*conditions))

    async def add(self, row: Any) -> Any:
        """Stores a new row and returns it with its key."""
        self._row(row)
        return await self.db.add(row)

    async def add_all(self, rows: Iterable[Any]) -> list[Any]:
        """Stores many new rows in one transaction: all or none."""
        rows = list(rows)
        if len(rows) > ADD_ALL_LIMIT:
            raise Invalid(f"add_all stores up to {ADD_ALL_LIMIT} rows at a time. Split the list")
        for row in rows:
            self._row(row)
        async with self.db.transaction():
            return await self.db.add_all(rows)

    async def save_by(self, row: Any, *columns: Column) -> Any:
        """Adds the row, or changes the one with the same unique key, as `Db.save_by`."""
        self._row(row)
        return await self.db.save_by(row, *columns)

    async def linked(self, rows: Iterable[Any], ref: Column) -> dict[Any, Any]:
        """The rows that a Ref field points at, keyed by their key:

            customers = await repo.linked(orders, Order.customer_id)
            customers[order.customer_id].name

        One query per 1000 keys, with the tenant and soft-delete filters of
        `db.all`. A key that is missing or deleted has no entry."""
        if not isinstance(ref, Column):
            raise TypeError("linked takes a Ref field, such as Order.customer_id")
        owner = meta_of(ref.model)
        field = owner.columns[ref.name]
        if field.ref is None:
            raise TypeError(f"{ref.model.__name__}.{ref.name} is not a Ref, so there is nothing to link")
        target = owner.target(field)
        unique: dict[Any, None] = {}
        for row in rows:
            if not isinstance(row, ref.model):
                raise TypeError(f"linked takes {ref.model.__name__} rows, not {type(row).__name__}")
            value = getattr(row, ref.name)
            if value is not None:
                unique[value] = None
        keys = list(unique)
        found: dict[Any, Any] = {}
        key_field = getattr(target.cls, target.key.name)
        for start in range(0, len(keys), LINKED_KEYS):
            chunk = keys[start:start + LINKED_KEYS]
            for row in await self.db.all(Select(target.cls).where(key_field.in_(chunk)).limit(len(chunk))):
                found[getattr(row, target.key.name)] = row
        return found

    async def save(self, row: Any) -> Any:
        """Writes the changed fields of a row that was read. With a `version()`
        field, somebody else's newer change raises `Conflict`."""
        self._row(row)
        meta = meta_of(self.model)
        skip = {meta.key.name, meta.tenant_name}
        changes = {
            name: getattr(row, name)
            for name, column in meta.columns.items()
            if name not in skip and column.made is None
        }
        if not changes:
            return row
        return await self.db.update(row, **changes)

    async def remove(self, row: Any) -> None:
        """Deletes the row. Raises `NotFound` when it is gone already."""
        self._row(row)
        await self.db.delete(row)

    async def count(self, **fields: Any) -> int:
        """How many rows have these field values."""
        return await self.find(**fields).count()

    async def exists(self, **fields: Any) -> bool:
        """Whether a row has these field values."""
        return await self.find(**fields).first() is not None


class Query:
    """A query of one repository. Every step returns a new query. Nothing is
    read before `all`, `first`, `count` or `page`."""

    def __init__(self, repo: Repo, select: Select[Any]):
        self._repo = repo
        self._select = select

    def _next(self, select: Select[Any]) -> "Query":
        return Query(self._repo, select)

    def where(self, *conditions: Any) -> "Query":
        """Only rows for which all of these are true, such as `Order.total > 5`."""
        return self._next(self._select.where(*conditions))

    def order(self, *columns: Any) -> "Query":
        """Sorted by these columns, the first one counts most."""
        return self._next(self._select.order(*columns))

    def newest(self) -> "Query":
        """The row that was stored last comes first."""
        return self._next(self._select.newest())

    def oldest(self) -> "Query":
        """The row that was stored first comes first."""
        return self._next(self._select.oldest())

    def limit(self, count: int) -> "Query":
        """At most `count` rows, such as `find(state="open").newest().limit(5)`."""
        return self._next(self._select.limit(count))

    async def all(self) -> list[Any]:
        """All matching rows. Without a page() this follows `Db.all`'s limit."""
        return await self._repo.db.all(self._select)

    async def first(self) -> Any | None:
        """The first matching row, or None."""
        return await self._repo.db.first(self._select)

    async def count(self) -> int:
        """How many rows match. A page size does not matter here."""
        return await self._repo.db.count(self._select)

    async def group[V](self, result: type[V]) -> list[V]:
        """The matching rows in groups, as `Db.group`."""
        return await self._repo.db.group(result, self._select)

    async def sum(self, column: Column) -> Any:
        """The sum of a column over the matching rows. `avg`, `min`, `max` alike."""
        return await self._repo.db.sum(column, self._select)

    async def avg(self, column: Column) -> Any:
        return await self._repo.db.avg(column, self._select)

    async def min(self, column: Column) -> Any:
        return await self._repo.db.min(column, self._select)

    async def max(self, column: Column) -> Any:
        return await self._repo.db.max(column, self._select)

    async def paged(self, size: int = 20, after: str | None = None) -> Any:
        """A `Page` with the total and the next cursor, as `Db.page`."""
        return await self._repo.db.page(self._select, size=size, after=after)

    async def page(self, size: int) -> list[Any]:
        """The first `size` matching rows. For the next page, filter on the
        last row's sort key instead of using an offset."""
        return await self._repo.db.all(self._select.limit(size))


def repo[T: type](cls: T) -> T:
    """Marks a subclass of `Repo[Model]` that adds methods. It may not change
    the methods that `Repo` has, because saving and the tenant filter depend
    on them. Units ask for the class by its name: `orders: OrderRepo`."""
    if not isinstance(cls, type) or not issubclass(cls, Repo) or cls is Repo:
        raise StartupError(f"{getattr(cls, '__name__', cls)} must subclass Repo[Model], such as Repo[Order]")
    if getattr(cls, "model", None) is None:
        raise StartupError(f"{cls.__name__} must subclass Repo[Model], such as Repo[Order]")
    if vars(cls).get("__vector_generated__"):
        raise StartupError(f"{cls.__name__}: use @repo on your own class, not on Repo[...]")
    for name in dir(Repo):
        if name.startswith("_") or name in ("db", "model"):
            continue
        if name in vars(cls):
            raise StartupError(f"{cls.__name__}.{name} replaces a method of Repo. Give it another name")
    return cls


def is_repo(wanted: object) -> bool:
    """Whether `wanted` is a repository class that the app can build."""
    return isinstance(wanted, type) and issubclass(wanted, Repo) and wanted is not Repo
