"""The marks on the fields of a model."""

from dataclasses import dataclass
from typing import Any, Literal


@dataclass(frozen=True, slots=True)
class PersonalKey:
    """The field says whose row this is: it holds the user id, or it is a `Ref`
    to a row of that person. `erase` says what `UserData.erase` does with the row:

    "delete" removes it, "blank" empties the `Personal` fields, "keep" leaves it."""

    erase: Literal["delete", "blank", "keep"] | None = None


@dataclass(frozen=True, slots=True)
class Personal:
    """A field that `erase="blank"` empties. `blank` is the new value; without it
    None, or an empty text."""

    blank: Any = None
