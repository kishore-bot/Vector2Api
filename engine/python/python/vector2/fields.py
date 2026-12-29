"""Rules for a type, written inside `Annotated`. They only hold the numbers:
the engine reads them once and does the checks."""

from base64 import urlsafe_b64decode
from dataclasses import dataclass
from datetime import timedelta
from typing import Annotated, Literal

# One class for a header of a request and of an answer.
from vector2.answer import Header


@dataclass(frozen=True, slots=True)
class Range:
    """Limits of an `int`, `float` or `timedelta`: `Annotated[int, Range(1, 100)]`,
    `Range(min=timedelta(0))`. Leave one side out for no limit: `Range(min=1)`."""

    min: int | float | timedelta | None = None
    max: int | float | timedelta | None = None


@dataclass(frozen=True, slots=True)
class MinLen:
    """Shortest `str` in characters, or fewest items of a list."""

    min: int


@dataclass(frozen=True, slots=True)
class MaxLen:
    """Longest `str` in characters, or most items of a list. Without it a `str`
    may have 4096 characters and a list 1000 items. `bytes` must have it: it is
    the most bytes."""

    max: int


def bytes_of_text(text: str) -> bytes:
    """The `bytes` of a request value. The engine has checked the base64url text
    and its size before this runs."""
    return urlsafe_b64decode(text + "=" * (-len(text) % 4))


@dataclass(frozen=True, slots=True)
class Pattern:
    """A `str` must match this regular expression as a whole:
    `Annotated[str, Pattern(r"[A-Z]{3}-[0-9]+")]`. It never backtracks, so it
    has no look-around."""

    regex: str


@dataclass(frozen=True, slots=True, init=False)
class Schemes:
    """A `str` must be a URL with one of these schemes:
    `Annotated[str, Schemes("https")]`."""

    names: tuple[str, ...]

    def __init__(self, *names: str):
        object.__setattr__(self, "names", names)


@dataclass(frozen=True, slots=True)
class EmailRule:
    """The rule behind `Email`."""


Email = Annotated[str, EmailRule()]
"""An e-mail address in ASCII, at most 254 characters: `email: Email`."""
Url = Annotated[str, Schemes("http", "https")]
"""An `http` or `https` URL, at most 2048 characters: `website: Url`."""


@dataclass(frozen=True, slots=True)
class Cookie:
    """The parameter comes from a cookie:
    `theme: Annotated[Literal["light", "dark"], Cookie("theme")] = "light"`.
    Without a name it is that of the parameter."""

    name: str | None = None


@dataclass(frozen=True, slots=True)
class Query:
    """The parameter comes from the query string:
    `tag: Annotated[list[str], Query()]` reads `?tag=a&tag=b`, and
    `filters: Annotated[TaskFilter, Query()]` reads each field of a dataclass."""


@dataclass(frozen=True, slots=True)
class Json:
    """The name of a field in JSON and in the query:
    `first_name: Annotated[str, Json("givenName")]`. It wins over `json_names`."""

    name: str


@dataclass(frozen=True, slots=True)
class Named:
    """Picks one provider when several give the same type:
    `reports: Annotated[Pool, Named("reports")]`."""

    name: str


@dataclass(frozen=True, slots=True)
class Rate:
    """Requests allowed for each caller in one window, which begins with the
    first request."""

    requests: int
    per: Literal["second", "minute", "hour"] = "minute"


@dataclass(frozen=True, slots=True)
class AdaptiveLimit:
    """How many requests a route takes at once. The number moves between the two
    bounds, so that a handler answers within `target_ms` milliseconds."""

    minimum: int
    maximum: int
    target_ms: int
