"""Reads the marks of the models, and refuses the app when they are not enough
to erase a person completely."""

from dataclasses import dataclass
from typing import Any

from vector2.core.errors import DatabaseError, Invalid, StartupError
from vector2.core.types import hints
from vector2.data.model import ColumnMeta, Meta, Model, _rules, meta_of
from vector2.data.port.rules import check_value
from vector2.userdata.marks import Personal, PersonalKey

_USER_KINDS = ("text", "bigint", "uuid")


@dataclass(frozen=True, slots=True)
class Link:
    column: str
    # The model whose rows of the person this column points to. None: it holds the user id.
    parent: type[Model] | None


@dataclass(frozen=True, slots=True)
class Table:
    model: type[Model]
    erase: str
    links: tuple[Link, ...]
    # Field and new value, for "blank".
    blanks: tuple[tuple[str, Any], ...]


def plan_of(models: list[type[Model]]) -> tuple[Table, ...]:
    """The tables with personal data, each after the ones that it points to.
    `models` are all models of the app."""
    keys: dict[type, dict[str, PersonalKey]] = {}
    blanks: dict[type, dict[str, Personal]] = {}
    for model in models:
        found = hints(model, model.__name__)
        for name in meta_of(model).columns:
            for rule in _rules(found[name]):
                if rule in (Personal, PersonalKey):
                    raise StartupError(f"{model.__name__}.{name}: write {rule.__name__}() with brackets")
                if isinstance(rule, PersonalKey):
                    keys.setdefault(model, {})[name] = rule
                if isinstance(rule, Personal):
                    blanks.setdefault(model, {})[name] = rule
    if lost := [model for model in blanks if model not in keys]:
        raise StartupError(f"{lost[0].__name__} has a Personal field but no PersonalKey, so nothing says whose "
                           "row it is. Mark the field with the user id")
    tables = {model: _table(model, marks, blanks.get(model, {}), keys) for model, marks in keys.items()}
    for model in models:
        _check_refs(model, tables)
    return _parents_first(tables)


def _table(model: type, marks: dict[str, PersonalKey], fields: dict[str, Personal], keys: dict) -> Table:
    meta, name = meta_of(model), model.__name__
    if meta.tenant_name is None:
        raise StartupError(f"{name} has no tenant, so erasing could not stay inside one. Use tenant=True")
    modes = {mark.erase for mark in marks.values()}
    if None in modes:
        raise StartupError(f'{name} refers to a person. Say what erasing does: PersonalKey(erase="delete"), '
                           '"blank" or "keep"')
    if len(modes) > 1:
        raise StartupError(f"{name}: all its PersonalKey fields need the same erase=")
    (mode,) = modes
    links = []
    for column in marks:
        ref = meta.columns[column].ref
        parent = meta.target(meta.columns[column]).cls if ref else None
        parent = parent if parent in keys else None
        if parent is None and meta.columns[column].sql_type not in _USER_KINDS:
            raise StartupError(f"{name}.{column}: a user id is a str, an int or a UUID")
        if column in meta.encrypted:
            raise StartupError(f"{name}.{column}: rows are found by the user id, so it cannot be Encrypted()")
        links.append(Link(column, parent))
    if (mode == "blank") != bool(fields):
        raise StartupError(f'{name}: erase="blank" empties the Personal fields, so it needs one, and '
                           f'erase="{mode}" has none' if mode == "blank" else
                           f'{name}: Personal fields are emptied only with erase="blank"')
    blanks = tuple((column, _blank(meta, meta.columns[column], mark)) for column, mark in fields.items())
    return Table(model, mode, tuple(links), blanks)


def _blank(meta: Meta, column: ColumnMeta, mark: Personal) -> Any:
    here = f"{meta.cls.__name__}.{column.name}"
    if column.made or column.ref or column.soft or column.name == meta.tenant_name:
        raise StartupError(f"{here} cannot be Personal: the database or a reference needs it")
    value = mark.blank
    if value is None and not column.nullable:
        if column.sql_type != "text":
            raise StartupError(f"{here}: say what to write, such as Personal(blank=0), or add `| None`")
        value = ""
    if value is None:
        return None
    if column.unique:
        raise StartupError(f"{here} is unique, so a second person could not get the same value. Add `| None`")
    try:
        if column.checks:
            check_value(column, value)
    except (Invalid, DatabaseError):
        raise StartupError(f"{here}: {value!r} breaks the limits of the field. Use Personal(blank=...)") from None
    return value


def _check_refs(model: type, tables: dict[type, Table]) -> None:
    """Every reference to a row of a person says what happens to it."""
    meta = meta_of(model)
    mine = tables.get(model)
    declared = {link.column for link in mine.links} if mine else set()
    for column in meta.columns.values():
        if not column.ref or (target := tables.get(meta.target(column).cls)) is None:
            continue
        here = f"{model.__name__}.{column.name}"
        set_null = column.ref.on_delete == "set_null"
        if column.name not in declared:
            if not set_null:
                raise StartupError(f'{here} points to {target.model.__name__}, which is personal data. Add '
                                   'PersonalKey(erase=...) to it, or on_delete="set_null"')
        elif target.erase == "delete" and mine.erase != "delete" and not set_null:
            raise StartupError(f"{here}: {target.model.__name__} rows are deleted, so these cannot stay. Use "
                               'erase="delete", or on_delete="set_null"')


def _parents_first(tables: dict[type, Table]) -> tuple[Table, ...]:
    done: dict[type, Table] = {}

    def add(model: type, above: tuple[type, ...]) -> None:
        if model in above:
            raise StartupError(f"{model.__name__}: PersonalKey references go in a circle. Break it with a "
                               "set_null reference that has no PersonalKey")
        if model in done:
            return
        for link in tables[model].links:
            if link.parent is not None:
                add(link.parent, (*above, model))
        done[model] = tables[model]

    for model in tables:
        add(model, ())
    return tuple(done.values())
