"""The plan and the catalog as the tuples that the Rust runner reads (stage3.md).

A node is a tuple: the variant name as text, then its fields in the order of the
Rust declaration. A struct is a tuple of its fields, without a name. An id is an
int. An Option is None or the value. A Vec is a tuple. A unit variant is only its
text. A constant list is ("list", items) inside a Datum; a Rust `Catalog` is a
struct with one field, so it is `(models,)`. `All` and `Any` keep their parts
in one tuple: ("all", (a, b)). Ids are per database: one catalog, shared by its plans."""

from typing import Any

from vector2.db import cells, steps as s
from vector2.db.model import decl_of
from vector2.db.schema import SORTED, ModelSpec, spec_of
from vector2.db.values import Arg, CallerValue, ColumnOf, Const, Counted, Item, Math, Now, Row
from vector2.db.values import Value as Val

_SIGN = {
    "equal": "equal",
    "not_equal": "not_equal",
    "less": "less",
    "less_equal": "less_equal",
    "greater": "greater",
    "greater_equal": "greater_equal",
}
_MATH = {"add": "add", "sub": "sub", "mul": "mul"}
_SUM = {"count": "count", "count_distinct": "count_distinct", "sum": "sum", "average": "average",
        "least": "least", "most": "most"}


class Ids:
    """The ids of the models and of their fields for one database. Models that a
    `Ref` points to join the catalog too, so the catalog is closed under references."""

    def __init__(self) -> None:
        self._ids: dict[type, int] = {}
        self._specs: list[ModelSpec] = []
        # The models that the plan being encoded uses; the caller clears it before each plan.
        self.seen: set[type] = set()

    def of(self, cls: type) -> int:
        self.seen.add(cls)
        found = self._ids.get(cls)
        if found is None:
            found = len(self._specs)
            self._ids[cls] = found
            self._specs.append(spec_of(cls))
        return found

    def field(self, cls: type, name: str) -> int:
        self.seen.add(cls)
        for index, found in enumerate(spec_of(cls).fields):
            if found.name == name:
                return index
        raise TypeError(f"{cls.__name__} has no field {name}")

    def classes(self) -> tuple[type, ...]:
        """The models of the catalog, in the order of their ids."""
        return tuple(self._ids)

    def has(self, cls: type) -> bool:
        """Whether the catalog has the model already."""
        return cls in self._ids

    def catalog(self) -> tuple[Any, ...]:
        """The models, each with its fields; made after the plans, so every Ref is in it."""
        models: list[tuple[Any, ...]] = []
        index = 0
        while index < len(self._specs):
            models.append(self._model(self._specs[index]))
            index += 1
        return (tuple(models),)

    def marks(self) -> tuple[Any, ...]:
        """`(model, field, word, erase, reason)` of every mark of personal data; call
        it after `catalog`."""
        return tuple(
            (model, place, *mark)
            for model, spec in enumerate(self._specs)
            for place, found in enumerate(spec.fields)
            for mark in found.marks
        )

    def audited(self) -> tuple[int, ...]:
        """The models with `audit=True`; call it after `catalog`."""
        return tuple(model for model, spec in enumerate(self._specs) if decl_of(spec.cls).audit)

    def _model(self, spec: ModelSpec) -> tuple[Any, ...]:
        def optional(name: str | None) -> int | None:
            return None if name is None else self.field(spec.cls, name)

        fields = tuple(self._field(spec, found) for found in spec.fields)
        # The hash column of each `Encrypted(search=True)`, after the columns of the
        # class, so no field number changes: a nullable text with an index.
        hashes = tuple(f"{found.name}_blind" for found in spec.fields if found.search)
        beside = tuple(
            (name, "text", True, None, None, None, False, False, None, 0) for name in hashes
        )
        # Then the sort column of each `Sorted()`, the same, and made by the engine.
        orders = tuple(f"{found.name}{SORTED}" for found in spec.fields if found.sorted)
        beside += tuple((name, "text", True, "sorted", None, None, False, False, None, 0) for name in orders)
        lead = () if spec.tenant is None else (self.field(spec.cls, spec.tenant),)
        indexed = tuple((*lead, len(fields) + place) for place in range(len(hashes) + len(orders)))
        return (
            spec.name,
            spec.table,
            fields + beside,
            self.field(spec.cls, spec.key),
            optional(spec.tenant),
            optional(spec.deleted),
            optional(spec.version),
            tuple((tuple(self.field(spec.cls, name) for name in names), across)
                  for names, across in spec.unique),
            tuple(tuple(self.field(spec.cls, name) for name in names) for names in spec.index) + indexed,
        )

    def _field(self, spec: ModelSpec, found: Any) -> tuple[Any, ...]:
        refers = None
        if found.refers is not None:
            refers = (self.of(found.refers), found.on_delete)
        return (
            found.name,
            found.kind,
            found.nullable,
            found.made,
            None if found.default is None else cells.datum(found.default),
            refers,
            found.encrypted,
            found.searchable,
            found.shape,
            found.max_bytes,
        )


