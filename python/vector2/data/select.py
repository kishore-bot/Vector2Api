"""Conditions and queries, built from the columns of a model.

    query(Order).where(Order.quantity >= 5, Order.state == "open").newest().limit(20)

A query with `.page()` in a unit is a route that the engine answers alone:

    recent = query(Order).where(Order.tenant == Caller.tenant).newest().page(20)

So is one with `.get()`, `.create(...)`, `.update(...)` or `.delete()`, for one
row by its key (see `vector2.data.row`).
"""

import dataclasses
import re
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from decimal import Decimal
from typing import TYPE_CHECKING, Any

from vector2.core.errors import Invalid

if TYPE_CHECKING:
    from vector2.core.route_limits import AdaptiveLimit, Rate
    from vector2.data.model import Model
    from vector2.data.view import Through

# The highest limit of one query.
MAX_ROWS = 10_000
# What a client may search for.
MOST_SEARCH_TEXT = 200
MOST_WORDS = 16
_WORD = re.compile(r"[^\W_]+")

# Adds a value to the statement and returns its place, such as `$1`.
type Place = Callable[[Any], str]


def is_tenant(value: object) -> bool:
    """Whether it is `Caller.tenant`, which stands for the tenant of the caller."""
    from vector2.core.unit import Caller  # noqa: PLC0415, the module imports this one

    return value is vars(Caller)["tenant"]


class _Given:
    def __repr__(self) -> str:
        return "Given"


# In `.filter(before=Order.due < Given)`: the value that the client sends.
Given: Any = _Given()

# Types that cannot be a placeholder such as `Given`.
_PLAIN = frozenset({str, int, float, bool, bytes, Decimal})


@dataclass(frozen=True, slots=True)
class RouteMark:
    """What `query(Model, path=..., public=..., essential=...)` says."""

    path: str | None = None
    public: bool = False
    essential: bool = False
    replica: bool = False
    allow: str | None = None
    rate: "Rate | None" = None
    adaptive: "AdaptiveLimit | None" = None


class Column:
    """A column, as in `Order.quantity`. On an object it is the value."""

    def __init__(self, model: "type[Model]", name: str):
        self.model = model
        self.name = name

    def __get__(self, instance: object | None, owner: type) -> Any:
        if instance is None:
            return self
        raise AttributeError(f"this {owner.__name__} has no value for {self.name}")

    def __repr__(self) -> str:
        return f"{self.model.__name__}.{self.name}"

    __hash__ = object.__hash__

    def __eq__(self, other: object) -> "Condition":  # type: ignore[override]
        return Compare(self, "=", other)

    def __ne__(self, other: object) -> "Condition":  # type: ignore[override]
        return Compare(self, "<>", other)

    def __lt__(self, other: object) -> "Condition":
        return Compare(self, "<", other)

    def __le__(self, other: object) -> "Condition":
        return Compare(self, "<=", other)

    def __gt__(self, other: object) -> "Condition":
        return Compare(self, ">", other)

    def __ge__(self, other: object) -> "Condition":
        return Compare(self, ">=", other)

    def in_(self, values: Iterable[object]) -> "Condition":
        """One of these. Nothing fits an empty list."""
        return In(self, list(values))

    def contains(self, text: str) -> "Condition":
        """The text is somewhere in it. On PostgreSQL, MongoDB and Neo4j large
        and small letters differ. SQLite's LIKE folds ASCII letters, so there it
        ignores them too. See `icontains` for the same on every database."""
        return Like(self, text, "%", "%")

    def starts_with(self, text: str) -> "Condition":
        """The text is at the start. Letters are compared as `contains` does."""
        return Like(self, text, "", "%")

    def icontains(self, text: str) -> "Condition":
        """The text is somewhere in it, and letters are the same whatever their
        case. `%`, `_` and `\\` in the text are plain characters. ASCII letters
        fold on every database; other letters fold where the database folds
        them (see docs/dev/data.md). Such a search does not use a plain index."""
        return Like(self, text, "%", "%", fold=True)

    def istarts_with(self, text: str) -> "Condition":
        """As `starts_with`, ignoring the case of letters, as `icontains` does."""
        return Like(self, text, "", "%", fold=True)

    def search(self, text: str, *, ranked: bool = False) -> "Condition":
        """Every word of the text is in this `Searchable()` field. Signs are not
        syntax. With `ranked=True` the best matches come first."""
        if not self.model.__vector_model__.columns[self.name].searchable:
            raise TypeError(f"{self!r} is not Searchable(). Declare it: Annotated[str, Searchable()]")
        if not isinstance(text, str):
            raise TypeError(f"{self!r}.search takes a text")
        if len(text) > MOST_SEARCH_TEXT or len(found := words_of(text)) > MOST_WORDS:
            raise Invalid(f"search for up to {MOST_WORDS} words and {MOST_SEARCH_TEXT} characters")
        return Search(self, tuple(found), ranked)

    def _plain(self) -> "Column":
        """Arithmetic on a sealed text would destroy it."""
        if self.model.__vector_model__.columns[self.name].encrypted:
            raise TypeError(f"{self!r} is Encrypted(), so it cannot be counted up or down")
        return self

    def asc(self) -> "Sort":
        """Smallest first."""
        return Sort(self, False)

    def desc(self) -> "Sort":
        """Largest first."""
        return Sort(self, True)

    def increment(self, by: int | float = 1, *, most: int | float | None = None) -> "Change":
        """For `db.change`: adds `by` in the database. With `most`, never above it."""
        return Change(self._plain(), _amount(by), True, most)

    def decrement(self, by: int | float = 1, *, least: int | float | None = 0) -> "Change":
        """For `db.change`: takes `by` away in the database, never below `least`."""
        return Change(self._plain(), _amount(by), False, least)


