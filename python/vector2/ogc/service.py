"""Tenant-scoped OGC API Features reads over exposed PostGIS tables.

Spec versions: OGC API - Features - Part 1: Core 1.0 (landing page, conformance,
collections, items, one item) and GeoJSON output (RFC 7946, conformance class
`conf/geojson`). Part 2 is not built.

Only tables that an app lists in an `Exposure` are served (opt-in). Each read
filters on the tenant of the verified caller, and the tenant never comes from
the URL or the query string. A feature of another tenant is a 404, the same as a
feature that does not exist. Every value goes to SQL as a bound parameter.

Handwritten SQL on a tenant table is refused by `Db.sql` unless it runs inside
`unscoped()`. These reads run inside it, and add their own tenant predicate.
The tenant predicate is the only protection here, so tests cover it.
"""

import json
import re
from dataclasses import dataclass
from string.templatelib import Interpolation, Template
from urllib.parse import urlencode

from vector2.core.errors import Invalid, NotFound
from vector2.data.model import quoted
from vector2.data.tenant import unscoped
from vector2.geo.sql import column_ref, in_bbox
from vector2.geo.types import BBox
from vector2.ogc.params import CRS84, DEFAULT_LIMIT, limit_of, offset_of

CONFORMANCE = (
    "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core",
    "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/geojson",
)
MAX_FEATURE_ID = 2**63 - 1
_COLLECTION = re.compile(r"^[a-z][a-z0-9-]{0,62}$")
_NAME = re.compile(r"^[a-z_][a-z0-9_]{0,62}$")


@dataclass(frozen=True, slots=True)
class Exposure:
    """One table served as a collection. `properties` lists the only columns returned.

    `Exposure("parks", table="parks", geometry="shape", title="City parks",
    properties=("name",))`. Column names are lower-case, as in PostgreSQL.
    """

    collection: str
    table: str
    geometry: str
    title: str
    properties: tuple[str, ...] = ()
    tenant_column: str = "tenant_id"
    id_column: str = "id"

    def __post_init__(self) -> None:
        if not isinstance(self.collection, str) or not _COLLECTION.match(self.collection):
            raise ValueError("collection id: lower-case letters, digits and -, starting with a letter")
        for name in (self.table, self.geometry, self.tenant_column, self.id_column, *self.properties):
            if not isinstance(name, str) or not _NAME.match(name):
                raise ValueError(f"{name!r} is not a plain lower-case column or table name")
        if not isinstance(self.title, str) or not 1 <= len(self.title) <= 200:
            raise ValueError("title must be 1 to 200 characters")


@dataclass(frozen=True, slots=True)
class _Bound:
    value: object


def _sql(*parts) -> Template:
    """Join SQL text (validated names only), t-strings and bound values into one t-string."""
    pieces: list = []

    def add_text(text: str) -> None:
        if not text:
            return
        if pieces and isinstance(pieces[-1], str):
            pieces[-1] += text
        else:
            pieces.append(text)

    def add_value(value) -> None:
        if pieces and not isinstance(pieces[-1], str):
            pieces.append("")
        pieces.append(value)

    for part in parts:
        if isinstance(part, _Bound):
            add_value(Interpolation(part.value, "value", None, ""))
        elif isinstance(part, Template):
            add_text(part.strings[0])
            for interpolation, text in zip(part.interpolations, part.strings[1:]):
                add_value(interpolation)
                add_text(text)
        else:
            add_text(str(part))
    if not pieces or not isinstance(pieces[-1], str):
        pieces.append("")
    if not isinstance(pieces[0], str):
        pieces.insert(0, "")
    return Template(*pieces)


def _select_list(exposure: Exposure) -> str:
    if not exposure.properties:
        return "NULL::json AS properties"
    pairs = ", ".join(f"'{name}', {quoted(name)}" for name in exposure.properties)
    return f"json_build_object({pairs}) AS properties"


def _select(exposure: Exposure, tenant: str) -> list:
    return [
        f"SELECT {quoted(exposure.id_column)} AS id, "
        f"ST_AsGeoJSON({quoted(exposure.geometry)}) AS geometry, {_select_list(exposure)} "
        f"FROM {quoted(exposure.table)} WHERE {quoted(exposure.tenant_column)} = ",
        _Bound(tenant),
    ]


def _count(exposure: Exposure, tenant: str, bbox: BBox | None) -> list:
    parts: list = [
        f"SELECT count(*) AS n FROM {quoted(exposure.table)} WHERE {quoted(exposure.tenant_column)} = ",
        _Bound(tenant),
    ]
    if bbox is not None:
        parts += [" AND ", in_bbox(_column(exposure), bbox)]
    return parts


def _column(exposure: Exposure) -> Template:
    return column_ref(exposure.table, exposure.geometry)


