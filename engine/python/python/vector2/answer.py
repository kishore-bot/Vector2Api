"""What a route answers when it works: the status, its headers, and the form
around the data. Only values; the engine reads them once, at the start.

    @command(path="/", success=Created("/tasks/{id}", message="Task added"))
    async def add(self, new: NewTask) -> TaskOut: ...
"""

from dataclasses import dataclass
from typing import Annotated

__all__ = ["Accepted", "Created", "Header", "IsSuccess", "MessageText", "NoContent", "Ok", "Plain", "Wrapped"]


@dataclass(frozen=True, slots=True)
class Header:
    """One fixed header of an answer: `Header("Cache-Control", "no-store")`."""

    name: str
    value: str


@dataclass(frozen=True, slots=True)
class Ok:
    """200, the default. `message` stands in the wrapper of a wrapped route."""

    message: str | None = None
    headers: tuple[Header, ...] | list[Header] = ()


@dataclass(frozen=True, slots=True)
class Created:
    """201. `location` becomes the `Location` header; each `{name}` in it is a part
    of the route's path or a field of the answer."""

    location: str | None = None
    message: str | None = None
    headers: tuple[Header, ...] | list[Header] = ()


@dataclass(frozen=True, slots=True)
class Accepted:
    """202: the work is taken on and not done yet."""

    message: str | None = None
    headers: tuple[Header, ...] | list[Header] = ()


@dataclass(frozen=True, slots=True)
class NoContent:
    """204: no body. The method returns `None`."""

    headers: tuple[Header, ...] | list[Header] = ()


@dataclass(frozen=True, slots=True)
class IsSuccess:
    """Marks the field of a wrapper that says whether it worked."""


@dataclass(frozen=True, slots=True)
class MessageText:
    """Marks the field of a wrapper that holds the message."""


@dataclass
class Wrapped[T]:
    """`{"success": true, "message": "OK", "data": ...}` around every answer, also
    around errors, which have `error` in place of `data`. An own wrapper is a
    dataclass like this one, with one field of the type `T`."""

    success: Annotated[bool, IsSuccess()]
    message: Annotated[str, MessageText()]
    data: T


class Plain:
    """The answer as it is, without a wrapper: `@query(answer=Plain)`."""