def uses_tenant(ids: Ids) -> bool:
    """Whether the models used by the plan just encoded have a tenant: then a request needs one."""
    return any(spec_of(cls).tenant is not None for cls in ids.seen)


def plan(value: s.Plan, ids: Ids) -> tuple[Any, ...]:
    """The plan of one `@db` function: (name, steps, answer)."""
    return (value.name, tuple(_step(step, ids) for step in value.steps), _answer(value.answer, ids))


def _value(value: Val, ids: Ids) -> Any:
    if isinstance(value, Const):
        return ("const", cells.datum(value.value))
    if isinstance(value, Arg):
        return ("arg", value.index, tuple(value.path))
    if isinstance(value, Row):
        return ("row", value.step, ids.field(value.model, value.name))
    if isinstance(value, Counted):
        return ("counted", value.step)
    if isinstance(value, Now):
        return "now"
    if isinstance(value, CallerValue):
        return ("caller", value.part)
    if isinstance(value, Item):
        return ("item", tuple(value.path))
    if isinstance(value, ColumnOf):
        return ("column", ids.field(value.model, value.name))
    if isinstance(value, Math):
        return ("math", _MATH[value.op], _value(value.left, ids), _value(value.right, ids))
    raise TypeError(f"{type(value).__name__} is not a plan value")


def _cond(cond: s.Cond, ids: Ids) -> Any:
    if isinstance(cond, s.Compare):
        return ("compare", ids.field(cond.model, cond.name), _SIGN[cond.sign], _value(cond.value, ids))
    if isinstance(cond, s.Within):
        return ("in", ids.field(cond.model, cond.name), _value(cond.values, ids))
    if isinstance(cond, s.InRows):
        return ("in_rows", ids.field(cond.model, cond.name), ids.of(cond.sub_model),
                ids.field(cond.sub_model, cond.take), _conds(cond.wheres, ids))
    if isinstance(cond, s.Text):
        return (cond.kind, ids.field(cond.model, cond.name), _value(cond.value, ids))
    if isinstance(cond, s.All):
        return ("all", _conds(cond.parts, ids))
    if isinstance(cond, s.AnyOf):
        return ("any", _conds(cond.parts, ids))
    if isinstance(cond, s.Not):
        return ("not", _cond(cond.part, ids))
    if isinstance(cond, s.Given):
        return ("given", _value(cond.arg, ids), _cond(cond.part, ids))
    raise TypeError(f"{type(cond).__name__} is not a condition")


def condition(cond: s.Cond, ids: Ids) -> Any:
    """One condition outside a plan, such as that of a row rule."""
    return _cond(cond, ids)


def _conds(conds: tuple[s.Cond, ...], ids: Ids) -> tuple[Any, ...]:
    return tuple(_cond(cond, ids) for cond in conds)


def _test(test: s.Test, ids: Ids) -> Any:
    if isinstance(test, s.Holds):
        return ("compare", _value(test.left, ids), _SIGN[test.sign], _value(test.right, ids))
    if isinstance(test, s.All):
        return ("all", tuple(_test(part, ids) for part in test.parts))
    if isinstance(test, s.AnyOf):
        return ("any", tuple(_test(part, ids) for part in test.parts))
    if isinstance(test, s.Not):
        return ("not", _test(test.part, ids))
    raise TypeError(f"{type(test).__name__} is not a check")


