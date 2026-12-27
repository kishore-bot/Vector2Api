"""The shapes of GeoJSON (RFC 7946) in WGS 84: longitude before latitude. They
only hold values; the module checks them when they reach it."""

from dataclasses import dataclass
from typing import Literal

__all__ = ["Found", "Line", "Point", "Polygon", "Shape"]


@dataclass(frozen=True, slots=True)
class Point:
    coordinates: list[float]
    type: Literal["Point"] = "Point"

    @classmethod
    def at(cls, longitude: float, latitude: float) -> "Point":
        return cls([longitude, latitude])


@dataclass(frozen=True, slots=True)
class Line:
    coordinates: list[list[float]]
    type: Literal["LineString"] = "LineString"


@dataclass(frozen=True, slots=True)
class Polygon:
    """Rings: the first is the outside, the others are holes. Each ends where it starts."""

    coordinates: list[list[list[float]]]
    type: Literal["Polygon"] = "Polygon"


type Shape = Point | Line | Polygon


@dataclass(frozen=True, slots=True)
class Found:
    """A row that a word found: its key as text, the metres to the point of
    `near`, and its shape."""

    id: str
    metres: float | None
    shape: Point | Line | Polygon | None
