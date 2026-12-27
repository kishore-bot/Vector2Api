"""The words that write or decide: add, change, set_many, remove, save, check, optional.
Each one records a step (or a condition) at startup. A write records no value
except through `add`, which returns the new row."""

import dataclasses
import typing
from typing import Any, overload

from vector2.db import conditions as c
from vector2.db import lower, steps as s
from vector2.db.kinds import kind_and_nullable
from vector2.db.model import Model, decl_of
from vector2.db.recorder import current
from vector2.db.schema import spec_of
from vector2.db.standins import ListStand, RecordStand, RowsRef, RowStand, plain
from vector2.db.words_read import Where


@overload
def add[M: Model](row: M) -> M: ...
@overload
def add[M: Model](rows: list[M]) -> list[M]: ...
def add(rows: Any) -> Any:
    """Stores a new row: `add(Task(title=new.title))`. Fields that are None get the
    database's default. A list comes from one comprehension over a list argument:
    `add([TaskLabel(task_id=task.id, label_id=n) for n in new.label_ids])`, one row each."""
    recorder = current("add")
    if isinstance(rows, list):
        if len(rows) != 1:
            raise TypeError("add([...]) takes one comprehension over a list argument, such as add([X(...) for n in new.ids])")
        if recorder.iterated is None:
            raise TypeError("add([...]) needs a list argument to loop over, such as add([X(...) for n in new.ids])")
        each, recorder.iterated = recorder.iterated, None
        model = type(rows[0])
        return RowsRef(recorder.add(s.Add(model, _row(model, rows[0]), each)), model)
    if recorder.iterated is not None:
        raise TypeError("a list argument was looped over outside add([...]). Use add([...]) for it")
    if not isinstance(rows, Model):
        raise TypeError("add(...) takes a model object, such as add(Task(title=new.title))")
    model = type(rows)
    return RowStand(recorder.add(s.Add(model, _row(model, rows), None)), model)


def put_new(row: Model) -> None:
    """Adds the row unless one with its key is there, which then stays as it is. No
    error is raised for it, so the transaction goes on; a second writer of the same
    key waits for the first. Not exported: only `once.py` uses it."""
    model = type(row)
    values = _row(model, row)
    current("put_new").add(s.Put(model, values, ("id",)))


def _row(model: type, row: Any) -> tuple[tuple[str, Any], ...]:
    """The fields of a new row. A key, now or version field and the tenant are left out when they
    are None: the database or the server gives them. Any other None is sent as a constant None."""
    decl = decl_of(model)
    values = []
    for found in dataclasses.fields(model):
        name = found.name
        value = getattr(row, name)
        if name == decl.tenant:
            if value is not None:
                raise TypeError(f"add({model.__name__}) cannot set {name}: the server supplies the tenant")
            continue
        # The mark of a deleted row is empty in a new row, and no plan may set it.
        if value is None and (name in decl.made or lower.marks_deleted(model, name)):
            continue
        lower.records_in_order(model, name, value)
        values.append((name, plain(value)))
    return tuple(values)


def set_many(model: type[Model], rows: list[Any]) -> None:
    """Gives many rows each their own values, all or none: `set_many(Task, new.moves)`,
    where `new.moves` is a `list[Move]` and `Move` is a dataclass with the key of
    `Task` and the fields to write, under their names. A row that is not there for
    the caller is NotFound, and nothing changes."""
    recorder = current("set_many")
    decl_of(model)
    example = "such as set_many(Task, new.moves) with moves: list[Move], a dataclass of the key and the fields"
    if not isinstance(rows, ListStand) or not isinstance(rows._item, RecordStand):
        raise TypeError(f"set_many takes its rows from one list argument of a dataclass, {example}")
    row, given = rows._item, rows._item._cls
    if issubclass(given, Model):
        raise TypeError(
            f"set_many({model.__name__}, ...) got rows of the model {given.__name__}, which would write every field. "
            f"Give a dataclass with the key and only the fields to write, {example}"
        )
    spec = spec_of(model)
    names = [found.name for found in dataclasses.fields(given)]
    if spec.key not in names:
        raise TypeError(f"set_many({model.__name__}, ...): {given.__name__} needs the field {spec.key}, the key of the row")
    values = {}
    for name in names:
        _fits_column(model, spec, given, name)
        if name != spec.key:
            values[name] = getattr(row, name)
    if not values:
        raise TypeError(f"set_many({model.__name__}, ...): {given.__name__} has no field to write beside {spec.key}")
    recorder.add(s.SetMany(model, rows._v, getattr(row, spec.key)._v, lower.sets("set_many", model, values)))


def _fits_column(model: type, spec: Any, given: type, name: str) -> None:
    """A list of rows is not checked value by value in the engine, so the class of
    the rows must have the kind of each column already."""
    here = f"{given.__name__}.{name}"
    if name not in {found.name for found in spec.fields}:
        raise TypeError(f"set_many({model.__name__}, ...): {here} is not a field of {model.__name__}")
    column = spec.field(name)
    kind, nullable = kind_and_nullable(typing.get_type_hints(given, include_extras=True)[name], here)
    # A UUID key or link may come as text, and a whole number fits a float.
    fits = kind == column.kind or (column.kind, kind) in (("uuid", "text"), ("float", "int"))
    if not fits:
        raise TypeError(f"set_many({model.__name__}, ...): {here} is {kind}, but {model.__name__}.{name} is {column.kind}")
    if nullable and not column.nullable:
        raise TypeError(f"set_many({model.__name__}, ...): {here} may be None, but {model.__name__}.{name} may not")


def change(model: type[Model], *, where: Where = (), **values: Any) -> None:
    """Changes the fields of every row that matches. `position=Task.position - 1` uses the column itself."""
    recorder = current("change")
    decl_of(model)
    recorder.add(s.Change(model, lower.where("change", model, where), lower.sets("change", model, values)))


def remove(model: type[Model], *, where: Where = ()) -> None:
    """Deletes the rows that match. A model with `Deleted` only sets its time."""
    recorder = current("remove")
    decl_of(model)
    recorder.add(s.Remove(model, lower.where("remove", model, where)))


def save(model: type[Model], key: object, *, version: object = None, **changes: Any) -> None:
    """Stores the given fields of the row with this key. With `version=` it is refused
    (Conflict) when the row changed since that version."""
    recorder = current("save")
    if version is not None and "version" not in decl_of(model).made.values():
        raise TypeError(f"save({model.__name__}) got version=, but {model.__name__} has no version() field")
    recorder.add(
        s.Save(
            model,
            plain(key),
            lower.sets("save", model, changes),
            None if version is None else plain(version),
        )
    )


def check(condition: Any, error: BaseException) -> None:
    """Refuses with `error` (a vector2 error class) when `condition` is false. The condition
    compares values: a field of an earlier row, an argument, or a constant."""
    recorder = current("check")
    recorder.add(s.Check(lower.holds("check", condition), lower.refusal(error)))


def optional(condition: c.Condition) -> c.Condition:
    """A condition that is left out when its one argument is None:
    `optional(Task.status == status)`."""
    if not isinstance(condition, c.Condition):
        raise TypeError("optional(...) takes a condition, such as optional(Task.status == status)")
    return c.Optional(condition)
