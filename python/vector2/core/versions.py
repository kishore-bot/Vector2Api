"""API versions per unit: `@versioned(2)` above `@unit` serves the unit at `/v2/...`.

    @versioned(1, deprecated=date(2026, 6, 1), sunset=date(2027, 1, 1))
    @unit
    class Orders:
        ...

A version is a unit-level choice, so every operation of the unit shares it.
Old versions keep their own unit classes, so the code of each version stays
separate. Deprecation and sunset dates go into the OpenAPI document, and
`headers()` builds the `Deprecation` and `Sunset` header values, which
`vector2.web.wiring` adds to the answers of the unit's handlers. Answers that
the engine makes itself, such as 401, do not carry them, and a dated version on
a stream or a route without Python stops the start.
"""

import datetime as dt
lazy import email.utils  # the email package loads only for a Sunset header
import re
from collections.abc import Iterable
from dataclasses import dataclass
from typing import Any

from vector2.core.errors import StartupError
from vector2.core.unit import UNIT_PATH

VERSION_MARK = "__vector_version__"
MAX_VERSION = 99
_VERSIONED_PATH = re.compile(r"/v\d+(?:/|$)")


@dataclass(frozen=True, slots=True)
class VersionInfo:
    """One version of a unit. `deprecated` is the day it was marked old, and
    `sunset` the day it stops working. Both are dates, not times."""

    number: int
    deprecated: dt.date | None = None
    sunset: dt.date | None = None

    def __post_init__(self) -> None:
        if type(self.number) is not int or not 1 <= self.number <= MAX_VERSION:
            raise StartupError(f"a version is a whole number from 1 to {MAX_VERSION}, not {self.number!r}")
        for name in ("deprecated", "sunset"):
            value = getattr(self, name)
            if value is not None and (not isinstance(value, dt.date) or isinstance(value, dt.datetime)):
                raise StartupError(f"{name}= needs a date, such as date(2027, 1, 1)")
        if self.sunset is not None and self.deprecated is None:
            raise StartupError("sunset= needs deprecated= first. Mark the version old before it stops")
        if self.sunset is not None and self.sunset <= self.deprecated:
            raise StartupError("sunset= must be later than deprecated=")

    @property
    def prefix(self) -> str:
        return f"/v{self.number}"


def versioned(number: int, *, deprecated: dt.date | None = None, sunset: dt.date | None = None):
    """Gives a unit a version. Put it above `@unit`, because it changes the path."""
    info = VersionInfo(number, deprecated, sunset)

    def mark(cls: type) -> type:
        if not isinstance(cls, type) or not hasattr(cls, UNIT_PATH):
            raise StartupError("@versioned goes above @unit, on a unit class")
        if VERSION_MARK in vars(cls):
            raise StartupError(f"{cls.__name__} already has a version")
        path = getattr(cls, UNIT_PATH)
        if _VERSIONED_PATH.match(path + "/"):
            raise StartupError(f"{cls.__name__} has a path that already starts with a version: {path}")
        setattr(cls, UNIT_PATH, info.prefix if path == "/" else info.prefix + path)
        setattr(cls, VERSION_MARK, info)
        return cls

    return mark


def version_of(cls: type) -> VersionInfo | None:
    """The version of a unit class, or None when it has none."""
    return vars(cls).get(VERSION_MARK)


def is_retired(info: VersionInfo, today: dt.date) -> bool:
    """True from the sunset day on. A route for a retired version should answer
    with an error that says where to move."""
    return info.sunset is not None and today >= info.sunset


def headers(info: VersionInfo) -> dict[str, str]:
    """The `Deprecation` and `Sunset` header values of a version. Empty while the
    version is current. `Deprecation` is a Unix time, as RFC 9745 asks, and
    `Sunset` is an HTTP date, as RFC 8594 asks."""
    found: dict[str, str] = {}
    if info.deprecated is not None:
        found["Deprecation"] = f"@{_midnight(info.deprecated)}"
    if info.sunset is not None:
        found["Sunset"] = email.utils.format_datetime(_midnight_time(info.sunset), usegmt=True)
    return found


def describe(classes: Iterable[type]) -> list[dict[str, Any]]:
    """One row per versioned unit, for `vector explain` and tests."""
    rows = []
    for cls in classes:
        info = version_of(cls)
        if info is None:
            continue
        rows.append({
            "unit": cls.__name__,
            "version": info.number,
            "path": getattr(cls, UNIT_PATH),
            "deprecated": info.deprecated.isoformat() if info.deprecated else None,
            "sunset": info.sunset.isoformat() if info.sunset else None,
        })
    return sorted(rows, key=lambda row: (row["path"], row["version"]))


def openapi_marks(document: dict[str, Any], classes: Iterable[type]) -> dict[str, Any]:
    """Marks the operations of old versions in an OpenAPI document: `deprecated`
    and `x-sunset`. Changes `document` in place and returns it."""
    paths = document.get("paths", {})
    for cls in classes:
        info = version_of(cls)
        if info is None or info.deprecated is None:
            continue
        # Match the unit's own path, so one deprecated unit does not mark its siblings.
        base = getattr(cls, UNIT_PATH)
        for path, item in paths.items():
            if path != base and not path.startswith(base.rstrip("/") + "/"):
                continue
            for operation in item.values():
                operation["deprecated"] = True
                if info.sunset is not None:
                    operation["x-sunset"] = info.sunset.isoformat()
    return document


def _midnight(day: dt.date) -> int:
    return int(dt.datetime.combine(day, dt.time.min, tzinfo=dt.UTC).timestamp())


def _midnight_time(day: dt.date) -> dt.datetime:
    return dt.datetime.combine(day, dt.time.min, tzinfo=dt.UTC)
