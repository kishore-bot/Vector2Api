"""SQL written by hand, as a t-string."""

import re
from string.templatelib import Interpolation, Template

from vector2.data.model import meta_of, quoted
from vector2.data.select import Column, Place


NO_CLASS = (
    'say which class the rows are: db.sql(t"SELECT ...", Order). Use a Model, or a @dataclass '
    "whose fields have the names of the columns. Only a write without RETURNING needs none"
)


def _plain_class(into: type | None) -> None:
    """A row read by hand is not opened, so it must not look like an opened one."""
    meta = vars(into).get("__vector_model__") if isinstance(into, type) else None
    if meta is not None and meta.encrypted:
        raise TypeError(f"db.sql cannot open the Encrypted() fields of {into.__name__}. Read them with db.all")


def _written(statement: object, place: Place) -> str:
    if not isinstance(statement, Template):
        raise TypeError('write the SQL as a t-string: db.sql(t"SELECT ... {value}")')
    parts = []
    for part in statement:
        if not isinstance(part, Interpolation):
            parts.append(part)
            continue
        if part.conversion or part.format_spec:
            raise TypeError(f"{{{part.expression}}}: a value for SQL takes no ! or :")
        value = part.value
        if isinstance(value, Template):
            parts.append(_written(value, place))
        elif isinstance(value, Column):
            parts.append(f"{quoted(meta_of(value.model).table)}.{quoted(value.name)}")
        elif isinstance(value, type):
            parts.append(quoted(meta_of(value).table))
        else:
            parts.append(place(value))
    return "".join(parts)


def _raw_update_hint(text: str) -> str:
    """What to write instead of a raw UPDATE with SET, which the models do not check."""
    if re.match(r"\s*UPDATE\b", text, re.IGNORECASE) and re.search(r"\bSET\b", text, re.IGNORECASE):
        return (" A raw UPDATE with SET changes columns the models do not check. "
                "Write db.update(row, field=value), or db.change(Model, key, Model.field.increment()).")
    return ""
