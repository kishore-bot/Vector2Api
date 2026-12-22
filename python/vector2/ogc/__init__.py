"""OGC API Features Part 1 (Core) over tenant-scoped PostGIS tables. Off unless `ogc_unit(..., enabled=True)`."""

from vector2.ogc.api import ogc_unit
from vector2.ogc.params import bbox_of, crs_of, limit_of, offset_of
from vector2.ogc.service import Exposure, OgcService

__all__ = ["Exposure", "OgcService", "bbox_of", "crs_of", "limit_of", "offset_of", "ogc_unit"]