def _feature(exposure: Exposure, row: dict) -> dict:
    geometry = row.get("geometry")
    properties = row.get("properties")
    if isinstance(properties, str):
        properties = json.loads(properties)
    return {
        "type": "Feature",
        "id": row["id"],
        "geometry": json.loads(geometry) if isinstance(geometry, str) else geometry,
        "properties": properties or {},
    }


def _link(href: str, rel: str, kind: str = "application/geo+json", title: str | None = None) -> dict:
    link = {"href": href, "rel": rel, "type": kind}
    if title:
        link["title"] = title
    return link


def _href(path: str, keep: dict, **paging) -> str:
    """`path` with the query values the caller sent (bbox, f) and the paging values, in that order."""
    pairs = {**{key: value for key, value in keep.items() if value is not None}, **paging}
    return f"{path}?{urlencode(pairs)}"


class OgcService:
    """Stateless reads. The caller passes the database and the verified tenant."""

    def __init__(self, exposures):
        self._exposures: dict[str, Exposure] = {}
        for exposure in exposures:
            if not isinstance(exposure, Exposure):
                raise TypeError("OgcService needs Exposure objects")
            if exposure.collection in self._exposures:
                raise ValueError(f"collection {exposure.collection!r} is listed twice")
            self._exposures[exposure.collection] = exposure

    def exposure(self, collection: str) -> Exposure:
        found = self._exposures.get(collection)
        if found is None:
            raise NotFound("No such collection")
        return found

    def landing(self) -> dict:
        return {
            "title": "Vector2API OGC API Features",
            "description": "Tenant-scoped features from PostGIS tables",
            "links": [
                _link("/ogc", "self", "application/json"),
                _link("/ogc/conformance", "conformance", "application/json"),
                _link("/ogc/collections", "data", "application/json"),
            ],
        }

    def conformance(self) -> dict:
        return {"conformsTo": list(CONFORMANCE)}

    def collections(self) -> dict:
        items = [self.collection(name) for name in sorted(self._exposures)]
        for item in items:
            item.pop("links", None)
        return {
            "collections": items,
            "links": [_link("/ogc/collections", "self", "application/json")],
        }

    def collection(self, collection: str) -> dict:
        exposure = self.exposure(collection)
        base = f"/ogc/collections/{exposure.collection}"
        return {
            "id": exposure.collection,
            "title": exposure.title,
            "itemType": "feature",
            "crs": [CRS84],
            "links": [
                _link(base, "self", "application/json"),
                _link(f"{base}/items", "items", title=exposure.title),
            ],
        }

    async def items(self, db, tenant: str, collection: str, *, bbox: BBox | None = None,
                    limit: int = DEFAULT_LIMIT, offset: int = 0, keep: dict | None = None) -> dict:
        """One page of features. `keep` holds the query values to repeat in the links (bbox, f)."""
        exposure = self.exposure(collection)
        _require_tenant(tenant)
        size, start = limit_of(limit), offset_of(offset)
        parts = [*_select(exposure, tenant)]
        if bbox is not None:
            parts += [" AND ", in_bbox(_column(exposure), bbox)]
        parts += [f" ORDER BY {quoted(exposure.id_column)} LIMIT ", _Bound(size + 1),
                  " OFFSET ", _Bound(start)]
        with unscoped():
            rows = await db._dicts(_sql(*parts))
            matched = await db._dicts(_sql(*_count(exposure, tenant, bbox)))
        more = len(rows) > size
        features = [_feature(exposure, row) for row in rows[:size]]
        base = f"/ogc/collections/{exposure.collection}/items"
        keep = keep or {}
        links = [_link(_href(base, keep, limit=size, offset=start), "self")]
        if more:
            links.append(_link(_href(base, keep, limit=size, offset=start + size), "next"))
        return {
            "type": "FeatureCollection",
            "features": features,
            "numberMatched": int(matched[0]["n"]) if matched else len(features),
            "numberReturned": len(features),
            "links": links,
        }

    async def item(self, db, tenant: str, collection: str, feature_id: str, *, keep: dict | None = None) -> dict:
        exposure = self.exposure(collection)
        _require_tenant(tenant)
        if not (feature_id.isascii() and feature_id.isdigit()) or int(feature_id) > MAX_FEATURE_ID:
            raise NotFound("No such feature")
        parts = [*_select(exposure, tenant), f" AND {quoted(exposure.id_column)} = ", _Bound(int(feature_id))]
        with unscoped():
            rows = await db._dicts(_sql(*parts))
        if not rows:
            raise NotFound("No such feature")
        feature = _feature(exposure, rows[0])
        base = f"/ogc/collections/{exposure.collection}"
        feature["links"] = [
            _link(_href(f"{base}/items/{feature['id']}", keep or {}), "self"),
            _link(base, "collection", "application/json", exposure.title),
        ]
        return feature


def _require_tenant(tenant: object) -> None:
    if not isinstance(tenant, str) or not tenant.strip():
        raise Invalid("A tenant is required")


__all__ = ["CONFORMANCE", "Exposure", "OgcService"]