@dataclass(frozen=True, slots=True)
class Change:
    """A change that the database makes to the value it has."""

    column: Column
    by: int | float
    up: bool
    # The most after an increment, the least after a decrement.
    bound: int | float | None


def _amount(by: object) -> int | float | Decimal:
    if isinstance(by, bool) or not isinstance(by, int | float | Decimal) or not by > 0:
        raise ValueError(f"change by a number above 0, not {by!r}")
    if isinstance(by, Decimal) and not by.is_finite():
        raise ValueError(f"change by a finite number, not {by!r}")
    return by


@dataclass(frozen=True, slots=True)
class Sort:
    column: Column
    down: bool


class Condition:
    """Combine them with `&`, `|` and `~`. Each needs its own brackets."""

    __slots__ = ()

    def render(self, place: Place) -> str:
        raise NotImplementedError

    def outline(self, key: list[Any], values: list[Any]) -> bool:
        """Adds what decides the SQL text to `key`, and the values to `values`
        in the order of `render`. False: the text must not be kept."""
        return False

    def columns(self) -> Iterable[Column]:
        raise NotImplementedError

    def __and__(self, other: "Condition") -> "Condition":
        return Both(self, "AND", _condition(other))

    def __or__(self, other: "Condition") -> "Condition":
        return Both(self, "OR", _condition(other))

    def __invert__(self) -> "Condition":
        return Not(self)

    def __bool__(self) -> bool:
        # Else `a and b` would quietly be only `b`.
        raise TypeError("a condition has no truth value. Use & for and, | for or, ~ for not")


@dataclass(frozen=True, slots=True, eq=False)
class Compare(Condition):
    column: Column
    sign: str
    value: Any

    def __post_init__(self) -> None:
        if isinstance(self.value, Column | Condition | Select):
            raise TypeError(f"{self.column!r} can only be compared with a value. Use db.sql for more")
        if self.value is None and self.sign not in ("=", "<>"):
            raise TypeError(f"{self.column!r} {self.sign} None is never true. Use == None or != None")

    def render(self, place: Place) -> str:
        name = f'"{self.column.name}"'
        if self.value is None:
            return f"{name} IS {'' if self.sign == '=' else 'NOT '}NULL"
        about = self.column.model.__vector_model__.columns[self.column.name]
        if about.is_json:
            raise TypeError(f"{self.column!r} is stored as JSON, so it cannot be compared. Use db.sql")
        if self.sign == "<>" and about.nullable:
            # In Python None is not 5. SQL would leave such a row out.
            return f"{name} IS DISTINCT FROM {place(self.value)}"
        return f"{name} {self.sign} {place(self.value)}"

    def outline(self, key: list[Any], values: list[Any]) -> bool:
        value = self.value
        key.append((self.column.name, self.sign, value is None))
        if value is not None:
            if type(value) not in _PLAIN and (value is Given or is_tenant(value)):
                return False
            values.append(value)
        return True

    def columns(self) -> Iterable[Column]:
        return (self.column,)


@dataclass(frozen=True, slots=True, eq=False)
class In(Condition):
    column: Column
    values: list[Any]

    def __post_init__(self) -> None:
        if any(value is None for value in self.values):
            raise TypeError(f"{self.column!r}: None fits nothing in a list. Add `| (... == None)`")

    def render(self, place: Place) -> str:
        return f'"{self.column.name}" = ANY({place(self.values)})'

    def outline(self, key: list[Any], values: list[Any]) -> bool:
        key.append((self.column.name, "IN"))
        values.append(self.values)
        return True

    def columns(self) -> Iterable[Column]:
        return (self.column,)


