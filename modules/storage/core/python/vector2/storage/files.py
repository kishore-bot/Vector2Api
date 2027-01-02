"""The types of storage: a file reference and the expiry words such as "10m".
Declarations only: the work is done in Rust, by the storage module."""

from dataclasses import dataclass

from vector2.errors import Invalid

# The longest a link may live, in seconds (7 days). An entry may set less.
MAX_LINK_SECONDS = 7 * 24 * 3600
_UNITS = {"s": 1, "m": 60, "h": 3600, "d": 86400}


@dataclass(frozen=True, slots=True)
class FileRef:
    """A file of the current tenant, by its path inside the tenant's folder, such as
    `farms/photos/cow.jpg`. Made by `Storage.put` or `Storage.list_files`."""

    path: str


@dataclass(frozen=True, slots=True)
class FileInfo:
    """What `Storage.info` knows of a file without reading it."""

    size: int
    type: str
    etag: str | None


def _digits(text: str) -> bool:
    """Digits that `int` reads, and no more than any allowed time has."""
    return len(text) <= 9 and text.isascii() and text.isdigit()


def seconds_of(expires: str | int) -> int:
    """`"30s"`, `"10m"`, `"2h"`, `"1d"`, or a whole number of seconds. Above 0 and at most a week."""
    if isinstance(expires, bool):
        raise Invalid("expires must be a number of seconds or a text such as \"10m\"")
    if isinstance(expires, int):
        value = expires
    elif isinstance(expires, str) and expires[-1:] in _UNITS and _digits(expires[:-1]):
        value = int(expires[:-1]) * _UNITS[expires[-1]]
    elif isinstance(expires, str) and _digits(expires):
        value = int(expires)
    else:
        raise Invalid("expires must be a number of seconds or a text such as \"10m\"")
    if not 0 < value <= MAX_LINK_SECONDS:
        raise Invalid(f"expires must be above 0 and at most {MAX_LINK_SECONDS} seconds")
    return value
