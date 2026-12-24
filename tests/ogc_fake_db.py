"""An in-memory `Db` for the OGC HTTP tests. It answers the statements that OgcService builds.

The tenant predicate and the bbox are read from the bound values, so a test sees
the same filter that PostGIS would apply: a row is kept when its tenant matches
and its point lies in the box. The SQL text itself is checked against real
PostGIS in tests/test_ogc_features.py. This fake does not parse SQL.
"""

import json
from string.templatelib import Template

from vector2.data.db import Db


class FakeOgcDb(Db):
    """Rows are dicts with `id`, `tenant_id`, `geometry` (GeoJSON text) and `properties`."""

    def __init__(self, rows):
        self.rows = rows
        self.statements = []

    async def _dicts(self, statement, into=None, *, allow_all=False):
        self.statements.append(statement)
        text = "".join(statement.strings)
        # A nested template (the geometry column of in_bbox) is SQL text, not a bound value.
        values = [value for value in statement.values if not isinstance(value, Template)]
        tenant = values[0]
        found = [row for row in self.rows if row["tenant_id"] == tenant]
        if "&&" in text:
            minx, miny, maxx, maxy = values[1:5]
            found = [row for row in found if _inside(row, minx, miny, maxx, maxy)]
            rest = values[5:]
        else:
            rest = values[1:]
        if "count(*)" in text:
            return [{"n": len(found)}]
        if ' AND "id" = ' in text:
            return [row for row in found if row["id"] == rest[0]]
        limit, offset = rest
        return found[offset:offset + limit]  # the service asks for one row more than a page


def _inside(row: dict, minx: float, miny: float, maxx: float, maxy: float) -> bool:
    geometry = row["geometry"]
    if geometry is None:
        return False
    x, y = json.loads(geometry)["coordinates"]
    return minx <= x <= maxx and miny <= y <= maxy