@dataclass(frozen=True, slots=True, eq=False)
class Like(Condition):
    column: Column
    text: str
    before: str
    after: str
    # Letters compare without case (`icontains`, `istarts_with`).
    fold: bool = False

    def render(self, place: Place) -> str:
        operator = "ILIKE" if self.fold else "LIKE"
        if self.text is Given:
            # The database puts the backslashes in, because the text comes with each request.
            text = f"{place(Given)}::text"
            for special in ("\\", "%", "_"):
                text = f"replace({text}, '{special}', '\\{special}')"
            return f"\"{self.column.name}\" {operator} '{self.before}' || {text} || '{self.after}'"
        return f'"{self.column.name}" {operator} {place(self._pattern())}'

    def _pattern(self) -> str:
        # In a pattern these three have a meaning.
        text = self.text.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        return self.before + text + self.after

    def outline(self, key: list[Any], values: list[Any]) -> bool:
        if self.text is Given:
            return False
        key.append((self.column.name, "ILIKE" if self.fold else "LIKE"))
        values.append(self._pattern())
        return True

    def columns(self) -> Iterable[Column]:
        return (self.column,)


def words_of(text: str) -> list[str]:
    """The words that a search compares: letters and digits, without case."""
    return _WORD.findall(text.lower())


def search_vector(column: str) -> str:
    """PostgreSQL's words of a column, for the query and its index alike. Without the
    signs first, or it keeps addresses, numbers and dates as one word."""
    return f"to_tsvector('simple', regexp_replace({column}, '[[:punct:]]+', ' ', 'g'))"


@dataclass(frozen=True, slots=True, eq=False)
class Search(Condition):
    column: Column
    words: tuple[str, ...]
    ranked: bool = False

    def render(self, place: Place) -> str:
        if not self.words:
            return "FALSE"
        return f"{self._vector()} @@ {self._query(place)}"

    def rank(self, place: Place) -> str:
        return f"ts_rank({self._vector()}, {self._query(place)}) DESC"

    def _vector(self) -> str:
        return search_vector(f'"{self.column.name}"')

    def _query(self, place: Place) -> str:
        return f"plainto_tsquery('simple', {place(' '.join(self.words))})"

    def columns(self) -> Iterable[Column]:
        return (self.column,)


def searches(condition: Condition) -> Iterable[Search]:
    """Every search inside a condition."""
    match condition:
        case Search():
            yield condition
        case Both(left=left, right=right):
            yield from searches(left)
            yield from searches(right)
        case Not(inner=inner):
            yield from searches(inner)


def _ranked(conditions: Iterable[Condition]) -> Iterable[Search]:
    """The ranked searches that every row must fit."""
    for condition in conditions:
        match condition:
            case Search(ranked=True, words=words) if words:
                yield condition
            case Both(left=left, word="AND", right=right):
                yield from _ranked((left, right))


@dataclass(frozen=True, slots=True, eq=False)
class Both(Condition):
    left: Condition
    word: str
    right: Condition

    def render(self, place: Place) -> str:
        return f"({self.left.render(place)} {self.word} {self.right.render(place)})"

    def outline(self, key: list[Any], values: list[Any]) -> bool:
        key.append(self.word)
        return self.left.outline(key, values) and self.right.outline(key, values)

    def columns(self) -> Iterable[Column]:
        return (*self.left.columns(), *self.right.columns())


@dataclass(frozen=True, slots=True, eq=False)
class Not(Condition):
    inner: Condition

    def render(self, place: Place) -> str:
        # NULL means "unknown" in SQL, and "not unknown" is unknown again.
        return f"({self.inner.render(place)}) IS NOT TRUE"

    def outline(self, key: list[Any], values: list[Any]) -> bool:
        key.append("NOT")
        return self.inner.outline(key, values)

    def columns(self) -> Iterable[Column]:
        return self.inner.columns()


@dataclass(frozen=True, slots=True, eq=False)
class Filter:
    """What a client may ask for with `?name=`."""

    name: str
    by: "Column | Condition | Through | bool"


