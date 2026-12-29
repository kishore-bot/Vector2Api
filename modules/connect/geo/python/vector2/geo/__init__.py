"""Shapes on your own tables, in PostGIS: the module `geo`.

    @unit
    class Parks:
        geo: Geo

        @query(path="/near")
        async def near(self, lon: float, lat: float) -> list[str]:
            found = await self.geo.near("parks", Point.at(lon, lat), metres=500)
            return [park.id for park in found]

A layer is `[geo.NAME]` in vector.toml with `kind = "geo"`. Declarations only:
the checks, the SQL and OGC API Features are all in Rust, and every call works
on the rows of the caller's tenant.
"""

from vector2 import _engine, _loop
from vector2.db import context
from vector2.geo._types import Found, Line, Point, Polygon, Shape

__all__ = ["Found", "Geo", "Line", "Point", "Polygon", "Shape"]

_CLASSES = {"Point": Point, "LineString": Line, "Polygon": Polygon}


def _shape(cell: list | None) -> Shape | None:
    """The cell of a shape: `[type, coordinates]`."""
    return None if cell is None else _CLASSES[cell[0]](cell[1])


def _found(rows: list) -> list[Found]:
    return [Found(key, metres, _shape(cell)) for key, metres, cell in rows]


class Geo:
    """The layers of `[geo]`, injected by the app as a typed attribute or parameter. In a
    `@command` a call joins its transaction."""

    async def _transaction(self) -> int | None:
        entry = await _engine.module_ask("geo.entry/1", (), None, "")
        return await context.transaction(entry)

    async def _ask(self, service: str, *args: object) -> object:
        transaction = await self._transaction()
        return await _engine.module_ask(service, (_loop.asker.get(), *args, transaction), None, "")

    async def put(self, layer: str, key: int | str, shape: Shape | None) -> bool:
        """Sets or clears the shape of a row that is there. False when it is not."""
        kind, coordinates = (None, None) if shape is None else (shape.type, shape.coordinates)
        return await self._ask("geo.put/1", layer, key, kind, coordinates)

    async def get(self, layer: str, key: int | str) -> Shape | None:
        """The shape of a row; None without a row or a shape."""
        return _shape(await self._ask("geo.get/1", layer, key))

    async def near(self, layer: str, point: Point, *, metres: float | None = None, limit: int = 10) -> list[Found]:
        """The rows closest to `point`, the closest first; with `metres` only those within it."""
        return _found(await self._ask("geo.near/1", layer, point.type, point.coordinates, metres, limit))

    async def inside(self, layer: str, area: Polygon, *, limit: int = 100) -> list[Found]:
        """The rows whose shape lies in `area`, its edge counted."""
        return await self._match(layer, "inside", area, limit)

    async def intersects(self, layer: str, shape: Shape, *, limit: int = 100) -> list[Found]:
        """The rows whose shape shares at least one point with `shape`."""
        return await self._match(layer, "intersects", shape, limit)

    async def touches(self, layer: str, shape: Shape, *, limit: int = 100) -> list[Found]:
        """The rows whose shape meets `shape` at its edge only (ST_Touches)."""
        return await self._match(layer, "touches", shape, limit)

    async def _match(self, layer: str, relation: str, shape: Shape, limit: int) -> list[Found]:
        return _found(await self._ask("geo.match/1", layer, relation, shape.type, shape.coordinates, limit))
