"""Geometry values for PostGIS: Point, LineString and Polygon with an SRID.

Spec versions this module follows (checked against the written standards, not
re-fetched in this session): OGC Simple Features as used by PostGIS (EWKT
text form), GeoJSON RFC 7946 (coordinates are longitude then latitude, WGS 84).

The values are frozen dataclasses. They validate on creation, so a bad value
never reaches SQL. SQL always receives them as bound text parameters, see
`vector2.geo.sql`.
"""

import math
from dataclasses import dataclass
from typing import Any, ClassVar

DEFAULT_SRID = 4326
MAX_SRID = 999_999
MAX_POINTS = 10_000
MAX_RINGS = 16
MIN_LINE_POINTS = 2
MIN_RING_POINTS = 4


class GeometryError(ValueError):
    """A geometry value does not meet its contract. The message says how to fix it."""


def _number(value: Any, what: str) -> float:
    if type(value) not in (int, float):
        raise GeometryError(f"{what} must be a number, not {type(value).__name__}")
    number = float(value)
    if not math.isfinite(number):
        raise GeometryError(f"{what} must be a finite number")
    return number


def _srid(value: Any) -> int:
    if type(value) is not int or not 1 <= value <= MAX_SRID:
        raise GeometryError(f"srid must be an integer from 1 to {MAX_SRID}")
    return value


def _position(pair: Any, srid: int, what: str) -> tuple[float, float]:
    if not isinstance(pair, (tuple, list)) or len(pair) != 2:
        raise GeometryError(f"{what} must be a pair of x and y")
    x, y = _number(pair[0], f"{what} x"), _number(pair[1], f"{what} y")
    if srid == DEFAULT_SRID and not (-180 <= x <= 180 and -90 <= y <= 90):
        raise GeometryError(f"{what} is outside longitude -180..180 and latitude -90..90")
    return x, y


def _text(value: float) -> str:
    return repr(float(value))


def _positions(points: tuple[tuple[float, float], ...]) -> str:
    return ", ".join(f"{_text(x)} {_text(y)}" for x, y in points)


@dataclass(frozen=True, slots=True)
class Point:
    """One position. `Point(13.4, 52.5)` is longitude 13.4 and latitude 52.5."""

    x: float
    y: float
    srid: int = DEFAULT_SRID
    kind: ClassVar[str] = "Point"

    def __post_init__(self) -> None:
        _srid(self.srid)
        x, y = _position((self.x, self.y), self.srid, "Point")
        object.__setattr__(self, "x", x)
        object.__setattr__(self, "y", y)

    def ewkt(self) -> str:
        return f"SRID={self.srid};POINT({_text(self.x)} {_text(self.y)})"

    def geojson(self) -> dict[str, Any]:
        return {"type": "Point", "coordinates": [self.x, self.y]}


@dataclass(frozen=True, slots=True)
class LineString:
    """Two or more positions, joined in order."""

    points: tuple[tuple[float, float], ...]
    srid: int = DEFAULT_SRID
    kind: ClassVar[str] = "LineString"

    def __post_init__(self) -> None:
        _srid(self.srid)
        points = tuple(_position(p, self.srid, "LineString point") for p in self.points)
        if not MIN_LINE_POINTS <= len(points) <= MAX_POINTS:
            raise GeometryError(f"LineString needs {MIN_LINE_POINTS} to {MAX_POINTS} points")
        object.__setattr__(self, "points", points)

    def ewkt(self) -> str:
        return f"SRID={self.srid};LINESTRING({_positions(self.points)})"

    def geojson(self) -> dict[str, Any]:
        return {"type": "LineString", "coordinates": [list(p) for p in self.points]}


@dataclass(frozen=True, slots=True)
class Polygon:
    """Rings of positions. The first ring is the outside, later rings are holes.
    Every ring is closed: its last position equals its first."""

    rings: tuple[tuple[tuple[float, float], ...], ...]
    srid: int = DEFAULT_SRID
    kind: ClassVar[str] = "Polygon"

    def __post_init__(self) -> None:
        _srid(self.srid)
        if not 1 <= len(self.rings) <= MAX_RINGS:
            raise GeometryError(f"Polygon needs 1 to {MAX_RINGS} rings")
        rings = []
        total = 0
        for ring in self.rings:
            points = tuple(_position(p, self.srid, "Polygon point") for p in ring)
            total += len(points)
            if len(points) < MIN_RING_POINTS or points[0] != points[-1]:
                raise GeometryError("Each Polygon ring needs at least 4 points and must be closed")
            rings.append(points)
        if total > MAX_POINTS:
            raise GeometryError(f"Polygon has more than {MAX_POINTS} points")
        object.__setattr__(self, "rings", tuple(rings))

    def ewkt(self) -> str:
        inner = ", ".join(f"({_positions(ring)})" for ring in self.rings)
        return f"SRID={self.srid};POLYGON({inner})"

    def geojson(self) -> dict[str, Any]:
        return {"type": "Polygon", "coordinates": [[list(p) for p in ring] for ring in self.rings]}


@dataclass(frozen=True, slots=True)
class BBox:
    """A rectangle `minx, miny, maxx, maxy`. Corners must be ordered."""

    minx: float
    miny: float
    maxx: float
    maxy: float
    srid: int = DEFAULT_SRID

    def __post_init__(self) -> None:
        _srid(self.srid)
        low = _position((self.minx, self.miny), self.srid, "bbox minimum")
        high = _position((self.maxx, self.maxy), self.srid, "bbox maximum")
        if low[0] > high[0] or low[1] > high[1]:
            raise GeometryError("bbox minimum must not be larger than its maximum")
        object.__setattr__(self, "minx", low[0])
        object.__setattr__(self, "miny", low[1])
        object.__setattr__(self, "maxx", high[0])
        object.__setattr__(self, "maxy", high[1])


def from_geojson(data: Any, srid: int = DEFAULT_SRID):
    """Read a GeoJSON geometry object. Other types, such as GeometryCollection, are refused."""
    if not isinstance(data, dict):
        raise GeometryError("GeoJSON geometry must be an object")
    kind, coords = data.get("type"), data.get("coordinates")
    if kind == "Point":
        x, y = _position(coords, srid, "Point")
        return Point(x, y, srid)
    if kind == "LineString" and isinstance(coords, list):
        return LineString(tuple(_position(p, srid, "LineString point") for p in coords), srid)
    if kind == "Polygon" and isinstance(coords, list) and all(isinstance(r, list) for r in coords):
        rings = tuple(tuple(_position(p, srid, "Polygon point") for p in ring) for ring in coords)
        return Polygon(rings, srid)
    raise GeometryError("Only GeoJSON Point, LineString and Polygon are supported")