@dataclass(frozen=True, slots=True, eq=False)
class Select[M: "Model"]:
    """A query for the rows of one model. Every step returns a new one. Nothing
    happens before `db.all`, `db.first` or `db.count` gets it."""

    model: type[M]
    conditions: tuple[Condition, ...] = ()
    sorts: tuple[Sort, ...] = ()
    most: int | None = None
    route: RouteMark = RouteMark()
    # Set by `.page()`: the rows when the client does not say, and the most.
    size: int | None = None
    largest: int | None = None
    filters: "tuple[Filter, ...]" = ()
    shown: tuple[Column, ...] = ()
    # Set by `.lock()`: "FOR UPDATE", and what to do with locked rows.
    locking: str | None = None
    # Set by `.get()`, `.create()`, `.update()` or `.delete()`: a route for one
    # row, and the fields that a client may send.
    action: str | None = None
    writes: tuple[Column, ...] = ()
    # Set by `.get(View)`: the class of the row with its children.
    view: type | None = None

    def _changed(self, **changes: Any) -> "Select[M]":
        """A copy with some fields changed. It gives what dataclasses.replace
        gives, without the constructor run on every query step."""
        new = object.__new__(type(self))
        for name in _SELECT_FIELDS:
            value = changes[name] if name in changes else getattr(self, name)
            object.__setattr__(new, name, value)
        return new

    def where(self, *conditions: "Condition | bool") -> "Select[M]":
        """Only rows for which all of these are true."""
        found = tuple(map(_condition, conditions))
        for condition in found:
            self._own(condition.columns())
            if sum(search.ranked and bool(search.words) for search in searches(condition)) > len([*_ranked((condition,))]):
                raise TypeError("a ranked search cannot stand inside | or ~, only next to other conditions")
        return self._changed(conditions=self.conditions + found)

    def order(self, *columns: "Sort | Column") -> "Select[M]":
        """Sorted by these, the first one counts most: `.order(Order.created.desc())`."""
        found = tuple(column.asc() if isinstance(column, Column) else column for column in columns)
        self._own(sort.column for sort in found)
        return self._changed(sorts=self.sorts + found)

    def newest(self) -> "Select[M]":
        """The row that was stored last comes first."""
        return self.order(self._age().desc())

    def oldest(self) -> "Select[M]":
        """The row that was stored first comes first."""
        return self.order(self._age().asc())

    def limit(self, rows: int) -> "Select[M]":
        """At most so many rows."""
        if self.size is not None:
            raise TypeError("a page has no limit. The client says how many rows it wants")
        return self._changed(most=_rows(rows, "a limit"))

    def page(self, size: int, most: int | None = None) -> "Select[M]":
        """Makes it a route that the engine answers without Python, when it
        stands in a unit: `recent = query(Order).newest().page(20, most=100)`.

        The client asks for `limit` rows, from 1 to `most`, and gets `size`
        when it does not say. The answer is `{"rows": [...], "next_cursor":
        ...}`, and `?cursor=` with that text gives the rows after them. The
        path comes from the name, as for `@query`."""
        if self.most is not None:
            raise TypeError("a page has no limit. The client says how many rows it wants")
        if self.action is not None:
            raise TypeError(f"a query is one route: it has .{self.action}() already")
        size = _rows(size, "a page size")
        largest = size if most is None else _rows(most, "the most rows of a page")
        if largest < size:
            raise ValueError(f"most={largest} is less than the page size {size}")
        return self._changed(size=size, largest=largest)

    def get(self, view: type | None = None) -> "Select[M]":
        """Makes it a route for one row, which the engine answers without
        Python when it stands in a unit: `one = query(Order).get()` serves
        `GET /orders/{id}` with the row, or 404. Its `.where(...)` must fit too.

        `query(Order).get(OrderFull)` answers with the row and its children, in
        one query. See `vector2.data.view` for how the class names them."""
        return self._row("get", ())._changed(view=view)

    def create(self, *columns: Column) -> "Select[M]":
        """A route that stores a new row, without Python: `POST /orders` with
        a JSON body of these fields, `query(Order).create(Order.name)`. The
        others get their default. Answers with the row as it is stored."""
        return self._row("create", columns)

    def update(self, *columns: Column) -> "Select[M]":
        """A route that changes these fields of one row, without Python:
        `PATCH /orders/{id}`. A field that the body leaves out stays as it is.
        A model with `version()` needs the version that the client read."""
        return self._row("update", columns)

    def delete(self) -> "Select[M]":
        """A route that deletes one row, without Python: `DELETE /orders/{id}`.
        A soft-delete model keeps the row and marks it."""
        return self._row("delete", ())

    def _row(self, action: str, columns: tuple[Column, ...]) -> "Select[M]":
        if self.action is not None or self.size is not None:
            raise TypeError(f"a query is one route: it has .{self.action or 'page'}() already")
        self._own(columns)
        return self._changed(action=action, writes=columns)

    def filter(self, *columns: Column, **named: "Condition | Through | bool") -> "Select[M]":
        """Lets the client ask only for rows with a value: `?state=open`.

        A filter with a name can be any condition. `Given` is the value that
        the client sends, and it has the rules of the field:

            .filter(
                Task.state,
                before=Task.due < Given,
                q=Task.title.icontains(Given) | Task.notes.icontains(Given),
                label=Through(TaskLabel.task_id, TaskLabel.label_id),
            )

        A text to search for has 1 to 100 characters. `Through` finds the rows
        that a link table connects with that key."""
        self._own(columns)
        found = [Filter(column.name, column) for column in columns]
        for name, by in named.items():
            if isinstance(by, Condition):
                self._own(by.columns())
            found.append(Filter(name, by))
        return self._changed(filters=self.filters + tuple(found))

    def only(self, *columns: Column) -> "Select[M]":
        """The answer of a page has only these fields."""
        self._own(columns)
        return self._changed(shown=self.shown + columns)

    def lock(self, *, nowait: bool = False, skip_locked: bool = False) -> "Select[M]":
        """Locks the rows until the transaction ends, so nobody else can
        change them meanwhile. Who wants them too waits, or with `nowait`
        gets `Conflict` at once. With `skip_locked` locked rows are left out,
        which suits a queue of work."""
        if nowait and skip_locked:
            raise TypeError("choose nowait or skip_locked, not both")
        if self.size is not None:
            raise TypeError("a page cannot lock rows")
        rest = " NOWAIT" if nowait else " SKIP LOCKED" if skip_locked else ""
        return self._changed(locking="FOR UPDATE" + rest)

    def _age(self) -> Column:
        key = self.model.__vector_model__.key
        if key.sql_type == "text":
            raise TypeError(
                f"the key of {self.model.__name__} says nothing about its age. Use .order(...)"
            )
        return getattr(self.model, key.name)

    def _own(self, columns: Iterable[Column]) -> None:
        for column in columns:
            if column.model is not self.model:
                raise TypeError(f"{column!r} does not belong to {self.model.__name__}. Use db.sql")
            if self.model.__vector_model__.columns[column.name].encrypted:
                raise TypeError(f"{column!r} is Encrypted(), so no query can compare, sort, filter or pick it")

    def rows_sql(self, place: Place, most: int) -> str:
        meta = self.model.__vector_model__
        names = [f'"{sort.column.name}"{" DESC" if sort.down else ""}' for sort in self.all_sorts()]
        lock = f" {self.locking}" if self.locking else ""
        where = self._where(place)
        names = [search.rank(place) for search in self.ranked()] + names
        return (
            f'SELECT {meta.names} FROM "{meta.table}"{where} '
            f"ORDER BY {', '.join(names)} LIMIT {place(most)}{lock}"
        )

    def ranked(self) -> "list[Search]":
        """The searches that sort the rows by how well they fit."""
        return list(_ranked(self.conditions))

    def all_sorts(self) -> list[Sort]:
        """The sorts, and the key at the end, so that rows that are equal
        otherwise always come in the same order. It goes the way of the last."""
        key = self.model.__vector_model__.key.name
        sorts = list(self.sorts)
        if not any(sort.column.name == key for sort in sorts):
            sorts.append(Sort(getattr(self.model, key), bool(sorts) and sorts[-1].down))
        return sorts

    def count_sql(self, place: Place) -> str:
        table = self.model.__vector_model__.table
        return f'SELECT count(*) AS "count" FROM "{table}"{self._where(place)}'

    def counts_sql(self, place: Place, parts: tuple[Condition, ...]) -> str:
        """The number of rows, then one number for each of `parts`."""
        counts = [f'count(*) FILTER (WHERE {part.render(place)}) AS "n{i}"' for i, part in enumerate(parts, 1)]
        table = self.model.__vector_model__.table
        return f'SELECT {", ".join(['count(*) AS "n0"', *counts])} FROM "{table}"{self._where(place)}'

    def _where(self, place: Place) -> str:
        if not self.conditions:
            return ""
        return " WHERE " + " AND ".join(condition.render(place) for condition in self.conditions)


_SELECT_FIELDS = tuple(field.name for field in dataclasses.fields(Select))


def _rows(rows: object, what: str) -> int:
    if type(rows) is not int or not 1 <= rows <= MAX_ROWS:
        raise ValueError(f"{what} is from 1 to {MAX_ROWS}, not {rows!r}")
    return rows


def _condition(value: object) -> Condition:
    if not isinstance(value, Condition):
        raise TypeError(f"{value!r} is not a condition, such as Order.quantity >= 5")
    return value
