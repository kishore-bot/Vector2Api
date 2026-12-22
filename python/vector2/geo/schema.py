"""PostGIS DDL and an availability check. Geometry columns are not model fields yet.

Models cannot hold geometry: the model layer maps a Python type to a fixed
PostgreSQL type, and the native layer has no geometry kind. So geometry tables
are created with the statements below, and read and written through
`vector2.geo.sql` and `Db.sql`.

Spec versions: PostGIS 3 (`CREATE EXTENSION postgis`, `geometry(kind, srid)`,
GiST indexes with `USING GIST`).
"""

from collections.abc import Iterable
from string.templatelib import Template

from vector2.data.model import constraint, quoted
from vector2.geo.sql import _name
from vector2.geo.types import DEFAULT_SRID, MAX_SRID, GeometryError

GEOMETRY_KINDS = ("Point", "LineString", "Polygon")


def extension_sql() -> str:
    """Enable PostGIS in the database. Needs a role that may create extensions."""
    return "CREATE EXTENSION IF NOT EXISTS postgis"


def geometry_column_sql(table: str, column: str, kind: str, srid: int = DEFAULT_SRID,
                        *, nullable: bool = True) -> str:
    """Add a typed geometry column. `kind` is Point, LineString or Polygon."""
    if kind not in GEOMETRY_KINDS:
        raise GeometryError(f"kind must be one of {', '.join(GEOMETRY_KINDS)}")
    if type(srid) is not int or not 1 <= srid <= MAX_SRID:
        raise GeometryError(f"srid must be an integer from 1 to {MAX_SRID}")
    null = "" if nullable else " NOT NULL"
    return (f"ALTER TABLE {_name(table, 'table')} ADD COLUMN {_name(column, 'column')} "
            f"geometry({kind}, {srid}){null}")


def gist_index_sql(table: str, column: str) -> str:
    """A GiST index, so that `in_bbox` and `intersects` do not scan the table."""
    name = constraint(table, (column,), "gist")
    return (f"CREATE INDEX {quoted(name)} ON {_name(table, 'table')} "
            f"USING GIST ({_name(column, 'column')})")


def setup_statements(table: str, columns: Iterable[tuple[str, str, int]]) -> list[str]:
    """The extension, then one geometry column and one GiST index per (column, kind, srid).

    Statements run in order, each one on its own, inside the migration or setup
    step that owns the table.
    """
    statements = [extension_sql()]
    for column, kind, srid in columns:
        statements.append(geometry_column_sql(table, column, kind, srid))
        statements.append(gist_index_sql(table, column))
    return statements


async def postgis_available(db) -> bool:
    """True if the PostGIS extension is installed or can be installed in this server."""
    rows, _ = await db._run(
        "SELECT EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = $1) AS present",
        ["postgis"], internal=True,
    )
    return bool(rows and rows[0]["present"])
