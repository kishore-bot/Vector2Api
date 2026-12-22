"""Spatial query helpers. Each returns a t-string for `Db.sql`.

Every value (points, distances, box corners) is sent as a bound parameter, so
no caller text becomes SQL. A column is either a model column such as
`Place.location`, or `column_ref("places", "location")` for a table that is
not a model. Names are checked and quoted here.

    await db.sql(within_distance(column_ref("places", "location"), Point(13.4, 52.5), 500))

Spec versions: PostGIS 3 functions ST_DWithin, ST_Intersects, ST_MakeEnvelope and
the `&&` bounding-box operator (names as documented by PostGIS, not re-fetched here).
"""

import re
from string.templatelib import Template

from vector2.data.model import quoted
from vector2.geo.types import BBox, GeometryError, Point

_NAME = re.compile(r"^[a-z_][a-z0-9_]{0,62}$")
# Half the circumference of the Earth, the longest great-circle distance.
MAX_METRES = 20_037_500.0
MIN_METRES = 0.0


def _name(value: str, what: str) -> str:
    if not isinstance(value, str) or not _NAME.match(value):
        raise GeometryError(f"{what} must be lower-case letters, digits and _, up to 63 characters")
    return quoted(value)


def column_ref(table: str, column: str) -> Template:
    """A checked `"table"."column"` reference for a table that is not a model."""
    return Template(f"{_name(table, 'table')}.{_name(column, 'column')}")


def within_distance(column, point: Point, metres: float) -> Template:
    """Rows whose geometry lies within `metres` of `point`, measured on the sphere."""
    if type(metres) not in (int, float) or not MIN_METRES < metres <= MAX_METRES:
        raise GeometryError(f"metres must be above 0 and at most {MAX_METRES:.0f}")
    if point.srid != 4326:
        raise GeometryError("within_distance needs a point with srid 4326")
    text = point.ewkt()
    return t"ST_DWithin({column}::geography, ST_GeogFromText({text}), {float(metres)})"


def intersects(column, geometry) -> Template:
    """Rows whose geometry intersects `geometry` (a Point, LineString or Polygon)."""
    if geometry.srid != 4326:
        raise GeometryError("intersects needs a geometry with srid 4326")
    text = geometry.ewkt()
    return t"ST_Intersects({column}, ST_GeomFromEWKT({text}))"


def in_bbox(column, box: BBox) -> Template:
    """Rows whose geometry's bounding box overlaps `box`. Uses the GiST index."""
    if box.srid != 4326:
        raise GeometryError("in_bbox needs a bbox with srid 4326")
    minx, miny, maxx, maxy = box.minx, box.miny, box.maxx, box.maxy
    return t"{column} && ST_MakeEnvelope({minx}, {miny}, {maxx}, {maxy}, 4326)"


def as_geojson(column) -> Template:
    """The geometry as GeoJSON text, for a SELECT list."""
    return t"ST_AsGeoJSON({column})"