def _sets(sets: tuple[tuple[str, Val], ...], model: type, ids: Ids) -> tuple[Any, ...]:
    return tuple((ids.field(model, name), _value(value, ids)) for name, value in sets)


def _orders(orders: tuple[s.Order, ...], model: type, ids: Ids) -> tuple[Any, ...]:
    return tuple((ids.field(model, order.name), order.down) for order in orders)


def _step(step: s.Step, ids: Ids) -> Any:
    if isinstance(step, s.Get):
        return ("get", ids.of(step.model), _value(step.key, ids), step.lock)
    if isinstance(step, s.Find):
        limit = None if step.limit is None else _value(step.limit, ids)
        return ("find", ids.of(step.model), _conds(step.wheres, ids), _orders(step.order, step.model, ids),
                limit, step.lock)
    if isinstance(step, s.Count):
        return ("count", ids.of(step.model), _conds(step.wheres, ids))
    if isinstance(step, s.Add):
        each = None if step.each is None else _value(step.each, ids)
        return ("add", ids.of(step.model), _sets(step.sets, step.model, ids), each)
    if isinstance(step, s.Change):
        return ("change", ids.of(step.model), _conds(step.wheres, ids), _sets(step.sets, step.model, ids))
    if isinstance(step, s.Put):
        on = tuple(ids.field(step.model, name) for name in step.on)
        return ("put", ids.of(step.model), _sets(step.sets, step.model, ids), on, ())
    if isinstance(step, s.Remove):
        return ("remove", ids.of(step.model), _conds(step.wheres, ids))
    if isinstance(step, s.Save):
        version = None if step.version is None else _value(step.version, ids)
        return ("save", ids.of(step.model), _value(step.key, ids), _sets(step.sets, step.model, ids), version)
    if isinstance(step, s.SetMany):
        return ("set_many", ids.of(step.model), _value(step.each, ids), _value(step.key, ids),
                _sets(step.sets, step.model, ids))
    if isinstance(step, s.Check):
        return ("check", _test(step.test, ids), (step.refusal.code, step.refusal.message))
    if isinstance(step, s.Group):
        measures = tuple((_SUM[measure.kind], None if measure.column is None
                          else ids.field(step.model, measure.column)) for measure in step.measures)
        limit = None if step.limit is None else _value(step.limit, ids)
        return ("group", ids.of(step.model), _conds(step.wheres, ids),
                tuple(ids.field(step.model, name) for name in step.by), measures, tuple(step.order), limit)
    if isinstance(step, s.Page):
        return ("page", ids.of(step.model), _conds(step.wheres, ids), _orders(step.order, step.model, ids),
                _value(step.size, ids), _value(step.cursor, ids))
    raise TypeError(f"{type(step).__name__} is not a step")


def _answer(answer: s.Answer, ids: Ids) -> Any:
    if isinstance(answer, s.Nothing):
        return "nothing"
    if isinstance(answer, s.Scalar):
        return ("value", _value(answer.value, ids))
    if isinstance(answer, s.Rows):
        return ("rows", answer.step, _fields(answer.model, answer.fields, ids))
    if isinstance(answer, s.Paged):
        fields = _fields(answer.model, answer.fields, ids)
        if answer.into is None:
            return ("page", answer.step, fields)
        return ("page_as", answer.step, fields, answer.into.items, answer.into.next)
    if isinstance(answer, s.Column):
        return ("column", answer.step, ids.field(answer.model, answer.name))
    if isinstance(answer, s.Grouped):
        return ("groups", answer.step, tuple(answer.names))
    if isinstance(answer, s.Object):
        return ("object", tuple((name, _answer(part, ids)) for name, part in answer.parts))
    if isinstance(answer, s.ListOf):
        return ("list", tuple(_answer(item, ids) for item in answer.items))
    raise TypeError(f"{type(answer).__name__} is not an answer")


def _fields(model: type, names: tuple[str, ...], ids: Ids) -> tuple[Any, ...]:
    return tuple((name, ids.field(model, name)) for name in names)
